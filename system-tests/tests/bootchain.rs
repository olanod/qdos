//! The boot chain of the aarch64 image as a board runs it: QEMU starts Alpine's
//! U-Boot as its firmware, U-Boot runs the image's `boot.scr`, and the script
//! boots a slot. Each test runs on a copy of the image in `target/bootchain/<test>/`,
//! without `snapshot=on`, so what the boot writes stays there, and without
//! `-no-reboot`, so a reset boots again: each test counts the script's runs.
//!
//! Run with `just bootchain [profile]`, which names the image and U-Boot in
//! `QDOS_IMAGE` and `QDOS_BIOS`, both in `out/`.

mod common;

use bootstate::{Copies, Position, Seq, Slot, State, Write, env::Blob};
use bundle::{Accept, FileSlot, Keypair, SigningKey, VerifyingKey};
use common::Vm;
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    ops::Range,
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
    process::Command,
    thread::sleep,
    time::{Duration, Instant},
};

/// The first line of every run of the script.
const SCRIPT_RUN: &str = "QD: boot.scr on";
/// The root mounted, which starts the 30 s after which a trial commits.
const ROOT: &str = "Mounted root vda6 at /qdos (read-write)";
/// A run of the script that booted slot A.
const SLOT_A: &[&str] = &["QD: booting slot A", "Booted slot A", "System ready", ROOT];
/// A run of the script that consumed a trial of B and booted it.
const TRIAL_B: &[&str] = &["QD: trial of B consumed", "QD: booting slot B", "Booted slot B", "System ready"];
/// A run of the script that consumed a trial of B whose kernel `booti` refused,
/// before it went on to A.
const B_REFUSED: &[&str] = &["QD: trial of B consumed", "Bad Linux ARM64 Image magic!", "QD: slot B failed"];
/// A system process killed by sysrq, in a trial: the supervisor reboots at once.
const KILLED: &[&str] = &[
    "supervisor: system stopped by signal 9",
    "supervisor: failure log: kept (",
    "supervisor: rebooting after a failure (code=137)",
];
/// How a system stopped by ctrl-alt-del ends.
const ENDING: &[&str] = &["Unmounted /qdos", "supervisor: powering off (code=0)"];
/// The board name in the bundles the tests make.
const BOARD: &str = "qemu-aarch64";
/// Emulated.
const SLOWDOWN: u32 = 4;
/// The smoke test's 30 s, and 5 s for U-Boot, which waits 2 s for a key; times the slowdown.
const BOOT_TIMEOUT: Duration = Duration::from_secs(35);

/// The factory image boots slot A, stops on ctrl-alt-del, and nothing before the
/// data partition was written: a normal boot writes no state.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn boots_slot_a_and_writes_nothing() {
    let (mut chain, ()) = Chain::boot("boots_slot_a_and_writes_nothing", |_, _| ());
    if chain.reached(1, SLOT_A) {
        chain.stop();
    }
    // Printed first, so a failure of the log check still shows it.
    let written = chain.first_write(&[]);
    chain.check(&[SLOT_A]);
    assert!(written.is_none(), "the boot wrote before the data partition: {}", written.unwrap());
    assert!(!chain.vm.log().contains("qd.trial"), "a normal boot is flagged as a trial");
}

/// A trial of B is reset before it commits, as by a power cut: the next boot is A,
/// and it writes no state.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn a_trial_cut_short_boots_the_committed_slot() {
    let (mut chain, armed) = Chain::boot("a_trial_cut_short_boots_the_committed_slot", arm_b);
    if chain.reached(1, TRIAL_B) {
        chain.vm.monitor("system_reset");
        if chain.reached(2, SLOT_A) {
            chain.stop();
        }
    }
    let state = chain.state();
    let written = chain.first_write(&["state1", "state2"]);
    chain.check(&[TRIAL_B, SLOT_A]);
    assert_eq!(state, chain.factory_plus(2, Slot::A, Slot::A), "U-Boot consumes the trial, once");
    assert_eq!(chain.copy(armed.position), armed.blob, "the second boot wrote the state");
    assert!(written.is_none(), "the boots wrote outside the state and data partitions: {}", written.unwrap());
    assert_eq!(chain.trial(1, "B"), Some(true), "the consumed trial is flagged");
    assert_eq!(chain.trial(2, "A"), Some(false), "the committed slot is flagged as a trial");
}

/// `booti` refuses the trial's kernel, and the script boots A in the same run.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn an_unloadable_kernel_falls_back_in_the_same_boot() {
    let (mut chain, _) = Chain::boot("an_unloadable_kernel_falls_back_in_the_same_boot", |disk, parts| {
        break_kernel_b(disk, parts);
        arm_b(disk, parts)
    });
    let fallback = [B_REFUSED, SLOT_A].concat();
    if chain.reached(1, &fallback) {
        chain.stop();
    }
    let state = chain.state();
    chain.check(&[&fallback]);
    assert_eq!(state, chain.factory_plus(2, Slot::A, Slot::A), "U-Boot consumes the trial, once");
    assert_eq!(chain.trial(1, "B"), Some(true), "the consumed trial is flagged");
    assert_eq!(chain.trial(1, "A"), Some(false), "the fallback in the same run is flagged as a trial");
}

/// A bundle of slot A's image is applied to slot B over zeros, as the updater will, and
/// B is armed: the trial boots what `apply` wrote.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn an_applied_bundle_boots() {
    let (mut chain, _) = Chain::boot("an_applied_bundle_boots", |disk, parts| {
        let image = slot_a_image(disk, parts);
        let b = parts.get("slot-b");
        disk.write_all_at(&vec![0; image.len()], b.start).unwrap();
        apply_bundle(disk, b, &bundle_of(&image)).unwrap();
        arm_b(disk, parts)
    });
    let booted = [TRIAL_B, &[ROOT]].concat();
    if chain.reached(1, &booted) {
        chain.stop();
    }
    let state = chain.state();
    chain.check(&[&booted]);
    assert_eq!(state, chain.factory_plus(2, Slot::A, Slot::A), "armed and consumed, not yet committed");
    assert_eq!(chain.trial(1, "B"), Some(true), "the consumed trial is flagged");
}

/// A bundle that ends in the middle of its image: `apply` fails after it wiped slot B's
/// first block and wrote part of the rest. An updater that arms B anyway leaves a slot
/// U-Boot cannot load, and the script boots A in the same run.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn an_update_cut_short_falls_back_in_the_same_boot() {
    let (mut chain, _) = Chain::boot("an_update_cut_short_falls_back_in_the_same_boot", |disk, parts| {
        let image = slot_a_image(disk, parts);
        let whole = bundle_of(&image);
        let cut = &whole[..whole.len() - image.len() / 2];
        let error = apply_bundle(disk, parts.get("slot-b"), cut).unwrap_err();
        assert!(matches!(error, bundle::Error::Truncated), "{error}");
        arm_b(disk, parts)
    });
    let fallback = [&["QD: trial of B consumed", "QD: slot B failed"], SLOT_A].concat();
    if chain.reached(1, &fallback) {
        chain.stop();
    }
    let state = chain.state();
    chain.check(&[&fallback]);
    assert_eq!(state, chain.factory_plus(2, Slot::A, Slot::A), "U-Boot consumes the trial, once");
    assert_eq!(chain.trial(1, "B"), None, "slot B was booted");
    assert_eq!(chain.trial(1, "A"), Some(false), "the fallback in the same run is flagged as a trial");
}

/// The system process of a trial of B is killed before it commits: the supervisor
/// reboots at once, though the system ran for less than its 30 s, and the next boot
/// is A, which finds the failure log.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn a_failing_trial_rolls_back() {
    let (mut chain, _) = Chain::boot("a_failing_trial_rolls_back", arm_b);
    let failed = [TRIAL_B, &[ROOT], KILLED].concat();
    let rolled_back = [SLOT_A, &["An earlier boot ended in a failure, its log is at /qdos/log/failure"]].concat();
    let mut rebooted = None;
    if chain.reached(1, &[TRIAL_B, &[ROOT]].concat()) {
        chain.vm.monitor("sendkey alt-sysrq-i");
        if chain.reached(1, &failed) {
            rebooted = Some(chain.started.elapsed());
            if chain.reached(2, &rolled_back) {
                chain.stop();
            }
        }
    }
    println!("the reboot was seen {rebooted:?} after the VM started");
    let state = chain.state();
    chain.check(&[&failed, &rolled_back]);
    assert_eq!(state, chain.factory_plus(2, Slot::A, Slot::A), "the trial is consumed and not committed");
    assert_eq!(chain.trial(1, "B"), Some(true), "the consumed trial is flagged");
    assert_eq!(chain.trial(2, "A"), Some(false), "the committed slot is flagged as a trial");
    // The system process started after the VM: it ran for less than this.
    assert!(
        rebooted.is_some_and(|t| t < Duration::from_secs(30)),
        "the reboot came {rebooted:?} after the start, so the 30 s rule alone could explain it",
    );
}

/// A trial of B whose root never mounts, as B's own command line keeps btrfs from
/// loading: the system process ends, though nothing killed it, once the trial had its
/// 2 minutes without a commit; the supervisor reboots at once, and the next boot is A.
#[test]
#[ignore = "boots a VM through U-Boot for over 2 minutes; run with `just bootchain_slow`"]
fn a_trial_that_cannot_commit_rolls_back() {
    let (mut chain, _) = Chain::boot("a_trial_that_cannot_commit_rolls_back", |disk, parts| {
        no_btrfs_in_b(disk, parts);
        arm_b(disk, parts)
    });
    let gave_up = [
        TRIAL_B,
        &[
            "Failed to mount vda6",
            "The trial did not commit within 120 s, no root was mounted: it ends, and the committed slot boots next",
            "supervisor: failure log: no root to keep it",
            "supervisor: rebooting after a failure (code=1)",
        ],
    ]
    .concat();
    if chain.reached(1, TRIAL_B) && chain.reached(1, &gave_up) && chain.reached(2, SLOT_A) {
        chain.stop();
    }
    let state = chain.state();
    chain.check(&[&gave_up, SLOT_A]);
    assert_eq!(state, chain.factory_plus(2, Slot::A, Slot::A), "the trial is consumed and not committed");
    assert_eq!(chain.trial(1, "B"), Some(true), "the consumed trial is flagged");
    assert_eq!(chain.trial(2, "A"), Some(false), "the committed slot is flagged as a trial");
}

/// A trial of B that stays healthy for 30 s commits B, and the reset right after keeps
/// it: the next boot is B, not a trial, and writes nothing, also past its 30 s.
#[test]
#[ignore = "boots a VM through U-Boot for over 30 s; run with `just bootchain_slow`"]
fn an_armed_slot_is_committed() {
    let (mut chain, _) = Chain::boot("an_armed_slot_is_committed", arm_b);
    let committed = [TRIAL_B, &[ROOT, "Committed slot B"]].concat();
    let again: &[&str] = &["QD: booting slot B", "Booted slot B", "System ready", ROOT];
    if chain.reached(1, &committed) {
        // Not a clean stop, which would hide a commit that never left the guest.
        chain.vm.monitor("system_reset");
        if chain.reached(2, again) {
            // The root was mounted before it was seen.
            sleep(Duration::from_secs(35));
            chain.stop();
        }
    }
    let written = chain.first_write(&["state1", "state2"]);
    chain.check(&[&committed, again]);
    let state = chain.state();
    assert_eq!(state, chain.factory_plus(3, Slot::B, Slot::B), "armed, consumed and committed, nothing more");
    assert!(written.is_none(), "the boots wrote outside the state and data partitions: {}", written.unwrap());
    assert_eq!(chain.trial(1, "B"), Some(true), "the consumed trial is flagged");
    assert_eq!(chain.trial(2, "B"), Some(false), "the committed slot is flagged as a trial");
    let log = chain.vm.log();
    let quiet = runs(&log).get(1).is_some_and(|run| !run.contains("Committed slot") && !run.contains("uncommitted"));
    assert!(quiet, "the normal boot after the commit logged about committing");
}

/// With both state copies unreadable, the script boots A, and the daemon commits it,
/// which writes the state afresh.
#[test]
#[ignore = "boots a VM through U-Boot for over 30 s; run with `just bootchain_slow`"]
fn lost_state_is_written_again() {
    let blank = [0; bootstate::env::SIZE];
    let (mut chain, ()) = Chain::boot("lost_state_is_written_again", |disk, parts| {
        for at in [Position::First, Position::Second] {
            disk.write_all_at(&blank, parts.state(at).start).unwrap();
        }
    });
    let lost = [
        &["QD: no valid state copy"],
        SLOT_A,
        &["Booted slot A, the boot state was lost", "Committed slot A"],
    ]
    .concat();
    if chain.reached(1, &lost) {
        chain.stop();
    }
    chain.check(&[&lost]);
    let fresh = Copies::read(&blank, &blank).write(Slot::A, Slot::A).unwrap();
    let copies = [Position::First, Position::Second].map(|at| chain.copy(at));
    println!("state: {:?}", Copies::read(&copies[0], &copies[1]).current());
    let expected = match fresh.position {
        Position::First => [fresh.blob, blank],
        Position::Second => [blank, fresh.blob],
    };
    assert!(copies == expected, "the copies are not a first write of {:?}", fresh.state);
    let lost_arg = chain.booting(1, "A").is_some_and(|args| args.iter().any(|a| a == "qd.state=lost"));
    assert!(lost_arg, "slot A was not booted with qd.state=lost");
}

/// The updater writes the bundle on a drive into slot B and arms it, B's trial commits,
/// and the boot after, with the drive still in, writes neither slot again.
#[test]
#[ignore = "boots a VM through U-Boot for over 30 s; run with `just bootchain_slow`"]
fn a_bundle_on_a_drive_is_installed_once() {
    let (mut chain, (image, tag)) = Chain::boot_with_drive("a_bundle_on_a_drive_is_installed_once", Plugged::Virtio, |disk, parts| {
        let image = image_of(disk, parts, b"QDTEST01");
        let (bundle, tag) = signed(&image, 2);
        (bundle, (image, tag))
    });
    let (armed, ignored) = (format!("{tag} on vdb: written to slot B, armed"), format!("{tag} on vdb: ignored, a trial is running"));
    let installed = [SLOT_A, &[&armed]].concat();
    let landed = format!("{tag}: committed in slot B");
    let committed = [TRIAL_B, &[ROOT, &ignored, "Committed slot B", &landed]].concat();
    let already = format!("{tag} on vdb: already in slot B");
    let again: &[&str] = &["QD: booting slot B", "Booted slot B", "System ready", ROOT, &already];
    if chain.reached(1, &installed) {
        chain.vm.monitor("system_reset");
        if chain.reached(2, &committed) {
            chain.vm.monitor("system_reset");
            if chain.reached(3, again) {
                chain.stop();
            }
        }
    }
    let state = chain.state();
    let written = chain.first_write(&["state1", "state2", "slot-b"]);
    chain.check(&[&installed, &committed, again]);
    assert_eq!(state, chain.factory_plus(3, Slot::B, Slot::B), "armed, consumed and committed, nothing more");
    assert!(written.is_none(), "the boots wrote outside the state partitions and slot B: {}", written.unwrap());
    assert!(chain.slot_b_is(&image), "slot B is not the bundle's image followed by the factory's zeros");
    let log = chain.vm.log();
    assert!(!runs(&log)[2].contains("written to slot"), "the third boot wrote a slot");
}

/// The updater's trial of B is reset before it commits: back in A, the updater checks
/// B and arms it again, its second attempt.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn a_trial_cut_short_is_armed_again() {
    let (mut chain, (image, tag)) = Chain::boot_with_drive("a_trial_cut_short_is_armed_again", Plugged::Virtio, |disk, parts| {
        let image = image_of(disk, parts, b"QDTEST02");
        let (bundle, tag) = signed(&image, 2);
        (bundle, (image, tag))
    });
    let (armed, ignored) = (format!("{tag} on vdb: written to slot B, armed"), format!("{tag} on vdb: ignored, a trial is running"));
    let (not_committed, already) = (format!("{tag}: its trial in slot B did not commit"), format!("{tag} on vdb: already in slot B"));
    let installed = [SLOT_A, &[&armed]].concat();
    let trial = [TRIAL_B, &[&ignored]].concat();
    let rearmed = [SLOT_A, &[&not_committed, "Slot B armed again (attempt 2 of 3)", &already]].concat();
    if chain.reached(1, &installed) {
        chain.vm.monitor("system_reset");
        if chain.reached(2, &trial) {
            chain.vm.monitor("system_reset");
            if chain.reached(3, &rearmed) {
                chain.stop();
            }
        }
    }
    let state = chain.state();
    let written = chain.first_write(&["state1", "state2", "slot-b"]);
    chain.check(&[&installed, &trial, &rearmed]);
    assert_eq!(state, chain.factory_plus(3, Slot::A, Slot::B), "armed, consumed, armed again");
    assert!(written.is_none(), "the boots wrote outside the state partitions and slot B: {}", written.unwrap());
    assert!(chain.slot_b_is(&image), "slot B is not the bundle's image followed by the factory's zeros");
}

/// A trial of B, armed by hand, finds a valid bundle on a drive: the other slot, A, is
/// the fallback, and nothing is written to it.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn a_trial_writes_no_slot() {
    let (mut chain, tag) = Chain::boot_with_drive("a_trial_writes_no_slot", Plugged::Virtio, |disk, parts| {
        let (bundle, tag) = signed(&image_of(disk, parts, b"QDTEST03"), 3);
        arm_b(disk, parts);
        (bundle, tag)
    });
    let ignored = format!("{tag} on vdb: ignored, a trial is running");
    let ignored = [TRIAL_B, &[ROOT, &ignored]].concat();
    if chain.reached(1, &ignored) {
        chain.stop();
    }
    let state = chain.state();
    let written = chain.first_write(&["state1", "state2"]);
    chain.check(&[&ignored]);
    assert_eq!(state, chain.factory_plus(2, Slot::A, Slot::A), "armed by hand and consumed, nothing more");
    assert!(written.is_none(), "the trial wrote outside the state partitions: {}", written.unwrap());
}

/// A card holding a bundle is put into a USB card reader that was there, empty, since
/// the boot: the daemon had the kernel check the reader for media, the card's `change`
/// uevent comes, and the updater writes the bundle to slot B and arms it.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn a_card_put_into_a_reader_is_offered() {
    let (mut chain, (image, tag)) = Chain::boot_with_drive("a_card_put_into_a_reader_is_offered", Plugged::Reader, |disk, parts| {
        let image = image_of(disk, parts, b"QDTEST05");
        let (bundle, tag) = signed(&image, 2);
        (bundle, (image, tag))
    });
    let polled = "sda is removable: its media is checked every 2000 ms";
    let armed = format!("{tag} on sda: written to slot B, armed");
    let installed = [SLOT_A, &[polled, &armed]].concat();
    if chain.reached(1, &[SLOT_A, &[polled]].concat()) {
        chain.insert_card();
        if chain.reached(1, &installed) {
            chain.stop();
        }
    }
    let state = chain.state();
    let written = chain.first_write(&["state1", "state2", "slot-b"]);
    chain.check(&[&installed]);
    assert_eq!(state, chain.factory_plus(1, Slot::A, Slot::B), "armed, nothing more");
    assert!(written.is_none(), "the boot wrote outside the state partitions and slot B: {}", written.unwrap());
    assert!(chain.slot_b_is(&image), "slot B is not the bundle's image followed by the factory's zeros");
}

/// A drive holds a bad copy of a signed bundle, one bit of its image changed: it is
/// refused before anything is written, and not held against the bundle. Mended, the
/// copy installs at the next boot.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn a_bad_copy_is_refused_and_a_good_one_installs() {
    let (mut chain, (image, tag, at)) = Chain::boot_with_drive("a_bad_copy_is_refused_and_a_good_one_installs", Plugged::Virtio, |disk, parts| {
        let image = image_of(disk, parts, b"QDTEST04");
        let (mut bundle, tag) = signed(&image, 4);
        let at = bundle.len() - image.len() / 2;
        bundle[at] ^= 1;
        (bundle, (image, tag, at))
    });
    let refused = format!("{tag} on vdb: not installed, nothing written: the image does not match the manifest's hash");
    let armed = format!("{tag} on vdb: written to slot B, armed");
    let (refused, installed) = ([SLOT_A, &[&refused]].concat(), [SLOT_A, &[&armed]].concat());
    let mut untouched = None;
    if chain.reached(1, &refused) {
        untouched = Some(chain.first_write(&[]));
        chain.mend_drive(at);
        chain.vm.monitor("system_reset");
        if chain.reached(2, &installed) {
            chain.stop();
        }
    }
    let state = chain.state();
    let written = chain.first_write(&["state1", "state2", "slot-b"]);
    chain.check(&[&refused, &installed]);
    assert_eq!(untouched, Some(None), "the bad copy was not refused, or the boot wrote before the data partition");
    assert_eq!(state, chain.factory_plus(1, Slot::A, Slot::B), "armed, nothing more");
    assert!(written.is_none(), "the boots wrote outside the state partitions and slot B: {}", written.unwrap());
    assert!(chain.slot_b_is(&image), "slot B is not the bundle's image followed by the factory's zeros");
}

/// A VM booting a copy of the image.
struct Chain {
    vm: Vm,
    work: PathBuf,
    image: PathBuf,
    disk: File,
    parts: Partitions,
    /// The image's current state.
    factory: State,
    /// When the VM was started.
    started: Instant,
}

impl Chain {
    /// Copies the image to the test's directory, lets `prepare` change the copy and
    /// boots it. Returns what `prepare` did.
    fn boot<T>(test: &str, prepare: impl FnOnce(&File, &Partitions) -> T) -> (Chain, T) {
        Self::start(test, Plugged::Virtio, |disk, parts| (None, prepare(disk, parts)))
    }

    /// As [`Chain::boot`], with a second drive, read-only, holding the bundle `prepare`
    /// returns, padded to whole sectors as a stick written with `dd` is, plugged in as
    /// `plugged` says.
    fn boot_with_drive<T>(
        test: &str,
        plugged: Plugged,
        prepare: impl FnOnce(&File, &Partitions) -> (Vec<u8>, T),
    ) -> (Chain, T) {
        Self::start(test, plugged, |disk, parts| {
            let (mut bundle, prepared) = prepare(disk, parts);
            bundle.resize(bundle.len().next_multiple_of(512), 0);
            (Some(bundle), prepared)
        })
    }

    fn start<T>(
        test: &str,
        plugged: Plugged,
        prepare: impl FnOnce(&File, &Partitions) -> (Option<Vec<u8>>, T),
    ) -> (Chain, T) {
        let var = |name| env::var(name).unwrap_or_else(|_| panic!("{name} is unset; run with `just bootchain`"));
        let out = common::root().join("out");
        let image = out.join(var("QDOS_IMAGE"));
        let work = common::work_dir("bootchain", test);
        let path = work.join("disk.img");
        fs::copy(&image, &path).unwrap();
        let parts = Partitions::read(&image).unwrap();
        let factory = current(&copies(&File::open(&image).unwrap(), &parts));
        let disk = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let (drive, prepared) = prepare(&disk, &parts);

        let mut qemu = Command::new("qemu-system-aarch64");
        // Pointer authentication is slow unless QEMU may use its own algorithm. No
        // network card, which U-Boot would boot from when the disk fails it.
        qemu.args(["-M", "virt", "-cpu", "max,pauth-impdef=on", "-m", "1024", "-smp", "2"])
            .args(["-nic", "none", "-device", "virtio-keyboard-pci"])
            .arg("-bios")
            .arg(out.join(var("QDOS_BIOS")))
            // cache=unsafe: QEMU ignores the guest's flushes. Otherwise the first one
            // (the root's mount) waits for the host to write back the whole fresh copy,
            // which takes tens of seconds with the cases in parallel. No case can see
            // a flush: a reset keeps QEMU's own view of the disk, and the file is read
            // after QEMU exits.
            .arg("-drive")
            .arg(format!("file={},if=virtio,format=raw,cache=unsafe", path.display()));
        if let Some(drive) = drive {
            let path = work.join("drive.img");
            fs::write(&path, drive).unwrap();
            match plugged {
                // After the disk, so that the guest names it vdb.
                Plugged::Virtio => {
                    qemu.arg("-drive").arg(format!("file={},if=virtio,format=raw,readonly=on", path.display()));
                }
                Plugged::Reader => {
                    qemu.args(["-device", "qemu-xhci", "-drive", "if=none,id=card,readonly=on"])
                        .args(["-device", "usb-storage,drive=card,removable=on"]);
                }
            }
        }
        let started = Instant::now();
        let vm = Vm::start(qemu, &work, SLOWDOWN);
        (Chain { vm, work, image, disk, parts, factory, started }, prepared)
    }

    /// Puts the drive into the reader it was left out of ([`Plugged::Reader`]).
    fn insert_card(&mut self) {
        self.vm.monitor(&format!("change card {} raw", self.work.join("drive.img").display()));
    }

    /// Flips back the bit at `at` of the drive's bundle, which the test flipped, while
    /// the VM runs: QEMU reads the file as it is now.
    fn mend_drive(&self, at: usize) {
        let drive = OpenOptions::new().read(true).write(true).open(self.work.join("drive.img")).unwrap();
        let mut byte = [0];
        drive.read_exact_at(&mut byte, at as u64).unwrap();
        drive.write_all_at(&[byte[0] ^ 1], at as u64).unwrap();
    }

    /// Waits until the `run`th run of the script (from 1) has printed `markers`, and
    /// tells whether it has and the VM still runs.
    fn reached(&mut self, run: usize, markers: &[&str]) -> bool {
        let started = Instant::now();
        let done = |log: &str| runs(log).get(run - 1).is_some_and(|text| markers.iter().all(|m| text.contains(m)));
        self.vm.wait_until(BOOT_TIMEOUT, done);
        println!("waited {:?} for run {run} of the script", started.elapsed());
        done(&self.vm.log()) && !self.vm.exited()
    }

    /// Stops the system with ctrl-alt-del.
    fn stop(&mut self) {
        self.vm.monitor("sendkey ctrl-alt-delete");
        self.vm.wait_for_exit();
    }

    /// Requires one run of the script for each item of `expected`, each with its
    /// markers, then the [`ENDING`] of the last.
    fn check(&mut self, expected: &[&[&str]]) {
        let log = self.vm.log();
        let seen = runs(&log);
        let missing: Vec<_> = expected
            .iter()
            .zip(&seen)
            .enumerate()
            .flat_map(|(i, (markers, run))| markers.iter().filter(|m| !run.contains(**m)).map(move |m| (i + 1, *m)))
            .collect();
        println!("{} runs of the script, {} expected; missing (run, marker): {missing:?}", seen.len(), expected.len());
        self.vm.check(&[], ENDING);
        assert!(
            seen.len() == expected.len() && missing.is_empty(),
            "expected {} runs of the script, saw {}; missing (run, marker): {missing:?}; serial log in {}",
            expected.len(),
            seen.len(),
            self.work.display(),
        );
    }

    /// The copy's current state, printed.
    fn state(&self) -> State {
        let state = current(&copies(&self.disk, &self.parts));
        println!("state: {state:?}");
        state
    }

    /// One state copy of the disk.
    fn copy(&self, at: Position) -> Blob {
        let [first, second] = copies(&self.disk, &self.parts);
        match at {
            Position::First => first,
            Position::Second => second,
        }
    }

    /// The kernel arguments on the `run`th run's `QD: booting slot <slot>:` line, if
    /// it printed one.
    fn booting(&self, run: usize, slot: &str) -> Option<Vec<String>> {
        let log = self.vm.log();
        let line = runs(&log).get(run - 1)?.lines().find_map(|l| l.strip_prefix(&format!("QD: booting slot {slot}: ")))?;
        Some(line.split_ascii_whitespace().map(str::to_owned).collect())
    }

    /// Whether the `run`th run booted `slot` with `qd.trial`; `None` if it did not boot it.
    fn trial(&self, run: usize, slot: &str) -> Option<bool> {
        self.booting(run, slot).map(|args| args.iter().any(|a| a == "qd.trial"))
    }

    /// The state `writes` state writes after the factory's.
    fn factory_plus(&self, writes: u32, slot: Slot, next: Slot) -> State {
        State { seq: Seq::new(self.factory.seq.get() + writes).unwrap(), slot, next }
    }

    /// Whether slot B holds `image` followed by zeros, as the factory's slot does after
    /// its last used block.
    fn slot_b_is(&self, image: &[u8]) -> bool {
        let b = self.parts.get("slot-b");
        let mut slot = vec![0; (b.end - b.start) as usize];
        self.disk.read_exact_at(&mut slot, b.start).unwrap();
        slot[..image.len()] == *image && slot[image.len()..].iter().all(|&x| x == 0)
    }

    /// Where the copy first differs from the image before the `data` partition, outside
    /// the partitions named in `skip`, printed.
    fn first_write(&self, skip: &[&str]) -> Option<String> {
        let written = first_write(&self.image, &self.disk, &self.parts, skip).unwrap();
        println!("before the data partition: {}", written.as_deref().unwrap_or("unchanged"));
        written
    }
}

/// Where the drive with the bundle is plugged in.
#[derive(Clone, Copy)]
enum Plugged {
    /// A virtio disk, there from the start.
    Virtio,
    /// A card for an empty USB card reader, which is there from the start: the test
    /// puts the card in ([`Chain::insert_card`]).
    Reader,
}

/// The log of each run of the script, from its first line.
fn runs(log: &str) -> Vec<&str> {
    log.split(SCRIPT_RUN).skip(1).collect()
}

/// Arms a trial of B, as the updater will: committed A, B next, written to the copy
/// that is not current. Returns the write.
fn arm_b(disk: &File, parts: &Partitions) -> Write {
    let [first, second] = copies(disk, parts);
    let write = Copies::read(&first, &second).write(Slot::A, Slot::B).unwrap();
    disk.write_all_at(&write.blob, parts.state(write.position).start).unwrap();
    write
}

/// Slot A up to its last block that is not all zeros, as an update would carry it.
/// qdboot cuts at its last used block, which is later if a file ends in a block of
/// zeros; here that makes no difference, since what follows the cut in slot B is zeros
/// too: zeroed by the test, or the factory's bytes, which are slot A's.
fn slot_a_image(disk: &File, parts: &Partitions) -> Vec<u8> {
    let a = parts.get("slot-a");
    let mut image = vec![0; (a.end - a.start) as usize];
    disk.read_exact_at(&mut image, a.start).unwrap();
    let block = bundle::BLOCK as usize;
    let used = image.chunks(block).rposition(|b| b.iter().any(|&x| x != 0)).expect("slot A is empty");
    image.truncate((used + 1) * block);
    image
}

/// Slot A's image with `oem` as its filesystem's OEM name (bytes 3 to 11 of the boot
/// sector), which nothing reads: a bootable image whose bytes differ from both slots'.
fn image_of(disk: &File, parts: &Partitions, oem: &[u8; 8]) -> Vec<u8> {
    let mut image = slot_a_image(disk, parts);
    image[3..11].copy_from_slice(oem);
    image
}

/// A bundle of `image` at `version`, signed with the development key the image takes,
/// and how the daemon names it in the log.
fn signed(image: &[u8], version: u64) -> (Vec<u8>, String) {
    let keys = common::root().join("keys");
    let mut bundle = vec![];
    bundle::write(&mut bundle, BOARD, version, image, &dev_key()).unwrap();
    // Checked with the key the image carries.
    let public = VerifyingKey::try_from(&fs::read(keys.join("dev.pub")).unwrap()[..]).expect("keys/dev.pub is a key");
    let accept = Accept { key: &public, board: BOARD };
    let id = bundle::read_header(&mut &bundle[..], &accept).expect("keys/dev.key is the private half of keys/dev.pub").id;
    let tag = format!("Bundle {:02x}{:02x}{:02x}{:02x} version {version}", id[0], id[1], id[2], id[3]);
    (bundle, tag)
}

/// `keys/dev.key`, whose public half `keys/dev.pub` the image carries.
fn dev_key() -> SigningKey {
    let keys = common::root().join("keys");
    let secret = fs::read(keys.join("dev.key")).unwrap_or_else(|e| {
        panic!(
            "keys/dev.key: {e}. It is the private half of keys/dev.pub and is not in git: copy it from \
             the development host, or make a new pair with `cargo run -p qdboot -- keygen keys/dev`, which \
             replaces keys/dev.pub, and commit that"
        )
    });
    bundle::secret_key(&secret).expect("keys/dev.key is not a bundle secret key")
}

/// The test's own key; a fixed one is as good as any.
fn bundle_key() -> SigningKey {
    bundle::key_pair(&[1; bundle::SEEDS])
}

/// A bundle of `image` for this board.
fn bundle_of(image: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    bundle::write(&mut out, BOARD, 1, image, &bundle_key()).unwrap();
    out
}

/// Applies `bundle` to the slot at `range` of `disk`, as the updater does after its check of the image.
fn apply_bundle(disk: &File, range: Range<u64>, mut bundle: &[u8]) -> Result<(), bundle::Error> {
    let key = bundle_key().verifying_key();
    let accept = Accept { key: &key, board: BOARD };
    let verified = bundle::read_header(&mut bundle, &accept)?;
    bundle::write_image(&mut bundle, &verified.manifest, &mut FileSlot::new(disk, range))
}

/// Both state copies.
fn copies(disk: &File, parts: &Partitions) -> [Blob; 2] {
    [Position::First, Position::Second].map(|at| {
        let mut blob = [0; bootstate::env::SIZE];
        disk.read_exact_at(&mut blob, parts.state(at).start).unwrap();
        blob
    })
}

fn current([first, second]: &[Blob; 2]) -> State {
    Copies::read(first, second).current().expect("a valid state copy").1
}

/// Overwrites the magic of slot B's arm64 `Image`, so `booti` refuses it. Both slots
/// hold the same filesystem, so slot A must have the same header at the same place.
fn break_kernel_b(disk: &File, parts: &Partitions) {
    let (a, b) = (parts.get("slot-a").start, parts.get("slot-b"));
    let at = kernel(disk, b.clone());
    let header = |at| {
        let mut header = [0; 64];
        disk.read_exact_at(&mut header, at).unwrap();
        header
    };
    assert_eq!(header(at), header(a + at - b.start), "slot A's kernel is elsewhere");
    disk.write_all_at(b"QDOS", at + 56).unwrap();
}

/// Puts `module_blacklist=btrfs` into slot B's command line, over a word of the same
/// length, so that B cannot mount the root, which A can.
fn no_btrfs_in_b(disk: &File, parts: &Partitions) {
    const WORD: &[u8] = b"vt.global_cursor_default=0";
    let b = parts.get("slot-b");
    let mut sector = [0; 512];
    let lines: Vec<_> = b
        .step_by(512)
        .filter(|&at| {
            disk.read_exact_at(&mut sector, at).unwrap();
            sector.starts_with(b"bootargs=")
        })
        .collect();
    assert_eq!(lines.len(), 1, "one command line in slot B, found {lines:?}");
    disk.read_exact_at(&mut sector, lines[0]).unwrap();
    let at = sector.windows(WORD.len()).position(|w| w == WORD).expect("the board's command line has changed");
    disk.write_all_at(format!("{:1$}", "module_blacklist=btrfs", WORD.len()).as_bytes(), lines[0] + at as u64).unwrap();
}

/// The offset of the one arm64 `Image` header in `range`, without reading the
/// filesystem: a file's data starts on a sector, and the header has `ARMd` at 56.
fn kernel(disk: &File, range: Range<u64>) -> u64 {
    let mut buf = vec![0; 1 << 20];
    let mut found = vec![];
    for at in range.clone().step_by(buf.len()) {
        let n = buf.len().min((range.end - at) as usize);
        disk.read_exact_at(&mut buf[..n], at).unwrap();
        found.extend((0..n).step_by(512).filter(|&i| &buf[i + 56..i + 60] == b"ARMd").map(|i| at + i as u64));
    }
    assert_eq!(found.len(), 1, "one arm64 Image header in {range:?}, found {found:?}");
    found[0]
}

/// Where `copy` first differs from `image` before the image's `data` partition, by
/// partition, outside the partitions in `skip`; `None` if it does not.
fn first_write(image: &Path, copy: &File, parts: &Partitions, skip: &[&str]) -> io::Result<Option<String>> {
    let image = File::open(image)?;
    let end = parts.get("data").start;
    let (mut a, mut b) = (vec![0; 1 << 20], vec![0; 1 << 20]);
    for at in (0..end).step_by(a.len()) {
        let n = a.len().min((end - at) as usize);
        image.read_exact_at(&mut a[..n], at)?;
        copy.read_exact_at(&mut b[..n], at)?;
        if a[..n] == b[..n] {
            continue;
        }
        let mut differs = (0..n).filter(|&i| a[i] != b[i]).map(|i| at + i as u64);
        if let Some(byte) = differs.find(|&byte| !skip.contains(&parts.of(byte))) {
            return Ok(Some(format!("byte {byte} differs first, in {}", parts.of(byte))));
        }
    }
    Ok(None)
}

/// The names and byte ranges of the partitions in the image's primary GPT.
struct Partitions(Vec<(String, Range<u64>)>);

impl Partitions {
    fn read(image: &Path) -> io::Result<Self> {
        let mut table = vec![0; 34 * 512];
        File::open(image)?.read_exact(&mut table)?;
        let lba = |e: &[u8], at: usize| u64::from_le_bytes(e[at..at + 8].try_into().unwrap()) * 512;
        let entries = &table[1024..];
        Ok(Self(
            entries
                .chunks(128)
                .filter(|e| e[..16] != [0; 16])
                .map(|e| {
                    let name: Vec<u16> =
                        e[56..].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                    (String::from_utf16_lossy(&name), lba(e, 32)..lba(e, 40) + 512)
                })
                .collect(),
        ))
    }

    fn get(&self, name: &str) -> Range<u64> {
        let found = self.0.iter().find(|p| p.0 == name);
        found.unwrap_or_else(|| panic!("no partition {name}")).1.clone()
    }

    fn state(&self, at: Position) -> Range<u64> {
        self.get(match at {
            Position::First => "state1",
            Position::Second => "state2",
        })
    }

    /// The partition holding `byte`.
    fn of(&self, byte: u64) -> &str {
        self.0.iter().find(|p| p.1.contains(&byte)).map_or("no partition", |p| &p.0)
    }
}
