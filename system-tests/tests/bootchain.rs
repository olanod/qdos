//! The boot chain of the aarch64 image as a board runs it: QEMU starts Alpine's
//! U-Boot as its firmware, U-Boot runs the image's `boot.scr`, and the script
//! boots a slot. Each test runs on a copy of the image in `target/bootchain/<test>/`,
//! without `snapshot=on`, so what the boot writes stays there.
//!
//! Run with `just bootchain [profile]`, which names the image and U-Boot in
//! `QDOS_IMAGE` and `QDOS_BIOS`, both in `out/`.

mod common;

use common::Vm;
use std::{
    env,
    fs::{self, File},
    io::{self, Read},
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

const BOOT_MARKERS: &[&str] = &[
    "QD: booting slot A",
    "Booted slot A",
    "System ready",
    "Mounted root vda6 at /qdos (read-write)",
];
/// Emulated.
const SLOWDOWN: u32 = 4;
/// The smoke test's 30 s, and 5 s for U-Boot, which waits 2 s for a key; times the slowdown.
const BOOT_TIMEOUT: Duration = Duration::from_secs(35);

/// The factory image boots slot A, stops on ctrl-alt-del, and nothing before the
/// data partition was written: a normal boot writes no state.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn boots_slot_a_and_writes_nothing() {
    let var = |name| env::var(name).unwrap_or_else(|_| panic!("{name} is unset; run with `just bootchain`"));
    let out = common::root().join("out");
    let image = out.join(var("QDOS_IMAGE"));
    let work = common::work_dir("bootchain", "boots_slot_a_and_writes_nothing");
    let disk = work.join("disk.img");
    fs::copy(&image, &disk).unwrap();

    let mut qemu = Command::new("qemu-system-aarch64");
    // Pointer authentication is slow unless QEMU may use its own algorithm. A reset
    // ends QEMU: a normal boot has none. No network card, which U-Boot would boot
    // from when the disk fails it.
    qemu.args(["-M", "virt", "-cpu", "max,pauth-impdef=on", "-m", "1024", "-smp", "2", "-no-reboot"])
        .args(["-nic", "none", "-device", "virtio-keyboard-pci"])
        .arg("-bios")
        .arg(out.join(var("QDOS_BIOS")))
        .arg("-drive")
        .arg(format!("file={},if=virtio,format=raw", disk.display()));
    let mut vm = Vm::start(qemu, &work, SLOWDOWN);

    let started = Instant::now();
    let booted = |log: &str| BOOT_MARKERS.iter().all(|m| log.contains(m));
    vm.wait_until(BOOT_TIMEOUT, booted);
    println!("waited {:?} for the boot markers", started.elapsed());
    // A VM that did not boot is not stopped: the check reports how far it got.
    if !vm.exited() && booted(&vm.log()) {
        vm.monitor("sendkey ctrl-alt-delete");
        vm.wait_for_exit();
    }
    // Printed first, so a failure of the log check still shows it.
    let written = first_write(&image, &disk).unwrap();
    println!("before the data partition: {}", written.as_deref().unwrap_or("unchanged"));
    vm.check(BOOT_MARKERS, &["Unmounted /qdos", "supervisor: powering off (code=0)"]);
    assert!(written.is_none(), "the boot wrote before the data partition: {}", written.unwrap());
}

/// Where `copy` first differs from `image` before the image's `data` partition, by
/// partition, or `None` if it does not.
fn first_write(image: &Path, copy: &Path) -> io::Result<Option<String>> {
    let partitions = gpt(image)?;
    let data = partitions.iter().find(|p| p.0 == "data").expect("a data partition").1;
    let (mut a, mut b) = (File::open(image)?.take(data), File::open(copy)?.take(data));
    let (mut abuf, mut bbuf) = (vec![0; 1 << 20], vec![0; 1 << 20]);
    let mut at = 0;
    loop {
        let n = a.read(&mut abuf)?;
        b.read_exact(&mut bbuf[..n])?;
        if n == 0 {
            return Ok(None);
        }
        if let Some(i) = (0..n).find(|&i| abuf[i] != bbuf[i]) {
            let byte = at + i as u64;
            let part = partitions.iter().rev().find(|p| p.1 <= byte).map_or("the partition table", |p| &p.0);
            return Ok(Some(format!("byte {byte} differs first, in {part}")));
        }
        at += n as u64;
    }
}

/// The names and byte offsets of the partitions in the image's primary GPT.
fn gpt(image: &Path) -> io::Result<Vec<(String, u64)>> {
    let mut table = vec![0; 34 * 512];
    File::open(image)?.read_exact(&mut table)?;
    let entries = &table[1024..];
    Ok(entries
        .chunks(128)
        .filter(|e| e[..16] != [0; 16])
        .map(|e| {
            let first = u64::from_le_bytes(e[32..40].try_into().unwrap());
            let name: Vec<u16> = e[56..].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
            (String::from_utf16_lossy(&name), first * 512)
        })
        .collect())
}
