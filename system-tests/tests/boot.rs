//! Boot smoke tests: each boots a board's image in `out/` under QEMU, ends the
//! system in its own way and judges the serial log, since QEMU's exit status
//! says nothing (a crash and a clean stop both power off).
//!
//! Needs a packed image, and `/dev/kvm` for x86; run them with
//! `just smoke [profile] [board]`, which names the board, its image and its
//! kernel in `QDOS_BOARD`, `QDOS_IMAGE` and `QDOS_KERNEL`.

use std::{
    env,
    fs,
    io::Write,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread::sleep,
    time::{Duration, Instant},
};

/// Serial lines every boot must print before it is shut down.
const BOOT_MARKERS: &[&str] = &[
    "System ready",
    "Configured eth0 via DHCP",
    "Mounted root vda2 at /qdos (read-write)",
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
const STOP_TIMEOUT: Duration = Duration::from_secs(15);
/// Long enough for a sysrq kill to end the machine.
const SYSRQ_GRACE: Duration = Duration::from_millis(300);

/// Boots, checks the keyboard's sysrq cannot kill the system, plugs in a USB
/// stick that claims to be the root and checks it is refused, then shuts the
/// machine down with ctrl-alt-del.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn boots_and_stops_on_ctrl_alt_del() {
    let mut vm = Vm::boot("boots_and_stops_on_ctrl_alt_del", "");
    if vm.booted() {
        // Kept open until QEMU exits.
        let mut mon = vm.monitor();
        mon.write_all(b"sendkey alt-sysrq-i\n").unwrap();
        vm.wait_until(SYSRQ_GRACE, |_| false);
        // If the system was killed, the check shows how it ended.
        if !vm.exited() {
            mon.write_all(b"device_add usb-storage,drive=spare,bus=xhci.0\n").unwrap();
            let plugged = Instant::now();
            vm.wait_until(HOTPLUG_TIMEOUT, |log| log.contains(HOTPLUG_MARKER));
            println!("waited {:?} for the hot-plugged disk to be refused", plugged.elapsed());
            mon.write_all(b"sendkey ctrl-alt-delete\n").unwrap();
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
    vm.check(&[], &["IPC task failed", "System shutting down", "supervisor: powering off (code=1)"]);
}

/// The kernel kills every process but init, with no hook in the daemon.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_killed_system_process_powers_off() {
    // Overrides the daemon's restriction of sysrq.
    let mut vm = Vm::boot("a_killed_system_process_powers_off", "sysrq_always_enabled");
    if vm.booted() {
        // Kept open until QEMU exits.
        let mut mon = vm.monitor();
        mon.write_all(b"sendkey alt-sysrq-i\n").unwrap();
        vm.wait_for_exit();
    }
    let ending = ["supervisor: system stopped by signal 9", UNMOUNT_MARKER, "supervisor: powering off (code=137)"];
    vm.check(BOOT_MARKERS, &ending);
}

/// As above, once the system process has run past the supervisor's 30 s: the
/// failure reboots, which ends QEMU since it runs with `-no-reboot`.
#[test]
#[ignore = "boots a VM for over 30 s; run with `just smoke_slow`"]
fn a_late_failure_reboots() {
    let mut vm = Vm::boot("a_late_failure_reboots", "sysrq_always_enabled");
    if vm.booted() {
        // The system process started before the boot markers appeared.
        sleep(Duration::from_secs(31));
        // Kept open until QEMU exits.
        let mut mon = vm.monitor();
        mon.write_all(b"sendkey alt-sysrq-i\n").unwrap();
        vm.wait_for_exit();
    }
    let ending = [
        "supervisor: system stopped by signal 9",
        UNMOUNT_MARKER,
        "supervisor: rebooting after a failure (code=137)",
    ];
    vm.check(BOOT_MARKERS, &ending);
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

/// A booting VM, killed when the test ends early. Its files are in
/// `target/smoke/<test>/`.
struct Vm {
    qemu: Child,
    board: Board,
    serial: PathBuf,
    monitor: PathBuf,
}

impl Drop for Vm {
    fn drop(&mut self) {
        let _ = self.qemu.kill();
        let _ = self.qemu.wait();
    }
}

impl Vm {
    /// Boots the board's image with `cmdline` added to the kernel command line.
    fn boot(test: &str, cmdline: &str) -> Vm {
        let var = |name| env::var(name).unwrap_or_else(|_| panic!("{name} is unset; run with `just smoke`"));
        let board = board(&var("QDOS_BOARD"));
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let work = root.join("target/smoke").join(test);
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(&work).unwrap();
        let (serial, monitor, spare) = (work.join("serial.log"), work.join("monitor.sock"), work.join("spare.img"));
        let size = 64 << 20;
        let file = fs::File::create(&spare).unwrap();
        file.set_len(size).unwrap();
        btrfs::format(&file, 0, size, "qdos").unwrap();

        let out = root.join("out");
        let kernel = out.join(var("QDOS_KERNEL"));
        let qemu = Command::new(board.qemu)
            .args(board.machine)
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
            .args(["-display", "none", "-no-reboot"])
            .arg("-serial")
            .arg(format!("file:{}", serial.display()))
            .arg("-monitor")
            .arg(format!("unix:{},server=on,wait=off", monitor.display()))
            .arg("-append")
            .arg(format!("console={} panic=-1 {cmdline}", board.console))
            .spawn()
            .unwrap_or_else(|e| panic!("start {}: {e}", board.qemu));
        Vm { qemu, board, serial, monitor }
    }

    /// The serial log: kernel and daemon output interleave on the console and may split UTF-8.
    fn log(&self) -> String {
        String::from_utf8_lossy(&fs::read(&self.serial).unwrap_or_default()).into_owned()
    }

    fn exited(&mut self) -> bool {
        self.qemu.try_wait().expect("poll qemu").is_some()
    }

    /// Polls the log until `done` holds of it, QEMU exits or `timeout` (times the
    /// board's slowdown) passes.
    fn wait_until(&mut self, timeout: Duration, done: impl Fn(&str) -> bool) {
        let deadline = Instant::now() + timeout * self.board.slowdown;
        while !done(&self.log()) && !self.exited() && Instant::now() < deadline {
            sleep(Duration::from_millis(100));
        }
    }

    /// Waits for the boot markers, and tells whether the VM is still running.
    /// A test goes on after a boot timeout, so the end of the system is still checked.
    fn booted(&mut self) -> bool {
        let started = Instant::now();
        self.wait_until(BOOT_TIMEOUT, |log| BOOT_MARKERS.iter().all(|m| log.contains(m)));
        println!("waited {:?} for the boot markers", started.elapsed());
        !self.exited()
    }

    fn monitor(&self) -> UnixStream {
        UnixStream::connect(&self.monitor).expect("connect to the qemu monitor")
    }

    fn wait_for_exit(&mut self) {
        let stopping = Instant::now();
        self.wait_until(STOP_TIMEOUT, |_| false);
        println!("waited {:?} for the system to stop", stopping.elapsed());
    }

    /// Requires `markers` anywhere in the log, then the lines of `ending` in
    /// their order, no `PANIC`, and QEMU exited.
    fn check(&mut self, markers: &[&str], ending: &[&str]) {
        let log = self.log();
        let mut rest = log.as_str();
        let mut missing: Vec<_> = markers.iter().filter(|m| !log.contains(**m)).collect();
        for line in ending {
            match rest.find(line) {
                Some(at) => rest = &rest[at + line.len()..],
                None => missing.push(line),
            }
        }
        let lines: Vec<_> = log.lines().collect();
        let tail = lines[lines.len().saturating_sub(40)..].join("\n");
        let panicked = log.contains("PANIC");
        let exited = self.exited();
        assert!(
            missing.is_empty() && !panicked && exited,
            "smoke test failed (missing {missing:?}, PANIC: {panicked}, qemu exited: {exited}); \
             serial log {}:\n{tail}",
            self.serial.display(),
        );
    }
}
