//! Boot smoke tests: each boots a board's image in `out/` under QEMU, with the
//! kernel loaded by QEMU itself, ends the system in its own way and judges the
//! serial log. Their files are in `target/smoke/<test>/`.
//!
//! Needs a packed image, and `/dev/kvm` for x86; run them with
//! `just smoke [profile] [board]`, which names the board, its image and its
//! kernel in `QDOS_BOARD`, `QDOS_IMAGE` and `QDOS_KERNEL`, and puts the arguments
//! the boot script would add (`out/direct.cmdline`) in `QDOS_CMDLINE`.

mod common;
#[path = "common/mcu.rs"]
mod mcu;
/// MCU firmware images, with their identities.
#[path = "../../support/esprom/tests/common/image.rs"]
mod esp_image;

use common::Vm;
use mcu::Mcu;
use std::{
    env, fs,
    io::{self, Write},
    path::PathBuf,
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
/// The daemon's line for the hot-plugged copy of the image, a removable disk: with a
/// root mounted, it reads no partition's GPT.
const HOTPLUG_MARKER: &str = "sda is removable: its media is checked every 2000 ms";
/// The daemon's line on a board without a watchdog.
const NO_WATCHDOG: &str = "No watchdog: a hang will not reset the machine";
/// Kernel: the holder of the watchdog closed it without stopping it, so it runs on.
const WATCHDOG_RUNS_ON: &str = "watchdog did not stop";
/// The daemon's report, in the boot after the watchdog reset the machine.
const WATCHDOG_RESET: &str = "The last boot ended in a watchdog reset";
/// The kernel's line for the emergency restart, sysrq-b.
const EMERGENCY_RESTART: &str = "sysrq: Resetting";
/// The kernel's line for a restart through `reboot(2)`.
const KERNEL_RESTART: &str = "reboot: Restarting system";
/// The kernel's line when sysrq-c crashes it.
const KERNEL_PANIC: &str = "Kernel panic - not syncing: sysrq triggered crash";
/// The supervisor's unmount of the root, before it ends the machine.
const UNMOUNT_MARKER: &str = "Unmounted /qdos";
/// The stand-in user process's last line: its working directory holds /qdos.
const USER_READY: &str = " INFO user: inside /qdos";
/// What the stand-in reports, in its order: `{pid}` is its own pid and `#` any
/// number. It runs as uid and gid 1000 with nothing more, can reach none of the
/// daemon's files, finds no socket to connect to, cannot make a user namespace nor
/// load a module, and cannot leave its cgroup.
const USER_REPORT: &[&str] = &[
    "Uid: 1000 1000 1000 1000",
    "Gid: 1000 1000 1000 1000",
    "Groups:",
    "CapInh: 0000000000000000",
    "CapPrm: 0000000000000000",
    "CapEff: 0000000000000000",
    "CapBnd: 0000000000000000",
    "CapAmb: 0000000000000000",
    "NoNewPrivs: 1",
    "env:",
    "cwd: /",
    "pid: {pid}",
    "fd 0: /dev/null",
    "fd 1: /dev/null",
    "fd 2: pipe:[#]",
    "fd 3: socket:[#]",
    // The listing's own.
    "fd 4: /proc/{pid}/fd",
    // /proc is mounted with hidepid=2.
    "pids: {pid}",
    // The daemon forbids loading modules once it has loaded the board's.
    "modules_disabled: 1",
    // Its cgroup, which the daemon kills whole, with a limit on its processes and
    // one on its memory, which an OOM kill takes whole, and which it cannot leave.
    "cgroup: 0::/user",
    "pids.max: 1024",
    "memory.max: #",
    "memory.oom.group: 1",
    "move to the root cgroup: Permission denied (os error 13)",
    // It can read the cgroup tree, which lists the processes `/proc` hides.
    "pids in the root cgroup: #",
    "create /run/user-test: Permission denied (os error 13)",
    "create /user-test: Read-only file system (os error 30)",
    "create /qdos/user-test: Permission denied (os error 13)",
    "connect /run/qdos/system.sock: No such file or directory (os error 2)",
    // Devices come to it only as descriptors.
    "open /dev/input/event#: Permission denied (os error 13)",
    "open /dev/dri/card#: Permission denied (os error 13)",
    // The daemon sets max_user_namespaces to 0.
    "unshare user namespace: No space left on device (os error 28)",
    "inside /qdos",
];
/// The stand-in's prefix for each message it receives, after its report.
const GOT: &str = " INFO user: got: ";
/// Its prefix for what it reads from a device it was given.
const READ: &str = " INFO user: read: ";
/// Its line for the card's lease, tried once more after its connection ended:
/// the daemon closed the card, its master, before it closed the connection. A new
/// buffer can still be made, but the mode is refused and the lease holds nothing.
const LEASE_ENDED: &str = " INFO user: read: display card0: mode 1280x800: CRTC: Permission denied (os error 13); \
                           lease: 0 CRTC(s), no connector";
// Under KVM; an emulated board gets `slowdown` times as long.
const BOOT_TIMEOUT: Duration = Duration::from_secs(30);
const HOTPLUG_TIMEOUT: Duration = Duration::from_secs(5);
/// For the stand-in to report, once the boot markers are in.
const USER_TIMEOUT: Duration = Duration::from_secs(5);
/// Long enough for a sysrq kill to end the machine.
const SYSRQ_GRACE: Duration = Duration::from_millis(300);

/// Boots, checks the keyboard's sysrq cannot kill the system, plugs in a USB
/// stick holding the same image, whose partitions have the same UUIDs, and checks
/// the daemon saw it and mounted nothing from it, then shuts the machine down with
/// ctrl-alt-del.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn boots_and_stops_on_ctrl_alt_del() {
    let mut vm = Vm::boot("boots_and_stops_on_ctrl_alt_del", &var("QDOS_CMDLINE"));
    if vm.booted() {
        vm.monitor("sendkey alt-sysrq-i");
        vm.wait_until(SYSRQ_GRACE, |_| false);
        // If the system was killed, the check shows how it ended.
        if !vm.exited() {
            vm.monitor("device_add usb-storage,drive=spare,bus=xhci.0,removable=on");
            let plugged = Instant::now();
            vm.wait_until(HOTPLUG_TIMEOUT, |log| log.contains(HOTPLUG_MARKER));
            println!("waited {:?} for the hot-plugged disk to be seen", plugged.elapsed());
            vm.wait_until(USER_TIMEOUT, |log| log.contains(USER_READY) && missing_received(log).is_empty());
            // Read through the keyboard's descriptor; ctrl-alt-del's own keys race the stop.
            vm.monitor("sendkey a");
            vm.wait_until(USER_TIMEOUT, |log| log.contains(&key_a(log)));
            vm.monitor("sendkey ctrl-alt-delete");
            vm.wait_for_exit();
        }
    }
    let log = vm.log();
    check_user_report(&log);
    let missing = missing_received(&log);
    assert!(missing.is_empty(), "the user process did not receive {missing:?}");
    let markers = [BOOT_MARKERS, &[HOTPLUG_MARKER]].concat();
    let (key, stopping, revoked) = (key_a(&log), format!("{GOT}system stopping"), revoked(&log));
    let stopped = ["user_process: User process stopped", UNMOUNT_MARKER, "supervisor: powering off (code=0)"];
    let ending = [&[key.as_str(), &stopping, &revoked, LEASE_ENDED], &stopped[..]].concat();
    vm.check_board(&markers, &ending);
    // The system process stopped its watchdog: the ending ran unguarded.
    assert!(!log.contains(WATCHDOG_RUNS_ON), "the watchdog was left running");
    assert_eq!(log.matches("Mounted root").count(), 1, "a root was mounted from the hot-plugged copy");
}

/// Booted without `qd.root`: the image's label alone mounts nothing, and a
/// failure has nowhere to keep its log.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_failure_without_a_root_keeps_no_log() {
    let mut vm = Vm::boot("a_failure_without_a_root_keeps_no_log", "sysrq_always_enabled");
    vm.wait_until(BOOT_TIMEOUT, |log| ["System ready", "ready: keyboard"].iter().all(|m| log.contains(m)));
    vm.monitor("sendkey alt-sysrq-i");
    vm.wait_for_exit();
    vm.check_board(&["No qd.root on the kernel command line: no root is mounted"], &[
        "supervisor: system stopped by signal 9",
        "supervisor: failure log: no root to keep it",
        "supervisor: powering off (code=137)",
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
    vm.check_board(BOOT_MARKERS, &ending);
}

/// As above in a trial the boot script consumed (`qd.trial`): the supervisor
/// restarts at once, through the kernel's emergency restart with the watchdog armed
/// at its shortest timeout. QEMU runs without `-no-reboot`, so the machine boots
/// again; that boot does not report a watchdog reset, and is stopped with
/// ctrl-alt-del.
#[test]
#[ignore = "boots a VM twice; run with `just smoke`"]
fn a_failed_trial_restarts_with_the_watchdog_armed() {
    const RESTART: &str = "supervisor: rebooting after a failure (code=137)";
    let cmdline = format!("panic=-1 {} qd.trial sysrq_always_enabled", var("QDOS_CMDLINE"));
    let mut vm = Vm::boot_with("a_failed_trial_restarts_with_the_watchdog_armed", &cmdline, &[]);
    let second_boot_ready = |log: &str| {
        log.split_once(RESTART).is_some_and(|(_, second)| BOOT_MARKERS.iter().all(|m| second.contains(m)))
    };
    if vm.booted() {
        vm.monitor("sendkey alt-sysrq-i");
        vm.wait_until(BOOT_TIMEOUT, second_boot_ready);
        if second_boot_ready(&vm.log()) {
            vm.monitor("sendkey ctrl-alt-delete");
            vm.wait_for_exit();
        }
    }
    let armed = board(&var("QDOS_BOARD")).watchdog.map(|_| "supervisor: watchdog armed for the restart: 1 s");
    let first = ["supervisor: system stopped by signal 9", UNMOUNT_MARKER, RESTART];
    let ending = [&first[..], armed.as_slice(), &[EMERGENCY_RESTART, "System ready", "supervisor: powering off (code=0)"]];
    vm.check_board(BOOT_MARKERS, &ending.concat());
    let log = vm.log();
    assert!(second_boot_ready(&log), "the second boot lacks a boot marker");
    assert!(!log.contains(WATCHDOG_RESET), "a restart was reported as a watchdog reset");
    assert!(!log.contains(KERNEL_RESTART), "the restart went through reboot(2)");
}

/// The OOM killer kills one process, the largest: the system process, as PID 1 is
/// exempt. The user process is left, its working directory in /qdos, and would
/// keep the root busy: the supervisor kills it before it unmounts.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn what_the_system_leaves_is_killed() {
    let cmdline = format!("{} sysrq_always_enabled", var("QDOS_CMDLINE"));
    let mut vm = Vm::boot("what_the_system_leaves_is_killed", &cmdline);
    if vm.booted() {
        vm.wait_until(USER_TIMEOUT, |log| log.contains(USER_READY));
        vm.monitor("sendkey alt-sysrq-f");
        vm.wait_for_exit();
    }
    let ending = [
        "supervisor: system stopped by signal 9",
        "supervisor: reaped what was left: 1 process(es)",
        UNMOUNT_MARKER,
        "supervisor: powering off (code=137)",
    ];
    vm.check_board(&[BOOT_MARKERS, &[USER_READY]].concat(), &ending);
}

/// The stand-in forks a child, then sends a second Hello: the daemon kills both,
/// and the system runs on and stops cleanly.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_user_process_that_breaks_the_protocol_is_killed() {
    let ended = ["user_process: User process sent a second Hello: killing it", "User process ended: signal 9"];
    user_process_ends("a_user_process_that_breaks_the_protocol_is_killed", "second-hello", &ended);
}

/// The stand-in forks a child, then exits: the daemon kills the child, and the
/// system runs on and stops cleanly.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_user_process_that_exits_leaves_the_system_running() {
    let ended = ["user_process: User process ended: exit code 0"];
    user_process_ends("a_user_process_that_exits_leaves_the_system_running", "exit", &ended);
}

/// The stand-in forks a child, then fills memory: past its cgroup's limit the
/// kernel kills it, the daemon says why, and the system runs on and stops cleanly.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_user_process_that_runs_out_of_memory_is_killed() {
    let ended = ["User process ended: signal 9", "User process was killed for want of memory: it reached its memory limit"];
    user_process_ends("a_user_process_that_runs_out_of_memory_is_killed", "oom", &ended);
}

/// The stand-in ignores SIGTERM: the stop kills it, and ends cleanly. Booted
/// without the kernel's process and memory controllers: its cgroup then has no
/// limits, which the daemon warns of, and serves all the same.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_user_process_that_ignores_the_stop_is_killed() {
    let test = "a_user_process_that_ignores_the_stop_is_killed";
    let words = "cgroup_disable=pids,memory qd.user-test=ignore-term";
    let mut vm = Vm::boot(test, &format!("{} {words}", var("QDOS_CMDLINE")));
    if vm.booted() {
        // It ignores the signal before it reads the daemon's Hello.
        vm.wait_until(USER_TIMEOUT, |log| log.contains(&format!("{GOT}hello")));
        vm.monitor("sendkey ctrl-alt-delete");
        vm.wait_for_exit();
    }
    let stopped = "user_process: User process stopped: signal 9";
    let ending = ["System shutting down", stopped, UNMOUNT_MARKER, "supervisor: powering off (code=0)"];
    let unlimited = [
        " WARN hw: No limit on the user process's processes",
        " WARN hw: No limit on the user process's memory",
        " INFO user: cgroup: 0::/user",
    ];
    vm.check_board(&[BOOT_MARKERS, &unlimited].concat(), &ending);
}

/// The stand-in writes to its stderr without pause and ignores SIGTERM: the stop
/// still kills it and ends cleanly. Without the daemon's limit on its log the x86
/// VM stops hearing its keyboard, ctrl-alt-del included.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_user_process_that_floods_the_log_is_stopped() {
    let test = "a_user_process_that_floods_the_log_is_stopped";
    let mut vm = Vm::boot(test, &format!("{} qd.user-test=flood", var("QDOS_CMDLINE")));
    if vm.booted() {
        vm.wait_until(USER_TIMEOUT, |log| log.contains(" INFO user: xxxxxxxx"));
        vm.wait_until(Duration::from_secs(1), |_| false);
        vm.monitor("sendkey ctrl-alt-delete");
        vm.wait_for_exit();
    }
    let stopped = "user_process: User process stopped: signal 9";
    let ending = ["System shutting down", stopped, UNMOUNT_MARKER, "supervisor: powering off (code=0)"];
    vm.check_board(BOOT_MARKERS, &ending);
}

/// Boots with `qd.user-test={word}` and requires the daemon's lines `ended`, in
/// order, and the supervisor's reap of the stand-in's child before the system
/// stops on ctrl-alt-del, and nothing left at the stop. The reap is not ordered
/// against the daemon's lines: an OOM kill takes the child with the stand-in. Of
/// the stand-in only the child's pid, printed before its end: what it prints
/// after races its kill.
fn user_process_ends(test: &str, word: &str, ended: &[&str]) {
    let mut vm = Vm::boot(test, &format!("{} qd.user-test={word}", var("QDOS_CMDLINE")));
    let last = ended[ended.len() - 1];
    // Reaped by the supervisor, its parent once the stand-in is gone.
    let reaped = |log: &str| child_reaped(log).is_some_and(|line| log.contains(&line));
    let mut before_stop = String::new();
    if vm.booted() {
        vm.wait_until(USER_TIMEOUT, |log| log.contains(last) && reaped(log));
        before_stop = vm.log();
        vm.monitor("sendkey ctrl-alt-delete");
        vm.wait_for_exit();
    }
    let ending = [ended, &["System shutting down", UNMOUNT_MARKER, "supervisor: powering off (code=0)"]].concat();
    vm.check_board(BOOT_MARKERS, &ending);
    let child = child_reaped(&vm.log());
    assert!(reaped(&before_stop), "the stand-in's child ({child:?}) was not killed before the stop");
    // The child died seconds before the stop, so it cannot be counted here.
    assert!(!vm.log().contains("reaped what was left"), "a process was left at the stop");
}

/// The supervisor's line for the stand-in's child, from the pid it printed.
fn child_reaped(log: &str) -> Option<String> {
    let pid: u32 = log.lines().find_map(|line| line.split_once(" INFO user: child: ")?.1.parse().ok())?;
    Some(format!("supervisor: reaped child {pid} ("))
}

/// As above, once the system process has run past the supervisor's 30 s: the
/// failure reboots, which ends QEMU since it runs with `-no-reboot`. The only test
/// that outlives the watchdog's timeout, so the only guard on its feeding.
#[test]
#[ignore = "boots a VM for over 30 s; run with `just smoke_slow`"]
fn a_late_failure_reboots() {
    let cmdline = format!("{} sysrq_always_enabled", var("QDOS_CMDLINE"));
    let mut vm = Vm::boot("a_late_failure_reboots", &cmdline);
    if vm.booted() {
        // The system process started before the boot markers appeared.
        sleep(Duration::from_secs(31));
        // A watchdog left unfed has reset the machine: the check shows where.
        if !vm.exited() {
            vm.monitor("sendkey alt-sysrq-i");
            vm.wait_for_exit();
        }
    }
    let ending = [
        "supervisor: system stopped by signal 9",
        "supervisor: failure log: kept (",
        UNMOUNT_MARKER,
        "supervisor: rebooting after a failure (code=137)",
    ];
    vm.check_board(BOOT_MARKERS, &ending);
}

/// The kernel panics and hangs (`panic=0`), the watchdog resets the machine, and
/// the next boot reports why. QEMU runs without `-no-reboot`; the second boot is
/// stopped with ctrl-alt-del.
#[test]
#[ignore = "boots a VM twice, the second time after its watchdog; run with `just smoke_slow`"]
fn a_dead_kernel_is_reset() {
    let Some(marker) = board(&var("QDOS_BOARD")).watchdog else {
        // Past libtest's capture, which keeps a passing test's prints.
        let why = "a_dead_kernel_is_reset skipped: no watchdog on this board (Alpine's aarch64 linux-virt has no driver)";
        return writeln!(io::stderr(), "{why}").unwrap();
    };
    // A panic hangs, rather than rebooting at once.
    let cmdline = format!("{} panic=0 sysrq_always_enabled", var("QDOS_CMDLINE"));
    let mut vm = Vm::boot_with("a_dead_kernel_is_reset", &cmdline, &[]);
    vm.wait_until(BOOT_TIMEOUT, |log| log.contains(marker) && log.contains("System ready"));
    // Even with no marker, so that a missing watchdog shows as a hang.
    vm.monitor("sendkey alt-sysrq-c");
    let second_boot_ready = |log: &str| {
        log.split_once(KERNEL_PANIC).is_some_and(|(_, second)| BOOT_MARKERS.iter().all(|m| second.contains(m)))
    };
    // The timeout, the reset and a whole boot.
    vm.wait_until(BOOT_TIMEOUT, second_boot_ready);
    if second_boot_ready(&vm.log()) {
        vm.monitor("sendkey ctrl-alt-delete");
        vm.wait_for_exit();
    }
    // The panic ends the first boot.
    let log = vm.log();
    let (first, second) = log.split_once(KERNEL_PANIC).unwrap_or((&log, ""));
    let reported = (first.contains(marker), second.contains(marker), second.matches(WATCHDOG_RESET).count());
    vm.check(&[], &[KERNEL_PANIC, "supervisor: powering off (code=0)"]);
    assert!(
        reported == (true, true, 1) && !first.contains(WATCHDOG_RESET),
        "each boot logs the watchdog, and only the second its reset, once: (first, second, resets) = {reported:?}",
    );
}

/// For the companion to say what it heard, once the boot markers are in.
const COMPANION_TIMEOUT: Duration = Duration::from_secs(5);
const COMPANION_UP: &str = " INFO companion: Companion up";
const COMPANION_SILENT: &str = " WARN companion: Companion silent";
/// The MCU's hello as the daemon logs it: the first four bytes of its identity.
const COMPANION_HELLO: &str = " INFO companion: Companion: hello version 1, identity 5a5a5a5a";
const COMPANION_ENDED: &str = "Companion ended";
/// How the stop ends it.
const COMPANION_STOPPED: &str = " INFO companion: Companion stopped: signal 9";

/// The MCU says hello, the companion answers, and the daemon logs the hello and
/// the link up. Boot text and bytes at random on the line change nothing: the
/// companion still hears the MCU, and the MCU it. At no time does the MCU read
/// its own frames back, or anything but whole frames.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn the_companion_holds_the_link() {
    let (mut vm, mcu, _socket) = boot_with_mcu("the_companion_holds_the_link", "", true);
    let (mut after_noise, mut heard, mut through) = (String::new(), false, false);
    if vm.booted() {
        vm.wait_until(COMPANION_TIMEOUT, |log| log.contains(COMPANION_UP));
        let mark = vm.log().len();
        let hellos = mcu.hellos().len();
        let boot = b"ESP-ROM:esp32s3-20210327\r\nBuild:Mar 27 2021\r\nrst:0x1 (POWERON),boot:0x8 (SPI_FAST_FLASH_BOOT)\r\n";
        let mut seed = 0x9e37_79b9_u32;
        for _ in 0..30 {
            let random: Vec<u8> = (0..200)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    seed as u8
                })
                .collect();
            mcu.inject(&[&boot[..], &random, &[0, 7, 1, b'Q', b'D']].concat());
            sleep(Duration::from_millis(100));
        }
        // The SBC's hellos through the noise, three seconds of it, and two after.
        let deadline = Instant::now() + COMPANION_TIMEOUT;
        while mcu.hellos().len() < hellos + 5 && Instant::now() < deadline {
            sleep(Duration::from_millis(100));
        }
        (through, heard) = (mcu.hellos().len() >= hellos + 5, mcu.heard());
        after_noise = vm.log()[mark..].to_string();
        vm.monitor("sendkey ctrl-alt-delete");
        vm.wait_for_exit();
    }
    // First: with an echo nothing else holds.
    mcu.check_clean();
    assert!(through, "the SBC's hellos stopped with the noise");
    assert!(heard, "the SBC's last hello did not hear the MCU");
    for line in [COMPANION_ENDED, COMPANION_SILENT, "Companion down", "Companion: hello"] {
        assert!(!after_noise.contains(line), "after the noise: {line}");
    }
    vm.check_board(BOOT_MARKERS, &[COMPANION_HELLO, COMPANION_UP, "System shutting down", COMPANION_STOPPED]);
}

/// The MCU stops: the daemon logs it silent. It starts again under a new session
/// id: its hello is logged again, and the link is up again.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_silent_mcu_is_noticed_and_its_return_too() {
    let (mut vm, mcu, _socket) = boot_with_mcu("a_silent_mcu_is_noticed_and_its_return_too", "", true);
    if vm.booted() {
        vm.wait_until(COMPANION_TIMEOUT, |log| log.contains(COMPANION_UP));
        mcu.speak(false);
        vm.wait_until(COMPANION_TIMEOUT, |log| log.contains(COMPANION_SILENT));
        mcu.restart();
        mcu.speak(true);
        vm.wait_until(COMPANION_TIMEOUT, |log| log.split_once(COMPANION_SILENT).is_some_and(|(_, after)| after.contains(COMPANION_UP)));
        vm.monitor("sendkey ctrl-alt-delete");
        vm.wait_for_exit();
    }
    let ending = [COMPANION_HELLO, COMPANION_UP, COMPANION_SILENT, COMPANION_HELLO, COMPANION_UP, COMPANION_STOPPED];
    vm.check_board(BOOT_MARKERS, &ending);
    assert!(!vm.log().contains(COMPANION_ENDED), "the companion ended");
    mcu.check_clean();
}

/// The companion runs as a user of its own, with no capabilities, as the kernel
/// says: not root, and not the user process, which can see its pid in its cgroup
/// but cannot kill it.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn the_companion_runs_as_its_own_user() {
    let (mut vm, mcu, _socket) = boot_with_mcu("the_companion_runs_as_its_own_user", "qd.user-test=companion", true);
    let tried = " INFO user: kill companion ";
    if vm.booted() {
        vm.wait_until(COMPANION_TIMEOUT, |log| log.contains(COMPANION_UP) && log.contains(tried));
        // Long enough for its end to be logged, had it been killed.
        sleep(Duration::from_millis(500));
        vm.monitor("sendkey ctrl-alt-delete");
        vm.wait_for_exit();
    }
    let log = vm.log();
    let started = " INFO companion: Started the companion on hvc0 (pid ";
    let pid = log.split_once(started).and_then(|(_, rest)| rest.split_once(", ")).map_or("none", |(pid, _)| pid);
    let started = format!("{started}{pid}, uid 1001 1001 1001 1001, capabilities 0000000000000000)");
    let denied = format!("{tried}{pid}: Operation not permitted (os error 1)");
    // The stand-in tries as soon as the companion is there, which can be before the link is up.
    vm.check_board(&[BOOT_MARKERS, &[&denied]].concat(), &[&started, COMPANION_UP, "System shutting down", COMPANION_STOPPED]);
    assert!(!log.contains(COMPANION_ENDED), "the companion ended");
    mcu.check_clean();
}

/// The MCU's console leaves, which hangs up the companion's tty: it ends, and the
/// daemon logs it and runs on. While the console is gone the companion's start
/// fails, and once it is back the companion is started again and the link is up.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_companion_that_ends_is_started_again() {
    let (mut vm, mcu, _socket) = boot_with_mcu("a_companion_that_ends_is_started_again", "", true);
    let ended = " WARN companion: Companion ended: exit code 1";
    let failed = " WARN companion: Starting the companion on hvc0 failed";
    if vm.booted() {
        vm.wait_until(COMPANION_TIMEOUT, |log| log.contains(COMPANION_UP));
        vm.monitor("device_del mcu");
        vm.wait_until(COMPANION_TIMEOUT, |log| log.contains(failed));
        vm.monitor("device_add virtconsole,chardev=mcu,id=mcu");
        let up_again = |log: &str| log.split_once(failed).is_some_and(|(_, after)| after.contains(COMPANION_UP));
        // The backoff, at most 4 s by then, and the link.
        vm.wait_until(COMPANION_TIMEOUT * 2, up_again);
        vm.monitor("sendkey ctrl-alt-delete");
        vm.wait_for_exit();
    }
    let again = " INFO companion: Companion: starting again in ";
    let ending = [COMPANION_UP, ended, again, failed, again, "Started the companion on hvc0", COMPANION_HELLO, COMPANION_UP];
    vm.check_board(BOOT_MARKERS, &[&ending[..], &["System shutting down", COMPANION_STOPPED]].concat());
    mcu.check_clean();
}

/// The MCU's console is plugged in once the system is up: the daemon learns of its
/// tty from the kernel then, and starts the companion on it.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_console_plugged_in_later_gets_the_companion() {
    let (mut vm, mcu, _socket) = boot_with_mcu("a_console_plugged_in_later_gets_the_companion", "", false);
    let mut before = String::new();
    if vm.booted() {
        before = vm.log();
        vm.monitor("device_add virtconsole,chardev=mcu,id=mcu");
        vm.wait_until(COMPANION_TIMEOUT, |log| log.contains(COMPANION_UP));
        vm.monitor("sendkey ctrl-alt-delete");
        vm.wait_for_exit();
    }
    assert!(!before.contains("companion:"), "the companion before its console");
    let started = " INFO companion: Started the companion on hvc0 (pid ";
    // On aarch64 the tty's uevent can come before its port opens: a first start
    // then fails with ENODEV, and the next, a second later, holds.
    vm.check_board(BOOT_MARKERS, &[started, COMPANION_HELLO, COMPANION_UP, "System shutting down", COMPANION_STOPPED]);
    mcu.check_clean();
}

/// The image carries an MCU firmware other than the one the MCU runs, and the MCU's
/// console has no reset lines to set, so each flash fails at once. The firmware is
/// tried twice, each try counted on /qdos as it begins, and then left alone: the
/// system runs on with the link up. The next boot, from the same disk, tries none.
#[test]
#[ignore = "boots a VM twice; run with `just smoke`"]
fn a_firmware_that_cannot_be_flashed_uses_its_tries_once() {
    let test = "a_firmware_that_cannot_be_flashed_uses_its_tries_once";
    let (media, identity) = carrying_firmware(test);
    let short: String = identity[..4].iter().map(|b| format!("{b:02x}")).collect();
    let carried = format!(" INFO firmware: Companion firmware {short} carried (");
    let tried = |n| format!(" INFO firmware: Flashing the carried firmware {short}, try {n} of 2");
    let used = format!(
        " WARN firmware: The MCU runs firmware 5a5a5a5a: the carried firmware {short} used its 2 flashes \
         without coming up, and nothing else is flashed"
    );
    let ends = ["System shutting down", COMPANION_STOPPED];
    for boot in 1..=2 {
        let (mut vm, mcu, _socket) = boot_with_mcu_from(&format!("{test}/{boot}"), "", true, &media);
        if vm.booted() {
            let up_after = |log: &str| log.split_once(used.as_str()).is_some_and(|(_, after)| after.contains(COMPANION_UP));
            vm.wait_until(COMPANION_TIMEOUT * 2, up_after);
            // Past the daemon's bound on the MCU's hello after a flash failed, 10 s:
            // nothing more is tried.
            sleep(Duration::from_secs(11));
            vm.monitor("sendkey ctrl-alt-delete");
            vm.wait_for_exit();
        }
        let log = vm.log();
        let counts = (log.matches(FLASHING).count(), log.matches(FLASH_FAILED).count(), log.matches(&used).count());
        let (tried_1, tried_2) = (tried(1), tried(2));
        let (ending, expected) = match boot {
            1 => (vec![&*carried, &tried_1, FLASH_FAILED, &tried_2, FLASH_FAILED, &used, COMPANION_UP], (2, 2, 1)),
            _ => (vec![&*carried, &used, COMPANION_UP], (0, 0, 1)),
        };
        vm.check_board(BOOT_MARKERS, &[&ending[..], &ends].concat());
        assert_eq!(counts, expected, "boot {boot}: flashes begun, failed, and the end of the tries");
        assert!(!log.contains(COMPANION_ENDED), "boot {boot}: the companion ended");
        mcu.check_clean();
    }
}

/// The companion's report as it begins a flash, and as the flash fails at once.
const FLASHING: &str = " INFO companion: Companion: flashing";
const FLASH_FAILED: &str = " WARN companion: Companion: the flash failed: the reset lines cannot be set";

/// The packed initrd with an archive appended that carries an MCU firmware for a
/// 16 MiB flash, as qdboot packs one, and a copy of the image that keeps what the
/// boots write, both in the test's directory; and the firmware's identity.
fn carrying_firmware(test: &str) -> (Media, [u8; 32]) {
    use cpio::{
        NewcBuilder,
        newc::{ModeFileType, trailer},
    };
    let work = common::work_dir("smoke", test);
    let packed = Media::packed();
    let (image, identity) = esp_image::image(7, 4096);
    let mut initrd = fs::read(&packed.initrd).unwrap();
    // The kernel takes archives one after another, each at a multiple of 4 bytes.
    initrd.resize(initrd.len().next_multiple_of(4), 0);
    for (ino, dir) in (1 << 30..).zip(["lib", "lib/firmware", "lib/firmware/qdos", "etc", "etc/qdos"]) {
        let entry = NewcBuilder::new(dir).ino(ino).mode(0o755).set_mode_file_type(ModeFileType::Directory);
        entry.write(&mut initrd, 0).finish().unwrap();
    }
    let files = [(companion::FIRMWARE, image), (companion::FLASH_SIZE, b"16777216\n".to_vec())];
    for (ino, (path, bytes)) in ((1 << 30) + 100..).zip(files) {
        let entry = NewcBuilder::new(path.trim_start_matches('/')).ino(ino).mode(0o644);
        let mut writer = entry.set_mode_file_type(ModeFileType::Regular).write(&mut initrd, bytes.len() as u32);
        writer.write_all(&bytes).unwrap();
        writer.finish().unwrap();
    }
    trailer(&mut initrd).unwrap();
    let media = Media { initrd: work.join("initrd.cpio"), disk: work.join("disk.img"), snapshot: false };
    fs::write(&media.initrd, initrd).unwrap();
    fs::copy(&packed.disk, &media.disk).unwrap();
    (media, identity)
}

/// Boots with `words` and a virtio serial device whose port for the MCU, if
/// `console`, is a console, `hvc0` in the VM; its other end is a socket QEMU serves
/// in the directory returned, with the MCU on it. Without `console`, the test plugs
/// it in as `device_add virtconsole,chardev=mcu,id=mcu`.
fn boot_with_mcu(test: &str, words: &str, console: bool) -> (Vm, Mcu, tempfile::TempDir) {
    boot_with_mcu_from(test, words, console, &Media::packed())
}

/// As `boot_with_mcu`, from `media`.
fn boot_with_mcu_from(test: &str, words: &str, console: bool, media: &Media) -> (Vm, Mcu, tempfile::TempDir) {
    // A socket's path is short: not under `target/`.
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("mcu");
    let chardev = format!("socket,id=mcu,path={},server=on,wait=off", socket.display());
    let mut args = vec!["-no-reboot", "-device", "virtio-serial-pci", "-chardev", &chardev];
    if console {
        args.extend(["-device", "virtconsole,chardev=mcu,id=mcu"]);
    }
    let cmdline = format!("panic=-1 {} {words}", var("QDOS_CMDLINE"));
    let vm = Vm::boot_from(test, &cmdline, &args, media);
    (vm, Mcu::connect(&socket), dir)
}

/// Requires the stand-in's report, line by line, as `USER_REPORT` has it.
fn check_user_report(log: &str) {
    // A kernel line that cuts into one makes it match nothing.
    let report: Vec<_> = log
        .lines()
        .filter_map(|line| Some(line.split_once(" INFO user: ")?.1))
        .filter(|line| !line.starts_with("got: ") && !line.starts_with("read: "))
        .collect();
    let pid = report.iter().find_map(|line| line.strip_prefix("pid: ")).unwrap_or("none");
    let expected: Vec<_> = USER_REPORT.iter().map(|line| line.replace("{pid}", pid)).collect();
    let same = report.len() == expected.len() && report.iter().zip(&expected).all(|(line, e)| matches(e, line));
    assert!(same, "the user process reported\n{}\ninstead of\n{}", report.join("\n"), expected.join("\n"));
}

/// What the stand-in must have received by the time it is stopped, in any
/// order: the state as of its Hello comes in the order of the daemon's keys, and
/// the events after it as they happen. Left out: the interfaces, which come before
/// the Hello or after it, depending on the boot, and the input devices other than
/// the keyboard, which differ between boards.
fn missing_received(log: &str) -> Vec<String> {
    let keyboard = board(&var("QDOS_BOARD")).keyboard;
    let expected = [
        format!("hello {}", qdos_system_api::VERSION),
        "system ready".into(),
        "root vda6 at /qdos".into(),
        // With its lease, which holds the card's CRTC and connector, and through
        // which it sets the connector's first mode, QEMU's default size, with a
        // buffer of its own. It cannot open the card again through /proc: no
        // revoke would reach that open file.
        "display card0 ready: Virtual-1 connected; lease: 1 CRTC(s), Virtual-1; mode 1280x800 set; \
         opened again: Permission denied (os error 13)"
            .into(),
        // With its descriptor, open read-only and of the same name. It cannot open
        // the device again through /proc: no revoke would reach that open file.
        format!(
            "input # added: keyboard {keyboard:?}; descriptor: read-only, {keyboard:?}; \
             opened again: Permission denied (os error 13)"
        ),
        // The tests wait for DHCP before they stop the system.
        "connected eth0".into(),
    ];
    let got: Vec<_> = log.lines().filter_map(|line| Some(line.split_once(GOT)?.1)).collect();
    expected.into_iter().filter(|e| !got.iter().any(|line| matches(e, line))).collect()
}

/// The stand-in's line for the key `a` pressed, read through the keyboard's
/// descriptor.
fn key_a(log: &str) -> String {
    format!("{READ}input {}: key 30 pressed", keyboard_id(log))
}

/// Its line for the keyboard's descriptor, read once more after its connection
/// ended: the daemon revoked it before it closed the connection.
fn revoked(log: &str) -> String {
    format!("{READ}input {}: No such device (os error 19)", keyboard_id(log))
}

/// The keyboard's id, as the stand-in was told it last.
fn keyboard_id(log: &str) -> String {
    let added = format!(" added: keyboard {:?};", board(&var("QDOS_BOARD")).keyboard);
    let ids = log.lines().filter_map(|line| line.split_once(GOT)?.1.strip_prefix("input ")?.split_once(&added));
    ids.last().map_or("none".into(), |(id, _)| id.into())
}

/// Whether `line` is `pattern`, where each `#` stands for a number.
fn matches(pattern: &str, line: &str) -> bool {
    let mut parts = pattern.split('#');
    let Some(mut rest) = parts.next().and_then(|first| line.strip_prefix(first)) else {
        return false;
    };
    for part in parts {
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        match rest[digits..].strip_prefix(part) {
            Some(after) if digits > 0 => rest = after,
            _ => return false,
        }
    }
    rest.is_empty()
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
    /// The name of its keyboard.
    keyboard: &'static str,
    /// The daemon's line about its watchdog, if it has one.
    watchdog: Option<&'static str>,
}

fn board(name: &str) -> Board {
    match name {
        "qemu-x86" => Board {
            qemu: "qemu-system-x86_64",
            machine: &[
                "-M", "q35", "-cpu", "host", "-enable-kvm",
                "-device", "virtio-gpu-pci", "-vga", "none", "-device", "i6300esb",
            ],
            console: "ttyS0",
            slowdown: 1,
            keyboard: "AT Translated Set 2 keyboard",
            watchdog: Some("Watchdog i6300ESB timer: 10 s"),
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
            keyboard: "QEMU Virtio Keyboard",
            watchdog: None,
        },
        _ => panic!("no smoke test for board {name}"),
    }
}

/// What a VM boots from besides the kernel: an initrd, and a disk, whose writes are
/// dropped when QEMU exits if it is a snapshot.
struct Media {
    initrd: PathBuf,
    disk: PathBuf,
    snapshot: bool,
}

impl Media {
    /// The board's image as packed in `out/`, as a snapshot.
    fn packed() -> Media {
        let out = common::root().join("out");
        Media { initrd: out.join("initrd.cpio"), disk: out.join(var("QDOS_IMAGE")), snapshot: true }
    }
}

impl Vm {
    /// Boots the board's image with `cmdline` added to the kernel command line. A
    /// reset or a kernel panic ends QEMU.
    fn boot(test: &str, cmdline: &str) -> Vm {
        Vm::boot_with(test, &format!("panic=-1 {cmdline}"), &["-no-reboot"])
    }

    /// As `boot`, with `extra` arguments for QEMU, and only `cmdline` added.
    fn boot_with(test: &str, cmdline: &str, extra: &[&str]) -> Vm {
        Vm::boot_from(test, cmdline, extra, &Media::packed())
    }

    /// As `boot_with`, from `media`.
    fn boot_from(test: &str, cmdline: &str, extra: &[&str], media: &Media) -> Vm {
        let board = board(&var("QDOS_BOARD"));
        let work = common::work_dir("smoke", test);
        let out = common::root().join("out");
        let kernel = out.join(var("QDOS_KERNEL"));
        let image = out.join(var("QDOS_IMAGE"));
        let snapshot = if media.snapshot { "snapshot=on," } else { "" };
        let mut qemu = Command::new(board.qemu);
        qemu.args(board.machine)
            .args(["-m", "1024", "-smp", "2"])
            .arg("-kernel")
            .arg(&kernel)
            .arg("-initrd")
            .arg(&media.initrd)
            // cache=unsafe: QEMU ignores the guest's flushes. On a loaded host one can
            // wait tens of seconds for the host's writeback, and the supervisor's sync
            // after a killed system process has one watchdog timeout to finish in. No
            // test can see a flush: a snapshot is dropped when QEMU exits, and a disk
            // kept is read by the next QEMU, after this one has exited.
            .arg("-drive")
            .arg(format!("file={},if=virtio,format=raw,{snapshot}cache=unsafe", media.disk.display()))
            // A USB controller and the stick to plug into it once the system is up.
            .args(["-device", "qemu-xhci,id=xhci"])
            .arg("-drive")
            .arg(format!("file={},if=none,id=spare,format=raw,snapshot=on,cache=unsafe", image.display()))
            .args(["-netdev", "user,id=net0", "-device", "virtio-net-pci,netdev=net0"])
            .args(extra)
            .arg("-append")
            // `quiet`, as the boards have it: the kernel's lines would cut into ours.
            .arg(format!("console={} quiet {cmdline}", board.console));
        Vm::start(qemu, &work, board.slowdown)
    }

    /// As `check`, also requiring the daemon's line about the board's watchdog.
    fn check_board(&mut self, markers: &[&str], ending: &[&str]) {
        let watchdog = board(&var("QDOS_BOARD")).watchdog.unwrap_or(NO_WATCHDOG);
        self.check(&[markers, &[watchdog]].concat(), ending);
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
