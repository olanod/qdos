//! Boot smoke test: boots a board's image in `out/` under QEMU, waits for the
//! boot markers on the serial console, plugs in a USB stick that claims to be
//! the root and checks it is refused, then shuts the machine down with
//! ctrl-alt-del and checks that the system stopped cleanly.
//!
//! Needs a packed image, and `/dev/kvm` for x86; run it with
//! `just smoke [profile] [board]`, which names the board, its image and its
//! kernel in `QDOS_BOARD`, `QDOS_IMAGE` and `QDOS_KERNEL`.

use std::{
    env,
    fs,
    io::Write,
    os::unix::net::UnixStream,
    path::Path,
    process::{Child, Command},
    thread::sleep,
    time::{Duration, Instant},
};

/// Serial lines every boot must print before it is shut down, besides the root mount.
const BOOT_MARKERS: &[&str] = &[
    "System ready",
    "Configured eth0 via DHCP",
    "Display card0 ready",
    "ready: keyboard",
];
/// The daemon's refusal of the hot-plugged disk carrying the root label.
const HOTPLUG_MARKER: &str = "also carries the root label, not mounted";
/// The supervisor's line after the system process exited with status 0.
const STOP_MARKER: &str = "supervisor: powering off (code=0)";

/// What differs between the boards the test boots.
struct Board {
    qemu: &'static str,
    /// Machine, CPU and the devices that differ between boards.
    machine: &'static [&'static str],
    console: &'static str,
    /// The root partition as the daemon names it.
    root: &'static str,
    boot_timeout: Duration,
    hotplug_timeout: Duration,
    stop_timeout: Duration,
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
            root: "vda2",
            boot_timeout: Duration::from_secs(30),
            hotplug_timeout: Duration::from_secs(5),
            stop_timeout: Duration::from_secs(15),
        },
        // Emulated; pointer authentication is slow unless QEMU may use its own algorithm.
        "qemu-aarch64" => Board {
            qemu: "qemu-system-aarch64",
            machine: &[
                "-M", "virt", "-cpu", "max,pauth-impdef=on",
                "-device", "virtio-gpu-pci", "-device", "virtio-keyboard-pci",
            ],
            console: "ttyAMA0",
            root: "vda2",
            boot_timeout: Duration::from_secs(120),
            hotplug_timeout: Duration::from_secs(20),
            stop_timeout: Duration::from_secs(30),
        },
        _ => panic!("no smoke test for board {name}"),
    }
}

/// Kills QEMU when the test ends early.
struct Vm(Child);

impl Drop for Vm {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Vm {
    fn exited(&mut self) -> bool {
        self.0.try_wait().expect("poll qemu").is_some()
    }
}

#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn boots_and_stops_on_ctrl_alt_del() {
    let var = |name| env::var(name).unwrap_or_else(|_| panic!("{name} is unset; run with `just smoke`"));
    let board = board(&var("QDOS_BOARD"));
    let root_marker = format!("Mounted root {} at /qdos (read-write)", board.root);
    let boot_markers: Vec<&str> = BOOT_MARKERS.iter().copied().chain([root_marker.as_str()]).collect();

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let out = root.join("out");
    let work = root.join("target/smoke");
    fs::create_dir_all(&work).unwrap();
    let serial = work.join("serial.log");
    let monitor = work.join("monitor.sock");
    let _ = fs::remove_file(&serial);
    let _ = fs::remove_file(&monitor);
    let spare = work.join("spare.img");
    let size = 64 << 20;
    let file = fs::File::create(&spare).unwrap();
    file.set_len(size).unwrap();
    btrfs::format(&file, 0, size, "qdos").unwrap();

    let (kernel, image) = (out.join(var("QDOS_KERNEL")), out.join(var("QDOS_IMAGE")));
    let mut vm = Vm(qemu(&board, &kernel, &image, &serial, &monitor, &spare));
    // Kernel and daemon output interleave on the console and may split UTF-8.
    let read_log = || String::from_utf8_lossy(&fs::read(&serial).unwrap_or_default()).into_owned();

    let started = Instant::now();
    wait_until(board.boot_timeout, || {
        let log = read_log();
        boot_markers.iter().all(|m| log.contains(m)) || vm.exited()
    });
    println!("waited {:?} for the boot markers", started.elapsed());
    // Stop even after a boot timeout, so the shutdown path is still checked.
    if !vm.exited() {
        let mut mon = UnixStream::connect(&monitor).expect("connect to the qemu monitor");
        mon.write_all(b"device_add usb-storage,drive=spare,bus=xhci.0\n").unwrap();
        let plugged = Instant::now();
        wait_until(board.hotplug_timeout, || read_log().contains(HOTPLUG_MARKER) || vm.exited());
        println!("waited {:?} for the hot-plugged disk to be refused", plugged.elapsed());
        mon.write_all(b"sendkey ctrl-alt-delete\n").unwrap();
        let stopping = Instant::now();
        // Keep the monitor connection open until QEMU exits.
        wait_until(board.stop_timeout, || vm.exited());
        println!("waited {:?} for the system to stop", stopping.elapsed());
    }

    let log = read_log();
    let missing: Vec<_> = boot_markers
        .iter()
        .chain([&HOTPLUG_MARKER, &STOP_MARKER])
        .filter(|m| !log.contains(**m))
        .collect();
    let lines: Vec<_> = log.lines().collect();
    let tail = lines[lines.len().saturating_sub(40)..].join("\n");
    let panicked = log.contains("PANIC");
    let exited = vm.exited();
    assert!(
        missing.is_empty() && !panicked && exited,
        "boot smoke test failed (missing {missing:?}, PANIC: {panicked}, qemu exited: {exited}); \
         serial log {}:\n{tail}",
        serial.display(),
    );
}

fn qemu(board: &Board, kernel: &Path, image: &Path, serial: &Path, monitor: &Path, spare: &Path) -> Child {
    Command::new(board.qemu)
        .args(board.machine)
        .args(["-m", "1024", "-smp", "2"])
        .arg("-kernel")
        .arg(kernel)
        .arg("-initrd")
        .arg(kernel.with_file_name("initrd.cpio"))
        .arg("-drive")
        .arg(format!("file={},if=virtio,format=raw,snapshot=on", image.display()))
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
        .arg(format!("console={} panic=-1", board.console))
        .spawn()
        .unwrap_or_else(|e| panic!("start {}: {e}", board.qemu))
}

/// Polls `done` until it holds or `timeout` passes.
fn wait_until(timeout: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !done() && Instant::now() < deadline {
        sleep(Duration::from_millis(100));
    }
}
