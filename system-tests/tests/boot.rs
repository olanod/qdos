//! Boot smoke test: boots the x86 image in `out/` under QEMU with KVM, waits
//! for the boot markers on the serial console, plugs in a USB stick that
//! claims to be the root and checks it is refused, then shuts the machine down
//! with ctrl-alt-del and checks that the system stopped cleanly.
//!
//! Needs `/dev/kvm` and a packed image; run it with `just smoke`.

use std::{
    fs,
    io::Write,
    os::unix::net::UnixStream,
    path::Path,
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
/// The supervisor's line after the system process exited with status 0.
const STOP_MARKER: &str = "supervisor: powering off (code=0)";

const BOOT_TIMEOUT: Duration = Duration::from_secs(30);
const HOTPLUG_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_TIMEOUT: Duration = Duration::from_secs(15);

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

    let mut vm = Vm(qemu(&out, &serial, &monitor, &spare));
    // Kernel and daemon output interleave on the console and may split UTF-8.
    let read_log = || String::from_utf8_lossy(&fs::read(&serial).unwrap_or_default()).into_owned();

    wait_until(BOOT_TIMEOUT, || {
        let log = read_log();
        BOOT_MARKERS.iter().all(|m| log.contains(m)) || vm.exited()
    });
    // Stop even after a boot timeout, so the shutdown path is still checked.
    if !vm.exited() {
        let mut mon = UnixStream::connect(&monitor).expect("connect to the qemu monitor");
        mon.write_all(b"device_add usb-storage,drive=spare,bus=xhci.0\n").unwrap();
        let plugged = Instant::now();
        wait_until(HOTPLUG_TIMEOUT, || read_log().contains(HOTPLUG_MARKER) || vm.exited());
        println!("waited {:?} for the hot-plugged disk to be refused", plugged.elapsed());
        mon.write_all(b"sendkey ctrl-alt-delete\n").unwrap();
        // Keep the monitor connection open until QEMU exits.
        wait_until(STOP_TIMEOUT, || vm.exited());
    }

    let log = read_log();
    let missing: Vec<_> = BOOT_MARKERS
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

fn qemu(out: &Path, serial: &Path, monitor: &Path, spare: &Path) -> Child {
    let file = |name: &str| out.join(name).into_os_string().into_string().unwrap();
    Command::new("qemu-system-x86_64")
        .args(["-M", "q35", "-cpu", "host", "-enable-kvm", "-m", "1024", "-smp", "2"])
        .args(["-kernel", &file("vmlinuz-virt"), "-initrd", &file("initrd.cpio")])
        .args(["-device", "virtio-gpu-pci", "-vga", "none"])
        .arg("-drive")
        .arg(format!("file={},if=virtio,format=raw,snapshot=on", file("qdos-qemux86.img")))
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
        .args(["-append", "console=ttyS0 panic=-1"])
        .spawn()
        .expect("start qemu-system-x86_64")
}

/// Polls `done` until it holds or `timeout` passes.
fn wait_until(timeout: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !done() && Instant::now() < deadline {
        sleep(Duration::from_millis(100));
    }
}
