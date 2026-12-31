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
/// A run of the script that booted slot A, or B.
const SLOT_A: &[&str] = &["QD: booting slot A", "Booted slot A", "System ready", ROOT];
const SLOT_B: &[&str] = &["QD: booting slot B", "Booted slot B", "System ready", ROOT];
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
/// The partitions before `data` that the boots may write: the state copies, and
/// slot B too.
const STATE: &[&str] = &["state1", "state2"];
const STATE_AND_B: &[&str] = &["state1", "state2", "slot-b"];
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
    chain.run(&[SLOT_A], &[]);
    assert!(!chain.vm.log().contains("qd.trial"), "a normal boot is flagged as a trial");
}

/// A trial of B is reset before it commits, as by a power cut: the next boot is A,
/// and it writes no state.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn a_trial_cut_short_boots_the_committed_slot() {
    let (mut chain, armed) = Chain::boot("a_trial_cut_short_boots_the_committed_slot", arm_b);
    chain.run(&[TRIAL_B, SLOT_A], STATE);
    chain.assert_state(2, Slot::A, Slot::A, "U-Boot consumes the trial, once");
    assert_eq!(chain.copy(armed.position), armed.blob, "the second boot wrote the state");
    chain.assert_trials(&[(1, "B", Some(true)), (2, "A", Some(false))]);
}

/// `booti` refuses the trial's kernel, and the script boots A in the same run.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn an_unloadable_kernel_falls_back_in_the_same_boot() {
    let (mut chain, _) = Chain::boot("an_unloadable_kernel_falls_back_in_the_same_boot", |disk, parts| {
        break_kernel_b(disk, parts);
        arm_b(disk, parts)
    });
    chain.run(&[&[B_REFUSED, SLOT_A].concat()], STATE_AND_B);
    chain.assert_state(2, Slot::A, Slot::A, "U-Boot consumes the trial, once");
    chain.assert_trials(&[(1, "B", Some(true)), (1, "A", Some(false))]);
}

/// The script runs the board's command only before the first kernel: after `booti` refused
/// the trial's, A boots without it. On the A7Z a second one hangs.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn the_board_command_runs_once() {
    let (mut chain, _) = Chain::boot("the_board_command_runs_once", |disk, parts| {
        set_board_command(disk, parts, "qd_before_booti", "echo Before the kernel");
        break_kernel_b(disk, parts);
        arm_b(disk, parts)
    });
    chain.run(&[&[B_REFUSED, SLOT_A].concat()], &["boot", "state1", "state2", "slot-b"]);
    assert_eq!(chain.vm.log().matches("Before the kernel").count(), 1);
}

/// A slot that can't be read after the board's command for a faster read is tried once more without
/// it, still as the trial it is, before the other. Here the command names a disk that isn't there.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn a_slot_that_a_faster_read_fails_is_tried_again() {
    fails_at_first("a_slot_that_a_faster_read_fails_is_tried_again", "qd_dev", "virtio 9", "virtio 0");
}

/// So is one of which only the command line can't be read: the kernel isn't started without it. Here
/// the command names an address outside the memory, which only this file is loaded to.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn a_slot_without_its_command_line_is_tried_again() {
    let test = "a_slot_without_its_command_line_is_tried_again";
    let chain = fails_at_first(test, "qd_buf", "0", "${kernel_addr_r}");
    let args = chain.booting(1, "B").expect("B wasn't started");
    assert!(args.iter().any(|arg| arg.starts_with("console=")), "B started without its command line: {args:?}");
}

/// Boots a trial of B with an `after_dev` that sets the script's `variable` to `wrong`. The script's
/// `dev` sets it `right` again, as on a card it sets the clock back: `${devtype} dev ${devnum}` is then
/// `run right dev 0`, and `run` runs the variables it is given, `right` first. Requires that B fails
/// once, then starts, as the trial.
fn fails_at_first(test: &str, variable: &str, wrong: &str, right: &str) -> Chain {
    let (mut chain, _) = Chain::boot(test, |disk, parts| {
        let command = format!("setenv right setenv {variable} {right}; setenv {variable} {wrong}; setenv devtype run right");
        set_board_command(disk, parts, "qd_after_dev", &command);
        arm_b(disk, parts)
    });
    chain.run(&[&[&["QD: trial of B consumed", "QD: slot B failed"], SLOT_B].concat()], &["boot", "state1", "state2"]);
    assert_eq!(chain.vm.log().matches("QD: trying slot").count(), 2);
    chain.assert_trials(&[(1, "B", Some(true))]);
    chain
}

/// The A7Z's `after_dev` gives its card the clock for high speed only if U-Boot left the clock's
/// register as it does for a card that has it. Here a word of memory is that register, and the
/// script is only this test of the command.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn the_a7z_card_gets_the_clock_it_can_take() {
    let board = fs::read_to_string(common::root().join("boards/a7z.toml")).unwrap();
    let command = board.lines().find_map(|line| line.strip_prefix("after_dev = ")).expect("no `after_dev`");
    let command = command.replace("0x2002d00", "0x48000000");
    let script = format!(
        "setenv qd_after_dev {command}\n\
         for was in 81000007 8100000f 0; do\n\
         mw 0x48000000 ${{was}}; run qd_after_dev; echo \"QD: was ${{was}}\"; md.l 0x48000000 1\n\
         done\n\
         echo \"QD: tried\"\n#"
    );
    let (mut chain, ()) = Chain::boot("the_a7z_card_gets_the_clock_it_can_take", |disk, parts| {
        change_script(disk, parts, |old| old.copy_from_slice(format!("{script:0$}", old.len()).as_bytes()));
    });
    chain.vm.wait_until(BOOT_TIMEOUT, |log| log.contains("QD: tried"));
    let log = chain.vm.log();
    for (was, set) in [("81000007", "81000003"), ("8100000f", "81000007"), ("0", "81000007")] {
        let after = log.lines().skip_while(|line| !line.ends_with(&format!("QD: was {was}"))).nth(1);
        assert!(after.is_some_and(|line| line.starts_with(&format!("48000000: {set}"))), "{was}: {after:?} in\n{log}");
    }
}

/// A bundle of a bootable image is applied to slot B over zeros, as the updater will,
/// and B is armed: the trial boots what `apply` wrote.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn an_applied_bundle_boots() {
    let (mut chain, _) = Chain::boot("an_applied_bundle_boots", |disk, parts| {
        let (bundle, (image, _)) = signed(disk, parts, b"QDTEST06", 1);
        let b = parts.get("slot-b");
        disk.write_all_at(&vec![0; image.len()], b.start).unwrap();
        apply_bundle(disk, b, &bundle).unwrap();
        arm_b(disk, parts)
    });
    chain.run(&[&[TRIAL_B, &[ROOT]].concat()], STATE_AND_B);
    chain.assert_state(2, Slot::A, Slot::A, "armed and consumed, not yet committed");
    chain.assert_trials(&[(1, "B", Some(true))]);
}

/// A bundle that ends in the middle of its image: `apply` fails after it wiped slot B's
/// first block and wrote part of the rest. An updater that arms B anyway leaves a slot
/// U-Boot cannot load, and the script boots A in the same run.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn an_update_cut_short_falls_back_in_the_same_boot() {
    let (mut chain, _) = Chain::boot("an_update_cut_short_falls_back_in_the_same_boot", |disk, parts| {
        let (whole, (image, _)) = signed(disk, parts, b"QDTEST07", 1);
        let error = apply_bundle(disk, parts.get("slot-b"), &whole[..whole.len() - image.len() / 2]).unwrap_err();
        assert!(matches!(error, bundle::Error::Truncated), "{error}");
        arm_b(disk, parts)
    });
    chain.run(&[&[&["QD: trial of B consumed", "QD: slot B failed"], SLOT_A].concat()], STATE_AND_B);
    chain.assert_state(2, Slot::A, Slot::A, "U-Boot consumes the trial, once");
    chain.assert_trials(&[(1, "B", None), (1, "A", Some(false))]);
}

/// The system process of a trial of B is killed before it commits: the supervisor
/// reboots, though the system ran for less than its 30 s, and the next boot is A,
/// which finds the failure log. Without a trial it would power off, but not once the
/// 30 s are over: on a machine as slow as that, this test proves less.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn a_failing_trial_rolls_back() {
    let (mut chain, _) = Chain::boot("a_failing_trial_rolls_back", arm_b);
    let failed = [TRIAL_B, &[ROOT], KILLED].concat();
    let rolled_back = [SLOT_A, &["An earlier boot ended in a failure, its log is at /qdos/log/failure"]].concat();
    if chain.reached(1, &[TRIAL_B, &[ROOT]].concat()) {
        chain.vm.monitor("sendkey alt-sysrq-i");
        if chain.reached(1, &failed) && chain.reached(2, &rolled_back) {
            chain.stop();
        }
    }
    chain.check(&[&failed, &rolled_back], STATE);
    chain.assert_state(2, Slot::A, Slot::A, "the trial is consumed and not committed");
    chain.assert_trials(&[(1, "B", Some(true)), (2, "A", Some(false))]);
}

/// The essential app of a trial of B exits before it is ready, as B's own command
/// line tells it to: the trial ends at once, not after its 2 minutes, and the next
/// boot is A, whose app runs.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn an_essential_app_that_fails_rolls_the_trial_back() {
    let (mut chain, _) = Chain::boot("an_essential_app_that_fails_rolls_the_trial_back", |disk, parts| {
        in_b_cmdline(disk, parts, "qd.user-test=test:exit");
        arm_b(disk, parts)
    });
    let failed = [
        TRIAL_B,
        &[
            ROOT,
            "App test ended: exit code 0",
            "In the trial, essential app test failed: it ends, and the committed slot boots next",
            "supervisor: failure log: kept (",
            "supervisor: rebooting after a failure (code=1)",
        ],
    ]
    .concat();
    let rolled_back = [SLOT_A, &["Essential app test is ready"]].concat();
    if chain.reached(1, &failed) && chain.reached(2, &rolled_back) {
        chain.stop();
    }
    chain.check(&[&failed, &rolled_back], STATE_AND_B);
    chain.assert_state(2, Slot::A, Slot::A, "the trial is consumed and not committed");
    chain.assert_trials(&[(1, "B", Some(true)), (2, "A", Some(false))]);
}

/// A trial of B whose root never mounts, as B's own command line keeps btrfs from
/// loading: the system process ends, though nothing killed it, once the trial had its
/// 2 minutes without a commit; the supervisor reboots at once, and the next boot is A.
#[test]
#[ignore = "boots a VM through U-Boot for over 2 minutes; run with `just bootchain_slow`"]
fn a_trial_that_cannot_commit_rolls_back() {
    let (mut chain, _) = Chain::boot("a_trial_that_cannot_commit_rolls_back", |disk, parts| {
        // B cannot mount the root, which A can.
        in_b_cmdline(disk, parts, "module_blacklist=btrfs");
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
    chain.check(&[&gave_up, SLOT_A], STATE_AND_B);
    chain.assert_state(2, Slot::A, Slot::A, "the trial is consumed and not committed");
    chain.assert_trials(&[(1, "B", Some(true)), (2, "A", Some(false))]);
}

/// The essential app of a trial of B runs but never says it is ready, as B's own
/// command line tells it: the healthy trial does not commit, ends once it had its 2
/// minutes, naming the app, and the next boot is A.
#[test]
#[ignore = "boots a VM through U-Boot for over 2 minutes; run with `just bootchain_slow`"]
fn a_trial_whose_essential_app_is_never_ready_rolls_back() {
    let (mut chain, _) = Chain::boot("a_trial_whose_essential_app_is_never_ready_rolls_back", |disk, parts| {
        in_b_cmdline(disk, parts, "qd.user-test=test:unready");
        arm_b(disk, parts)
    });
    let gave_up = [
        TRIAL_B,
        &[
            ROOT,
            "The trial did not commit within 120 s: it ends, and the committed slot boots next; \
             it waited for essential apps test",
            "supervisor: failure log: kept (",
            "supervisor: rebooting after a failure (code=1)",
        ],
    ]
    .concat();
    if chain.reached(1, &[TRIAL_B, &[ROOT]].concat()) && chain.reached(1, &gave_up) && chain.reached(2, SLOT_A) {
        chain.stop();
    }
    chain.check(&[&gave_up, SLOT_A], STATE_AND_B);
    chain.assert_state(2, Slot::A, Slot::A, "the trial is consumed and not committed");
    chain.assert_trials(&[(1, "B", Some(true)), (2, "A", Some(false))]);
    let log = chain.vm.log();
    assert!(!runs(&log)[0].contains("Committed slot"), "the trial committed though its essential app was not ready");
}

/// A trial of B that stays healthy for 30 s, its essential app ready, commits B, and
/// the reset right after keeps it: the next boot is B, not a trial, and writes
/// nothing, also past its 30 s.
#[test]
#[ignore = "boots a VM through U-Boot for over 30 s; run with `just bootchain_slow`"]
fn an_armed_slot_is_committed() {
    let (mut chain, _) = Chain::boot("an_armed_slot_is_committed", arm_b);
    let committed = [TRIAL_B, &[ROOT, "Essential app test is ready", "Committed slot B"]].concat();
    if chain.reached(1, &committed) {
        // Not a clean stop, which would hide a commit that never left the guest.
        chain.vm.monitor("system_reset");
        if chain.reached(2, SLOT_B) {
            // The root was mounted before it was seen.
            sleep(Duration::from_secs(35));
            chain.stop();
        }
    }
    chain.check(&[&committed, SLOT_B], STATE);
    chain.assert_state(3, Slot::B, Slot::B, "armed, consumed and committed, nothing more");
    chain.assert_trials(&[(1, "B", Some(true)), (2, "B", Some(false))]);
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
    let lost = [&["QD: no valid state copy"], SLOT_A, &["Booted slot A, the boot state was lost", "Committed slot A"]];
    chain.run(&[&lost.concat()], STATE);
    let fresh = Copies::read(&blank, &blank).write(Slot::A, Slot::A).unwrap();
    let expected = match fresh.position {
        Position::First => [fresh.blob, blank],
        Position::Second => [blank, fresh.blob],
    };
    assert!(copies(&chain.disk, &chain.parts) == expected, "the copies are not a first write of {:?}", fresh.state);
    let lost_arg = chain.booting(1, "A").is_some_and(|args| args.iter().any(|a| a == "qd.state=lost"));
    assert!(lost_arg, "slot A was not booted with qd.state=lost");
}

/// The updater writes the bundle on a drive into slot B and arms it, B's trial commits,
/// and the boot after, with the drive still in, writes neither slot again.
#[test]
#[ignore = "boots a VM through U-Boot for over 30 s; run with `just bootchain_slow`"]
fn a_bundle_on_a_drive_is_installed_once() {
    let test = "a_bundle_on_a_drive_is_installed_once";
    let (mut chain, (image, tag)) = Chain::boot_with_drive(test, Plugged::Virtio, |d, p| signed(d, p, b"QDTEST01", 2));
    let armed = format!("{tag} on vdb: written to slot B, armed");
    let ignored = format!("{tag} on vdb: ignored, a trial is running");
    let (landed, already) = (format!("{tag}: committed in slot B"), format!("{tag} on vdb: already in slot B"));
    let committed = [TRIAL_B, &[ROOT, &ignored, "Committed slot B", &landed]].concat();
    chain.run(&[&[SLOT_A, &[&armed]].concat(), &committed, &[SLOT_B, &[&already]].concat()], STATE_AND_B);
    chain.assert_state(3, Slot::B, Slot::B, "armed, consumed and committed, nothing more");
    assert!(chain.slot_b_is(&image), "slot B is not the bundle's image followed by the factory's zeros");
    assert!(!runs(&chain.vm.log())[2].contains("written to slot"), "the third boot wrote a slot");
}

/// The slots and the state are written anew after B committed a bundle, as `qdboot write`
/// does on a card whose `data` it keeps: the record there says that B holds the bundle, but
/// the updater sees that it doesn't, and installs it from the drive again.
#[test]
#[ignore = "boots a VM through U-Boot for over 30 s; run with `just bootchain_slow`"]
fn a_bundle_is_installed_again_on_a_card_written_anew() {
    let test = "a_bundle_is_installed_again_on_a_card_written_anew";
    let (mut chain, (image, tag)) = Chain::boot_with_drive(test, Plugged::Virtio, |d, p| signed(d, p, b"QDTEST09", 2));
    let (armed, landed) = (format!("{tag} on vdb: written to slot B, armed"), format!("{tag}: committed in slot B"));
    let (first, committed) = ([SLOT_A, &[&armed]].concat(), [TRIAL_B, &[&landed]].concat());
    if chain.reached(1, &first) {
        chain.vm.monitor("system_reset");
        if chain.reached(2, &committed) {
            let factory = File::open(&chain.image).unwrap();
            for part in ["state1", "state2", "slot-b"].map(|name| chain.parts.get(name)) {
                chain.disk.write_all_at(&read(&factory, part.clone()), part.start).unwrap();
            }
            assert!(!chain.slot_b_is(&image), "the factory's slot B is the bundle's image");
            chain.vm.monitor("system_reset");
            if chain.reached(3, &first) {
                chain.stop();
            }
        }
    }
    chain.check(&[&first, &committed, &first], STATE_AND_B);
    chain.assert_state(1, Slot::A, Slot::B, "armed again, from the factory's state");
    assert!(chain.slot_b_is(&image), "slot B is not the bundle's image followed by the factory's zeros");
}

/// The updater's trial of B is reset before it commits: back in A, the updater checks
/// B and arms it again, its second attempt.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn a_trial_cut_short_is_armed_again() {
    let test = "a_trial_cut_short_is_armed_again";
    let (mut chain, (image, tag)) = Chain::boot_with_drive(test, Plugged::Virtio, |d, p| signed(d, p, b"QDTEST02", 2));
    let armed = format!("{tag} on vdb: written to slot B, armed");
    let ignored = format!("{tag} on vdb: ignored, a trial is running");
    let not_committed = format!("{tag}: its trial in slot B did not commit");
    let already = format!("{tag} on vdb: already in slot B");
    let rearmed = [SLOT_A, &[&not_committed, "Slot B armed again (attempt 2 of 3)", &already]].concat();
    chain.run(&[&[SLOT_A, &[&armed]].concat(), &[TRIAL_B, &[&ignored]].concat(), &rearmed], STATE_AND_B);
    chain.assert_state(3, Slot::A, Slot::B, "armed, consumed, armed again");
    assert!(chain.slot_b_is(&image), "slot B is not the bundle's image followed by the factory's zeros");
}

/// A trial of B, armed by hand, finds a valid bundle on a drive: the other slot, A, is
/// the fallback, and nothing is written to it.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn a_trial_writes_no_slot() {
    let (mut chain, (_, tag)) = Chain::boot_with_drive("a_trial_writes_no_slot", Plugged::Virtio, |disk, parts| {
        arm_b(disk, parts);
        signed(disk, parts, b"QDTEST03", 3)
    });
    chain.run(&[&[TRIAL_B, &[ROOT, &format!("{tag} on vdb: ignored, a trial is running")]].concat()], STATE);
    chain.assert_state(2, Slot::A, Slot::A, "armed by hand and consumed, nothing more");
}

/// A card holding a bundle is put into a USB card reader that was there, empty, since
/// the boot: the daemon had the kernel check the reader for media, the card's `change`
/// uevent comes, and the updater writes the bundle to slot B and arms it.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn a_card_put_into_a_reader_is_offered() {
    let test = "a_card_put_into_a_reader_is_offered";
    let (mut chain, (image, tag)) = Chain::boot_with_drive(test, Plugged::Reader, |d, p| signed(d, p, b"QDTEST05", 2));
    let polled = "sda is removable: its media is checked every 2000 ms";
    let armed = format!("{tag} on sda: written to slot B, armed");
    let installed = [SLOT_A, &[polled, &armed]].concat();
    if chain.reached(1, &[SLOT_A, &[polled]].concat()) {
        chain.insert_card();
        if chain.reached(1, &installed) {
            chain.stop();
        }
    }
    chain.check(&[&installed], STATE_AND_B);
    chain.assert_state(1, Slot::A, Slot::B, "armed, nothing more");
    assert!(chain.slot_b_is(&image), "slot B is not the bundle's image followed by the factory's zeros");
}

/// A drive holds a bad copy of a signed bundle, one bit of its image changed: it is
/// refused before anything is written, and not held against the bundle. Mended, the
/// copy installs at the next boot.
#[test]
#[ignore = "boots a VM through U-Boot; run with `just bootchain`"]
fn a_bad_copy_is_refused_and_a_good_one_installs() {
    let test = "a_bad_copy_is_refused_and_a_good_one_installs";
    let (mut chain, (image, tag, at)) = Chain::boot_with_drive(test, Plugged::Virtio, |disk, parts| {
        let (mut bundle, (image, tag)) = signed(disk, parts, b"QDTEST04", 4);
        let at = bundle.len() - image.len() / 2;
        bundle[at] ^= 1;
        (bundle, (image, tag, at))
    });
    let refused = format!("{tag} on vdb: not installed, nothing written: the image does not match the manifest's hash");
    let armed = format!("{tag} on vdb: written to slot B, armed");
    let (refused, installed) = ([SLOT_A, &[&refused]].concat(), [SLOT_A, &[&armed]].concat());
    let mut untouched = None;
    if chain.reached(1, &refused) {
        untouched = Some(chain.written(&[]));
        chain.mend_drive(at);
        chain.vm.monitor("system_reset");
        if chain.reached(2, &installed) {
            chain.stop();
        }
    }
    chain.check(&[&refused, &installed], STATE_AND_B);
    assert_eq!(untouched, Some(None), "the bad copy was not refused, or the boot wrote before the data partition");
    chain.assert_state(1, Slot::A, Slot::B, "armed, nothing more");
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
        let vm = Vm::start(qemu, &work, SLOWDOWN);
        (Chain { vm, work, image, disk, parts, factory }, prepared)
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
        self.vm.end("ctrl-alt-delete");
    }

    /// Resets the VM, as a power cut would, once each run of the script but the last
    /// has printed its markers in `expected`, and stops the system once the last has.
    /// Then checks as [`Chain::check`].
    fn run(&mut self, expected: &[&[&str]], writable: &[&str]) {
        for (run, markers) in (1..).zip(expected) {
            if !self.reached(run, markers) {
                break;
            }
            if run < expected.len() { self.vm.monitor("system_reset") } else { self.stop() }
        }
        self.check(expected, writable);
    }

    /// Requires one run of the script for each item of `expected`, each with its
    /// markers, then the [`ENDING`] of the last; and no write before the data
    /// partition outside the partitions in `writable`.
    fn check(&mut self, expected: &[&[&str]], writable: &[&str]) {
        let log = self.vm.log();
        let seen = runs(&log);
        let missing: Vec<_> = expected
            .iter()
            .zip(&seen)
            .enumerate()
            .flat_map(|(i, (markers, run))| markers.iter().filter(|m| !run.contains(**m)).map(move |m| (i + 1, *m)))
            .collect();
        println!("{} runs of the script, {} expected; missing (run, marker): {missing:?}", seen.len(), expected.len());
        let [first, second] = copies(&self.disk, &self.parts);
        println!("state: {:?}", Copies::read(&first, &second).current());
        let written = self.written(writable);
        self.vm.check(&[], ENDING);
        assert!(
            seen.len() == expected.len() && missing.is_empty(),
            "expected {} runs of the script, saw {}; missing (run, marker): {missing:?}; serial log in {}",
            expected.len(),
            seen.len(),
            self.work.display(),
        );
        assert!(written.is_none(), "the boots wrote outside {writable:?}: {}", written.unwrap());
    }

    /// Requires the state `writes` state writes after the factory's.
    fn assert_state(&self, writes: u32, slot: Slot, next: Slot, why: &str) {
        let expected = State { seq: Seq::new(self.factory.seq.get() + writes).unwrap(), slot, next };
        assert_eq!(current(&copies(&self.disk, &self.parts)), expected, "{why}");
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

    /// Requires, for each `(run, slot, trial)`, that the `run`th run booted `slot`
    /// with `qd.trial` if `trial` is `Some(true)`, without it if `Some(false)`, and
    /// did not boot it if `None`.
    fn assert_trials(&self, expected: &[(usize, &str, Option<bool>)]) {
        for &(run, slot, trial) in expected {
            let seen = self.booting(run, slot).map(|args| args.iter().any(|a| a == "qd.trial"));
            assert_eq!(seen, trial, "run {run} booted slot {slot} with qd.trial (None: did not boot it)");
        }
    }

    /// Whether slot B holds `image` followed by zeros, as the factory's slot does after
    /// its last used block.
    fn slot_b_is(&self, image: &[u8]) -> bool {
        let slot = read(&self.disk, self.parts.get("slot-b"));
        slot[..image.len()] == *image && slot[image.len()..].iter().all(|&x| x == 0)
    }

    /// Where the copy first differs from the image before the `data` partition, by
    /// partition, outside the partitions in `writable`; `None` if it does not.
    fn written(&self, writable: &[&str]) -> Option<String> {
        let image = File::open(&self.image).unwrap();
        let end = self.parts.get("data").start;
        for at in (0..end).step_by(1 << 20) {
            let range = at..end.min(at + (1 << 20));
            let (a, b) = (read(&image, range.clone()), read(&self.disk, range));
            let mut differs = (0..a.len()).filter(|&i| a[i] != b[i]).map(|i| at + i as u64);
            if a != b
                && let Some(byte) = differs.find(|&byte| !writable.contains(&self.parts.of(byte)))
            {
                return Some(format!("byte {byte} differs first, in {}", self.parts.of(byte)));
            }
        }
        None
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

/// A bundle at `version`, signed with the development key the image takes, of slot
/// A's image with `oem` as its filesystem's OEM name (bytes 3 to 11 of the boot
/// sector), which nothing reads: a bootable image whose bytes differ from both
/// slots'. Returns the bundle, the image, and how the daemon names the bundle.
fn signed(disk: &File, parts: &Partitions, oem: &[u8; 8], version: u64) -> (Vec<u8>, (Vec<u8>, String)) {
    // Slot A up to its last block that is not all zeros, as an update would carry it.
    // qdboot cuts at its last used block, which is later if a file ends in a block of
    // zeros; here that makes no difference, since what follows the cut in slot B is
    // zeros too: zeroed by the test, or the factory's bytes, which are slot A's.
    let mut image = read(disk, parts.get("slot-a"));
    let block = bundle::BLOCK as usize;
    let used = image.chunks(block).rposition(|b| b.iter().any(|&x| x != 0)).expect("slot A is empty");
    image.truncate((used + 1) * block);
    image[3..11].copy_from_slice(oem);
    let mut bundle = vec![];
    bundle::write(&mut bundle, BOARD, version, &image, &dev_key()).unwrap();
    // Checked with the key the image carries.
    let public = fs::read(common::root().join("keys/dev.pub")).unwrap();
    let public = VerifyingKey::try_from(&public[..]).expect("keys/dev.pub is a key");
    let accept = Accept { key: &public, board: BOARD };
    let id = bundle::read_header(&mut &bundle[..], &accept).expect("keys/dev.key is the private half of keys/dev.pub").id;
    let tag = format!("Bundle {:02x}{:02x}{:02x}{:02x} version {version}", id[0], id[1], id[2], id[3]);
    (bundle, (image, tag))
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

/// Applies `bundle`, signed with the development key, to the slot at `range` of
/// `disk`, as the updater does after its check of the image.
fn apply_bundle(disk: &File, range: Range<u64>, mut bundle: &[u8]) -> Result<(), bundle::Error> {
    let key = dev_key().verifying_key();
    let accept = Accept { key: &key, board: BOARD };
    let verified = bundle::read_header(&mut bundle, &accept)?;
    bundle::write_image(&mut bundle, &verified.manifest, &mut FileSlot::new(disk, range))
}

/// The bytes of `disk` in `range`.
fn read(disk: &File, range: Range<u64>) -> Vec<u8> {
    let mut bytes = vec![0; (range.end - range.start) as usize];
    disk.read_exact_at(&mut bytes, range.start).unwrap();
    bytes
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

/// The offsets of the sectors of slot B of which `holds` holds: a file's data starts
/// on a sector.
fn sectors_of_b(disk: &File, parts: &Partitions, holds: impl Fn(&[u8]) -> bool) -> Vec<u64> {
    let b = parts.get("slot-b");
    let slot = read(disk, b.clone());
    (b.start..).step_by(512).zip(slot.chunks(512)).filter(|(_, sector)| holds(sector)).map(|(at, _)| at).collect()
}

/// Overwrites the magic of slot B's one arm64 `Image`, `ARMd` at 56 in its header,
/// so `booti` refuses it.
fn break_kernel_b(disk: &File, parts: &Partitions) {
    let found = sectors_of_b(disk, parts, |sector| &sector[56..60] == b"ARMd");
    assert_eq!(found.len(), 1, "one arm64 Image header in slot B, found {found:?}");
    disk.write_all_at(b"QDOS", found[0] + 56).unwrap();
}

/// Has `change` rewrite the script in the partition `boot`, whose two checksums are then made anew.
fn change_script(disk: &File, parts: &Partitions, change: impl FnOnce(&mut [u8])) {
    let boot = parts.get("boot");
    let mut bytes = read(disk, boot.clone());
    let scr = bytes.chunks(512).position(|sector| sector.starts_with(&[0x27, 0x05, 0x19, 0x56]));
    let scr = &mut bytes[scr.expect("no boot.scr") * 512..];
    let size = |scr: &[u8], at: usize| u32::from_be_bytes(scr[at..at + 4].try_into().unwrap()) as usize;
    // After the header come the script's length and a zero.
    let (end, script) = (64 + size(scr, 12), 72 + size(scr, 64));
    change(&mut scr[72..script]);
    let data = crc32fast::hash(&scr[64..end]);
    scr[24..28].copy_from_slice(&data.to_be_bytes());
    scr[4..8].fill(0);
    let header = crc32fast::hash(&scr[..64]);
    scr[4..8].copy_from_slice(&header.to_be_bytes());
    disk.write_all_at(&bytes, boot.start).unwrap();
}

/// Makes `command` the script's command `name`, which this board has none of. A `qd_before_booti`
/// needs the slot's own device tree, which this board has none of either, so U-Boot's own passes
/// for it. The script's comments go, to make room.
fn set_board_command(disk: &File, parts: &Partitions, name: &str, command: &str) {
    change_script(disk, parts, |script| {
        let old = std::str::from_utf8(script).unwrap();
        let code: String = old.split_inclusive('\n').filter(|line| !line.trim_start().starts_with('#')).collect();
        let (unset, set) = (format!("setenv {name}\n"), format!("setenv {name} \"{command}\"\nsetenv fdt_addr_r ${{fdtcontroladdr}}\n"));
        assert!(code.contains(&unset), "the script has changed");
        let new = format!("{:1$}", code.replacen(&unset, &set, 1), script.len());
        script.copy_from_slice(new.as_bytes());
    });
}

/// Puts `word` into slot B's command line, over a word at least as long, padded with
/// spaces: B boots with it, and A without.
fn in_b_cmdline(disk: &File, parts: &Partitions, word: &str) {
    const OVER: &[u8] = b"vt.global_cursor_default=0";
    assert!(word.len() <= OVER.len(), "{word} is too long");
    let lines = sectors_of_b(disk, parts, |sector| sector.starts_with(b"bootargs="));
    assert_eq!(lines.len(), 1, "one command line in slot B, found {lines:?}");
    let sector = read(disk, lines[0]..lines[0] + 512);
    let at = sector.windows(OVER.len()).position(|w| w == OVER).expect("the board's command line has changed");
    disk.write_all_at(format!("{word:0$}", OVER.len()).as_bytes(), lines[0] + at as u64).unwrap();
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
