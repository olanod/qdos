//! Boot smoke tests: each boots a board's image in `out/` under QEMU, with the
//! kernel loaded by QEMU itself, ends the system in its own way and judges the
//! serial log. Their files are in `target/smoke/<test>/`.
//!
//! Needs a packed image, and `/dev/kvm` for x86; run them with
//! `just smoke [profile] [board]`, which names the board, its image and its
//! kernel in `QDOS_BOARD`, `QDOS_IMAGE` and `QDOS_KERNEL`, and puts the arguments
//! the boot script would add (`out/direct.cmdline`) in `QDOS_CMDLINE`.

mod common;

use common::Vm;
use std::{
    env,
    fs,
    process::Command,
    thread::sleep,
    time::{Duration, Instant},
};

/// Serial lines every boot must print before it is shut down.
const BOOT_MARKERS: &[&str] = &[
    "System ready",
    "Configured eth0 via DHCP",
    "Mounted root vda6 at /qdos (read-write)",
    "Display card0 ready",
    "ready: keyboard",
];
/// The daemon's refusal of the hot-plugged disk carrying the root label.
const HOTPLUG_MARKER: &str = "also carries the root label, not mounted";
/// The supervisor's unmount of the root, before it ends the machine.
const UNMOUNT_MARKER: &str = "Unmounted /qdos";
// Under KVM; an emulated board gets `slowdown` times as long.
const BOOT_TIMEOUT: Duration = Duration::from_secs(30);
const HOTPLUG_TIMEOUT: Duration = Duration::from_secs(5);
/// Long enough for a sysrq kill to end the machine.
const SYSRQ_GRACE: Duration = Duration::from_millis(300);

/// Boots, checks the keyboard's sysrq cannot kill the system, plugs in a USB
/// stick that claims to be the root and checks it is refused, then shuts the
/// machine down with ctrl-alt-del.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn boots_and_stops_on_ctrl_alt_del() {
    let mut vm = Vm::boot("boots_and_stops_on_ctrl_alt_del", &var("QDOS_CMDLINE"));
    if vm.booted() {
        vm.monitor("sendkey alt-sysrq-i");
        vm.wait_until(SYSRQ_GRACE, |_| false);
        // If the system was killed, the check shows how it ended.
        if !vm.exited() {
            vm.monitor("device_add usb-storage,drive=spare,bus=xhci.0");
            let plugged = Instant::now();
            vm.wait_until(HOTPLUG_TIMEOUT, |log| log.contains(HOTPLUG_MARKER));
            println!("waited {:?} for the hot-plugged disk to be refused", plugged.elapsed());
            vm.monitor("sendkey ctrl-alt-delete");
            vm.wait_for_exit();
        }
    }
    let markers = [BOOT_MARKERS, &[HOTPLUG_MARKER]].concat();
    vm.check(&markers, &[UNMOUNT_MARKER, "supervisor: powering off (code=0)"]);
}

/// The IPC task cannot bind its socket, so the system stops by itself.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_failing_service_powers_off() {
    let mut vm = Vm::boot("a_failing_service_powers_off", "QDOS_SOCKET=/proc/qdos/system.sock");
    vm.wait_for_exit();
    vm.check(&[], &[
        "IPC task failed",
        "System shutting down",
        // With or without a root to keep it on: the root is mounted about then.
        "supervisor: failure log: ",
        "supervisor: powering off (code=1)",
    ]);
}

/// The kernel kills every process but init, with no hook in the daemon.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_killed_system_process_powers_off() {
    // Overrides the daemon's restriction of sysrq.
    let cmdline = format!("{} sysrq_always_enabled", var("QDOS_CMDLINE"));
    let mut vm = Vm::boot("a_killed_system_process_powers_off", &cmdline);
    if vm.booted() {
        vm.monitor("sendkey alt-sysrq-i");
        vm.wait_for_exit();
    }
    let ending = [
        "supervisor: system stopped by signal 9",
        "supervisor: failure log: kept (",
        UNMOUNT_MARKER,
        "supervisor: powering off (code=137)",
    ];
    vm.check(BOOT_MARKERS, &ending);
}

/// As above, once the system process has run past the supervisor's 30 s: the
/// failure reboots, which ends QEMU since it runs with `-no-reboot`.
#[test]
#[ignore = "boots a VM for over 30 s; run with `just smoke_slow`"]
fn a_late_failure_reboots() {
    let cmdline = format!("{} sysrq_always_enabled", var("QDOS_CMDLINE"));
    let mut vm = Vm::boot("a_late_failure_reboots", &cmdline);
    if vm.booted() {
        // The system process started before the boot markers appeared.
        sleep(Duration::from_secs(31));
        vm.monitor("sendkey alt-sysrq-i");
        vm.wait_for_exit();
    }
    let ending = [
        "supervisor: system stopped by signal 9",
        "supervisor: failure log: kept (",
        UNMOUNT_MARKER,
        "supervisor: rebooting after a failure (code=137)",
    ];
    vm.check(BOOT_MARKERS, &ending);
}

fn var(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("{name} is unset; run with `just smoke`"))
}

/// What differs between the boards the tests boot.
struct Board {
    qemu: &'static str,
    /// Machine, CPU and the devices that differ between boards.
    machine: &'static [&'static str],
    console: &'static str,
    slowdown: u32,
}

fn board(name: &str) -> Board {
    match name {
        "qemu-x86" => Board {
            qemu: "qemu-system-x86_64",
            machine: &[
                "-M", "q35", "-cpu", "host", "-enable-kvm",
                "-device", "virtio-gpu-pci", "-vga", "none",
            ],
            console: "ttyS0",
            slowdown: 1,
        },
        // Emulated; pointer authentication is slow unless QEMU may use its own algorithm.
        "qemu-aarch64" => Board {
            qemu: "qemu-system-aarch64",
            machine: &[
                "-M", "virt", "-cpu", "max,pauth-impdef=on",
                "-device", "virtio-gpu-pci", "-device", "virtio-keyboard-pci",
            ],
            console: "ttyAMA0",
            slowdown: 4,
        },
        _ => panic!("no smoke test for board {name}"),
    }
}

impl Vm {
    /// Boots the board's image with `cmdline` added to the kernel command line.
    fn boot(test: &str, cmdline: &str) -> Vm {
        let board = board(&var("QDOS_BOARD"));
        let work = common::work_dir("smoke", test);
        let spare = work.join("spare.img");
        let size = 64 << 20;
        let file = fs::File::create(&spare).unwrap();
        file.set_len(size).unwrap();
        btrfs::format(&file, 0, size, "qdos").unwrap();

        let out = common::root().join("out");
        let kernel = out.join(var("QDOS_KERNEL"));
        let mut qemu = Command::new(board.qemu);
        qemu.args(board.machine)
            .args(["-m", "1024", "-smp", "2"])
            .arg("-kernel")
            .arg(&kernel)
            .arg("-initrd")
            .arg(kernel.with_file_name("initrd.cpio"))
            .arg("-drive")
            .arg(format!("file={},if=virtio,format=raw,snapshot=on", out.join(var("QDOS_IMAGE")).display()))
            // A USB controller and the stick to plug into it once the system is up.
            .args(["-device", "qemu-xhci,id=xhci"])
            .arg("-drive")
            .arg(format!("file={},if=none,id=spare,format=raw", spare.display()))
            .args(["-netdev", "user,id=net0", "-device", "virtio-net-pci,netdev=net0"])
            .arg("-no-reboot")
            .arg("-append")
            .arg(format!("console={} panic=-1 {cmdline}", board.console));
        Vm::start(qemu, &work, board.slowdown)
    }

    /// Waits for the boot markers, and tells whether the VM is still running.
    /// A test goes on after a boot timeout, so the end of the system is still checked.
    fn booted(&mut self) -> bool {
        let started = Instant::now();
        self.wait_until(BOOT_TIMEOUT, |log| BOOT_MARKERS.iter().all(|m| log.contains(m)));
        println!("waited {:?} for the boot markers", started.elapsed());
        !self.exited()
    }
}
