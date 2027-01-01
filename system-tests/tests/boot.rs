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
use etherparse::PacketBuilder;
use mcu::Mcu;
use qdos::apps::Name;
use std::{
    env, fs,
    io::{self, Write},
    os::unix::net::UnixDatagram,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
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
/// The daemon's line on a disk without models: of the images, only the two-app one has some.
const NO_MODELS: &str = "No models: the root's disk has no partition models";
/// The supervisor's lines for a system process killed, and for how it ends the
/// machine after a clean stop and after a failure.
const KILLED: &str = "supervisor: system stopped by signal 9";
const POWER_OFF: &str = "supervisor: powering off (code=0)";
const FAILED_POWER_OFF: &str = "supervisor: powering off (code=137)";
const FAILURE_RESTART: &str = "supervisor: rebooting after a failure (code=137)";
/// The stand-in app's line before it connects, in the development distro, where it
/// is the app `test`: its working directory holds /qdos.
const USER_READY: &str = " INFO app: test: inside /qdos";
/// What the stand-in reports, in its order: `{app}` is its name, `{id}` its uid,
/// `{pid}` its own pid, `{version}` the protocol's and `#` any number. It runs as
/// uid and gid `{id}` with nothing more, can reach none of the daemon's files, finds
/// no socket to connect to, cannot make a user namespace nor load a module, and
/// cannot leave its cgroup. Then it connects through the descriptor it was given.
const USER_REPORT: &[&str] = &[
    "Uid: {id} {id} {id} {id}",
    "Gid: {id} {id} {id} {id}",
    "Groups:{groups}",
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
    // Its cgroup, in that of all apps, which the daemon kills whole, with a limit
    // on its processes and one on its memory, which an OOM kill takes whole, and
    // which it cannot leave.
    "cgroup: 0::/apps/{app}",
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
    "connected: version {version}",
];
/// The stand-in's prefix for each message it receives, after its report.
const GOT: &str = " INFO app: test: got: ";
/// Its prefix for what it reads from a device it was given.
const READ: &str = " INFO app: test: read: ";
/// Its line for the card's lease, tried once more after its connection ended:
/// the daemon closed the card, its master, before it closed the connection. A new
/// buffer can still be made, but the mode is refused and the lease holds nothing.
const LEASE_ENDED: &str = " INFO app: test: read: display card0: mode 1280x800: CRTC: Permission denied (os error 13); \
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
    let mut vm = Vm::boot("boots_and_stops_on_ctrl_alt_del", "");
    if vm.booted() {
        vm.monitor("sendkey alt-sysrq-i");
        vm.wait_until(SYSRQ_GRACE, |_| false);
        // If the system was killed, the check shows how it ended.
        if !vm.exited() {
            vm.monitor("device_add usb-storage,drive=spare,bus=xhci.0,removable=on");
            let plugged = Instant::now();
            vm.wait_until(HOTPLUG_TIMEOUT, |log| log.contains(HOTPLUG_MARKER));
            println!("waited {:?} for the hot-plugged disk to be seen", plugged.elapsed());
            vm.wait_until(USER_TIMEOUT, |log| log.contains(USER_READY) && got_all(log, "test"));
            // Read through the keyboard's descriptor; ctrl-alt-del's own keys race the stop.
            vm.monitor("sendkey a");
            vm.wait_until(USER_TIMEOUT, |log| log.contains(&read_line(log, KEY_A)));
            vm.end("ctrl-alt-delete");
        }
    }
    let log = vm.log();
    check_user_report(&log, "test", "");
    let missing = missing_received(&log, "test");
    assert!(missing.is_empty(), "the app did not receive {missing:?}");
    // The keyboard's descriptor, read once more after its connection ended: the
    // daemon revoked it before it closed the connection.
    let (key, revoked) = (read_line(&log, KEY_A), read_line(&log, "No such device (os error 19)"));
    let stopped = "app: App test stopped";
    let ending = [&*key, &format!("{GOT}system stopping"), &revoked, LEASE_ENDED, stopped, UNMOUNT_MARKER, POWER_OFF];
    vm.check_board(&[BOOT_MARKERS, &[HOTPLUG_MARKER, NO_MODELS]].concat(), &ending);
    // The system process stopped its watchdog: the ending ran unguarded.
    assert!(!log.contains(WATCHDOG_RUNS_ON), "the watchdog was left running");
    assert_eq!(log.matches("Mounted root").count(), 1, "a root was mounted from the hot-plugged copy");
}

/// In the two-app image both stand-ins run, each as a user of its own in a cgroup
/// of its own, and only `granted` gets the display, input and network. The events of the
/// system, its root and the network reach both. The two have a conduit between
/// them: each gets its end, sends its name on it and reads the other's, and `other` is
/// told that `granted` may show a world. Both read what the image has at `/models`, which only
/// `other` names. Nothing else reaches `other`, whose network namespace is its own,
/// though the conduit crosses it. The daemon waits
/// for the essential `granted` to be ready, not for the optional `other`.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn each_app_gets_only_what_it_was_granted() {
    let mut vm = boot_two_apps("each_app_gets_only_what_it_was_granted", "", &[]);
    let ready = "Essential app granted is ready";
    let all_reached = |log: &str| received_by_all().iter().all(|e| received(log, "other").contains(e));
    let conduit = |log: &str| {
        let line = |app: &str, other: &str| format!(" INFO app: {app}: read: conduit {other}: {other:?}");
        log.contains(&line("granted", "other")) && log.contains(&line("other", "granted"))
    };
    let (no_route, refused) = ("Network unreachable (os error 101)", "Connection refused (os error 111)");
    let network = [
        // The loopback, and QEMU's card. QEMU refuses for the host, so it was reached.
        ("granted", "netlink lists 2 interface(s)".into()),
        ("granted", format!("host: {refused}")),
        ("other", "netlink lists 1 interface(s)".into()),
        ("other", format!("host: {no_route}")),
        // Each listens, and only for its own namespace.
        ("granted", "abstract socket of granted: connected".into()),
        ("other", "abstract socket of other: connected".into()),
        ("granted", format!("abstract socket of other: {refused}")),
        ("other", format!("abstract socket of granted: {refused}")),
    ];
    let network = network.map(|(app, line)| format!(" INFO app: {app}: read: network: {line}"));
    if vm.booted() {
        let all = |log: &str| {
            let reached = network.iter().all(|line| log.contains(line));
            log.contains(ready) && got_all(log, "granted") && all_reached(log) && conduit(log) && reached
        };
        vm.wait_until(USER_TIMEOUT, all);
        vm.end("ctrl-alt-delete");
    }
    let log = vm.log();
    check_user_report(&log, "granted", " 998");
    check_user_report(&log, "other", "");
    let missing = missing_received(&log, "granted");
    assert!(missing.is_empty(), "app granted did not receive {missing:?}");
    assert!(received(&log, "granted").contains(&r#"conduit other opened; sent "granted""#), "no conduit to other");
    assert!(conduit(&log), "the two apps did not each read the other's name on their conduit");
    let other = received(&log, "other");
    let opened = r#"conduit granted opened, which may show a world; sent "other""#;
    let more = other.iter().filter(|&&line| !reaches_all(line) && line != opened);
    assert!(all_reached(&log) && more.count() == 0, "app other received {other:?}");
    assert!(!log.contains("Essential app other is ready"), "the optional app other was waited for");
    let licence = include_bytes!("../../voice/moonshine.LICENSE").len();
    let read = |app| format!(" INFO app: {app}: read: /models/moonshine.LICENSE: {licence} bytes");
    let (granted, other) = (read("granted"), read("other"));
    let models = "Mounted vda7 at /models (read-only)";
    let seen = [ready, models, &granted, &other, "app: App granted stopped", "app: App other stopped"];
    let network = network.each_ref().map(String::as_str);
    vm.check_board(&[BOOT_MARKERS, &seen, &network].concat(), &["System shutting down", UNMOUNT_MARKER, POWER_OFF]);
}

/// A DHCP server that leaves the first round of DISCOVERs unanswered, as a slow switch's
/// port does, then gives a lease of 6 s. The interface is configured all the same, and its
/// lease renewed at half its length, once: then the server is silent until the client
/// starts over, and gets a lease of an hour, whose router it can't have: it keeps the
/// address. In between, the address and the routes are gone, and the apps are told.
///
/// The machine's own clock says 2001, so the system starts at the image's date. It asks for
/// the time on each connecting: the first answer is from 2001 too, and refused; the second,
/// from after 2036, when NTP's seconds start again, sets the clock, and the apps are told.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_late_dhcp_server_is_waited_for_and_a_lease_that_ends_is_dropped() {
    let test = "a_late_dhcp_server_is_waited_for_and_a_lease_that_ends_is_dropped";
    // A socket's path is short: not under `target/`.
    let dir = tempfile::tempdir().unwrap();
    let requests = dhcp_server(&dir.path().join("dhcp"));
    let (at, to) = (dir.path().join("vm"), dir.path().join("dhcp"));
    let link = format!(
        "dgram,id=net0,local.type=unix,local.path={},remote.type=unix,remote.path={}",
        at.display(),
        to.display()
    );
    let mut vm = boot_two_apps(test, "", &["-netdev", &link, "-rtc", "base=2001-09-09"]);
    let steps = [
        "eth0 is not configured: DHCP timeout; tried again in 1 s",
        "Configured eth0 via DHCP: 10.0.2.15/24",
        "eth0 is not configured: the lease ended; tried again in 2 s",
        "eth0: no route through 10.0.9.9: Network unreachable (os error 101)",
        "Configured eth0 via DHCP: 10.0.2.15/24",
    ];
    let told = [
        r#"granted: read: network: resolv.conf: ["nameserver 10.0.2.3"]"#,
        "granted: got: connected eth0",
        "granted: read: network: resolv.conf: []",
        "granted: read: network: host: Network unreachable (os error 101)",
        "granted: got: disconnected eth0",
        "granted: got: connected eth0",
    ];
    let clock = [
        "INFO clock: The clock said 2001-09-09 00:0",
        "UTC: it is set to the image's date, 20",
        "WARN clock: The clock is not set: 10.0.2.2: the time server's time is earlier than the image; tried again in 16 s",
        "INFO clock: The clock is set to 2036-07-18 13:20:0",
        "granted: got: clock set",
    ];
    if vm.booted() {
        // 12 s without load.
        vm.wait_until(USER_TIMEOUT * 6, |log| log.matches(told[5]).count() == 2 && log.contains(clock[4]));
        vm.end("ctrl-alt-delete");
    }
    vm.check(&[], &clock);
    vm.check_board(BOOT_MARKERS, &[&steps[..], &["System shutting down", POWER_OFF]].concat());
    vm.check(&["other: read: network: resolv.conf: Permission denied (os error 13)"], &told);

    // Whether each has our address in the header, or asks for one in an option.
    let kind = |r: &Request| (r.kind, r.source == ADDRESS, r.held == ADDRESS, r.asks);
    // The first of each kind in a row: the client repeats one whose answer takes over 1 s.
    let mut requests: Vec<_> = requests.try_iter().collect();
    requests.dedup_by_key(|r| kind(r));
    let (discover, request, renew) = ((1, false, false, false), (3, false, false, true), (3, true, true, false));
    let kinds: Vec<_> = requests.iter().map(kind).collect();
    assert_eq!(kinds, [discover, request, renew, discover, request]);
    let after = requests[2].at - requests[1].at;
    assert!(after >= Duration::from_millis(2500), "renewed after {after:?}, before half of 6 s");
    // The 6 s of the renewed lease, then the 2 s before the next try: not renewed, 5 s.
    let after = requests[3].at - requests[2].at;
    assert!(after >= Duration::from_secs(7), "started over {after:?} after renewing");
}

/// A machine that starts without a cable waits for one, and gets an address as soon as it is
/// plugged in. If it is pulled, the addresses and the routes go, and the apps are told;
/// plugged in again, all is back.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_cable_is_pulled_and_plugged_in() {
    let mut vm = boot_two_apps("a_cable_is_pulled_and_plugged_in", "", &[]);
    vm.monitor("set_link net0 off");
    let steps = [
        "eth0 is up, and waits for its link",
        "Configured eth0 via DHCP: 10.0.2.15/24",
        "eth0 has lost its link",
        "Configured eth0 via DHCP: 10.0.2.15/24",
    ];
    // An app that starts after the first plugging in isn't told of it.
    let told = [
        "granted: read: network: IPv6 addresses: [\"fec0",
        "granted: got: connected eth0",
        "granted: got: interface eth0 link Down",
        "granted: read: network: IPv6 addresses: []",
        "granted: read: network: host: Network unreachable (os error 101)",
        "granted: got: disconnected eth0",
        "granted: got: interface eth0 link Up",
        "granted: read: network: IPv6 addresses: [\"fec0",
        "granted: got: connected eth0",
    ];
    vm.wait_until(BOOT_TIMEOUT, |log| log.contains(steps[0]));
    vm.monitor("set_link net0 on");
    if vm.booted() {
        vm.wait_until(USER_TIMEOUT, |log| log.contains(told[1]));
        vm.monitor("set_link net0 off");
        vm.wait_until(USER_TIMEOUT, |log| log.contains(told[5]));
        vm.monitor("set_link net0 on");
        vm.wait_until(USER_TIMEOUT, |log| log.matches(told[1]).count() == 2);
        vm.end("ctrl-alt-delete");
    }
    vm.check_board(BOOT_MARKERS, &[&steps[..], &["System shutting down", POWER_OFF]].concat());
    vm.check(&[], &told);
}

/// Of two simulated radios one is an access point, out of the system's sight, with WPA2, WPA3 or
/// both. Once the system knows its network it joins that with the other, gets an address, and stays
/// in it as the access point changes the key of its frames to all. Once the access point is stopped
/// it is out of the network, has no address of it any more, and joins it again as that is back. Sent
/// away for a moment, it is back at once with the same addresses, and stays connected; but if there
/// is another network behind the access point by then, it takes nothing of the old one along. It
/// doesn't listen before it knows the network, takes the cable first, and doesn't join an access
/// point with the network's name that lacks its password, but the next one. With WPA3 a goodbye
/// that somebody else sends in the access point's name changes nothing, and if the access point has
/// forgotten it, it notices that by itself. Its log never has the password, or the key made of it.
#[test]
#[ignore = "boots a VM with radios; run with `just smoke_wifi`"]
fn wifi_joins_a_known_network() {
    let test = "wifi_joins_a_known_network";
    let dir = tempfile::tempdir_in(common::root().join("target")).unwrap();
    let disk = dir.path().join("disk.img");
    fs::copy(common::root().join("out/two-apps").join(var("QDOS_IMAGE")), &disk).unwrap();
    let both = ["wlan2: AP-ENABLED", "granted: got: interface wlan0"];
    let heard = ["wlan0: listens for 1 known network(s)", "wlan0: 1 network(s) heard, a known one among them, at -"];
    let joined = [
        "wlan0: joined a known network",
        "Configured wlan0 via DHCP: 10.9.0.2/24",
        "granted: got: connected wlan0",
    ];
    let refused = ["wlan0: a known network is not joined: ", ", as with a wrong password"];
    let refused_by_wpa3 = ["the access point refused WPA3's exchange (status 15), as with a wrong password"];
    let with_both = ["wpa_key_mgmt=WPA-PSK SAE", "; it has WPA2 too, which isn't tried"];
    let addresses = [
        "addresses in the network: 10.9.0.2 20010db8",
        "routes: eth0 100, wlan0 600, wlan0 600; ways out by IPv6: eth0 1024, wlan0 2048",
        "addresses after it: .",
        "addresses back in it: 10.9.0.2 20010db8",
    ];
    let unproven = [
        "wlan0: a goodbye came without proof, but the access point still knows us",
        "the access point does not know us any more",
    ];
    let moved = ["wlan0 is not configured: DHCP NAK", "Configured wlan0 via DHCP: 10.9.1.2/24"];
    // How often it joins, is out of the network, and the app is told that it is connected, and isn't.
    let events = [joined[0], "wlan0: out of the network after ", joined[2], "granted: got: disconnected wlan0"];
    let counts = |log: &str| events.map(|line| log.matches(line).count());
    // In the first boot the system gets to know the network, for the next ones.
    for (boot, (word, wanted, times)) in [
        ("", vec![], [0; 4]),
        ("", [&heard[..], &refused, &joined, &addresses].concat(), [3, 2, 2, 1]),
        // Not the impostor alone is tried.
        ("password=another-one", [&heard[..], &refused, &["wlan2: AP-STA-POSSIBLE-PSK-MISMATCH"]].concat(), [0; 4]),
        // With both it takes WPA3.
        (
            "moves=1 wpa=both",
            [&heard[..], &refused_by_wpa3, &joined, &moved, &with_both].concat(),
            [2, 1, 2, 1],
        ),
        ("wpa=3", [&heard[..], &refused_by_wpa3, &joined, &addresses, &unproven].concat(), [3, 2, 2, 1]),
        ("wpa=3 password=another-one", [&heard[..], &refused_by_wpa3].concat(), [0; 4]),
    ]
    .into_iter()
    .enumerate()
    {
        let words = format!("rdinit=/apps/granted {word}");
        let mut vm = boot_two_apps_on(&format!("{test}_{boot}"), &words, &[], disk.clone(), false);
        let wanted = [&both, &wanted[..]].concat();
        // With another password it is refused by both.
        let tried = |log: &str| boot != 5 || log.matches(refused_by_wpa3[0]).count() > 1;
        if vm.booted() {
            // A look takes 4 s, one that lacks the password 5 s, and a lease is given every 6 s.
            let done = |log: &str| wanted.iter().all(|line| log.contains(line)) && counts(log) == times && tried(log);
            vm.wait_until(Duration::from_secs(120), done);
            vm.end("ctrl-alt-delete");
        }
        vm.check_board(BOOT_MARKERS, &["System shutting down", POWER_OFF]);
        vm.check(&wanted, &[]);
        let log = vm.log();
        assert!(counts(&log) == times && tried(&log), "in boot {boot}: {:?}", counts(&log));
        assert_eq!(log.contains("listens for"), boot > 0);
        // What an access point says of a failed handshake of WPA2.
        assert!(boot < 3 || !log.contains("POSSIBLE-PSK-MISMATCH"), "WPA2 was tried in boot {boot}");
        if [1, 4].contains(&boot) {
            // It gets the lease again after 6 s, and has lost it after 12 s if the answers to all
            // don't come through.
            let keys = log.matches("WPA: group key handshake completed").count();
            assert!(keys >= 5, "no new keys");
        }
        if let Some((_, after)) = log.split_once(moved[0]) {
            assert!(!after.contains("20010db8"), "an IPv6 address of the old network is left");
        }
        assert!(!log.contains("the radio doesn't say"), "the handshake's last answer counts as not sent");
        assert_no_password(&log);
    }
}

/// An app says the name of a network that hides it, and the system joins it, then after each boot by
/// itself, and again after a loss. It asks for it only once it was said to be hidden, and only if some
/// access point hides its name, on 5 GHz too, which the rules open only once one is heard there.
#[test]
#[ignore = "boots a VM with radios; run with `just smoke_wifi`"]
fn wifi_joins_a_hidden_network() {
    let test = "wifi_joins_a_hidden_network";
    let dir = tempfile::tempdir_in(common::root().join("target")).unwrap();
    let disk = dir.path().join("disk.img");
    fs::copy(common::root().join("out/two-apps").join(var("QDOS_IMAGE")), &disk).unwrap();
    let asks = "wlan0: asks for 1 hidden network(s) on 1 channel(s), and not on 0 ";
    let asks_on_both = "wlan0: asks for 1 hidden network(s) on 2 channel(s), and not on 0 ";
    let not_heard = "granted: got: reply ";
    let joined = "wlan0: joined a known network";
    let itself = [
        "wlan0: listens for 1 known network(s)",
        joined,
        "granted: got: in \"qdos-test\" on wlan0",
        "granted: got: in no network on wlan0",
        "addresses back in it: 10.9.0.2 20010db8",
    ];
    let in_it = "networks: \"qdos-test\" Wpa2, strength Some(4), known true, joined true";
    for (boot, (words, wanted)) in [
        ("qd.user-test=granted:hidden hidden=1", vec![asks, "Wifi(WrongPassword)", joined, in_it]),
        ("hidden=1 high=1", [&itself[..], &[asks_on_both]].concat()),
        ("hidden=2 wpa=3", [&itself[..], &[asks]].concat()),
        // It hides no more.
        ("wpa=3", itself.to_vec()),
    ]
    .into_iter()
    .enumerate()
    {
        let words = format!("rdinit=/apps/granted QDOS_LOG=debug {words}");
        let mut vm = boot_two_apps_on(&format!("{test}_{boot}"), &words, &[], disk.clone(), false);
        if vm.booted() {
            vm.wait_until(Duration::from_secs(120), |log| wanted.iter().all(|line| log.contains(line)));
            vm.end("ctrl-alt-delete");
        }
        vm.check_board(BOOT_MARKERS, &["System shutting down", POWER_OFF]);
        vm.check(&wanted, &[]);
        let log = vm.log();
        if boot == 0 {
            let (before, _) = log.split_once(asks).unwrap();
            let (_, open) = before.split_once("wlan2: AP-ENABLED").expect("it was asked for before it was there");
            // At least one whole look heard it and didn't ask.
            let not_heard = open.lines().filter(|line| line.contains(not_heard) && line.ends_with("Wifi(NotHeard)"));
            assert!(not_heard.count() >= 2, "the access point opened too late");
        }
        assert_eq!(log.contains("hidden network"), boot < 3, "in boot {boot}");
        assert_no_password(&log);
    }
}

/// One look easily misses a network, so for one that the user chose the system looks once more before it says that it
/// isn't heard. Here it opens at the end of the first look.
#[test]
#[ignore = "boots a VM with radios; run with `just smoke_wifi`"]
fn wifi_looks_twice_for_a_chosen_network() {
    let words = "rdinit=/apps/granted QDOS_LOG=debug qd.user-test=granted:hidden hidden=1 impostor=another high=1 late=1";
    let mut vm = boot_two_apps("wifi_looks_twice_for_a_chosen_network", words, &[]);
    // The app says only then that the network hides its name, and a wrong password.
    let answers = [&["Wifi(NotHeard)"; 4][..], &["Wifi(WrongPassword)"]].concat();
    if vm.booted() {
        vm.wait_until(Duration::from_secs(120), |log| replies(log).count() >= answers.len());
        vm.end("ctrl-alt-delete");
    }
    vm.check_board(BOOT_MARKERS, &["System shutting down", POWER_OFF]);
    let log = vm.log();
    assert!(replies(&log).take(answers.len()).eq(answers), "{:?}", replies(&log).collect::<Vec<_>>());
    let (before, _) = log.split_once("wlan5: AP-ENABLED").unwrap();
    assert!(before.contains("wlan0: asks for 1 hidden network(s) on 1 channel(s)"), "it was there in the first look");
    assert_no_password(&log);
}

/// A USB sound card, which QEMU plays to nowhere, is quiet at first and then as loud as the app says, also
/// after a boot. Muted it gets silent, and stays so when it is plugged in again and after a boot. The app
/// gets its sound only once it is silent.
#[test]
#[ignore = "boots a VM with a USB sound card; run with `just smoke_wifi`"]
fn sound_is_as_loud_as_it_was_set() {
    let test = "sound_is_as_loud_as_it_was_set";
    let dir = tempfile::tempdir_in(common::root().join("target")).unwrap();
    let disk = dir.path().join("disk.img");
    fs::copy(common::root().join("out/two-apps").join(var("QDOS_IMAGE")), &disk).unwrap();
    let card = "usb-audio,id=card,audiodev=nowhere,bus=xhci.0";
    let extra = ["-audiodev", "none,id=nowhere", "-device", card];
    let boot = |boot, words| {
        let words = format!("QDOS_LOG=debug {words}");
        boot_two_apps_on(&format!("{test}_{boot}"), &words, &extra, disk.clone(), false)
    };
    // How loud it was at the end of each change, as the system says.
    let was_at = |log: &str| {
        let lines = log.lines().filter_map(|line| line.split_once("Sound card 0 is at ")?.1.split_once(" of 100"));
        lines.map(|(percent, _)| percent.parse().unwrap()).collect::<Vec<u8>>()
    };
    // Longer than it takes to get loud.
    let listen = |vm: &mut Vm| vm.wait_until(Duration::from_secs(2), |_| false);
    let output = |loudness| format!("granted: got: output 0, \"QEMU USB Audio\", of loudness Some({loudness}), can be silent");
    let (first, set, muted) = (output(30), output(60), "granted: got: muted true");
    let (set_by, stream) = ("Sound card 0 is set by [", "granted: got: sound pcmC0D0p added");
    let gone = "granted: got: output 0 gone";

    let mut vm = boot(0, "qd.user-test=granted:loudness");
    if vm.booted() {
        vm.wait_until(USER_TIMEOUT, |log| was_at(log).ends_with(&[60, 0]));
        vm.monitor("device_del card");
        vm.wait_until(HOTPLUG_TIMEOUT, |log| log.contains(gone));
        vm.monitor(&format!("device_add {card}"));
        vm.wait_until(HOTPLUG_TIMEOUT, |log| after(log, gone, stream));
        listen(&mut vm);
        vm.end("ctrl-alt-delete");
    }
    vm.check_board(BOOT_MARKERS, &[set_by, &first, stream, &set, muted, gone, set_by, &set, stream, POWER_OFF]);
    vm.check(&["Refused"], &[]);
    let was = was_at(&vm.log());
    assert!(was.ends_with(&[60, 0, 0]), "{was:?}");

    for (n, words, is_at) in [(1, "", &[0][..]), (2, "qd.user-test=granted:unmute", &[0, 60])] {
        let mut vm = boot(n, words);
        if vm.booted() {
            vm.wait_until(USER_TIMEOUT, |log| log.contains(stream));
            listen(&mut vm);
            vm.end("ctrl-alt-delete");
        }
        vm.check_board(BOOT_MARKERS, &[set_by, &set, stream, POWER_OFF]);
        vm.check(&[muted], &[]);
        // It may be unmuted before it was told to be silent, as the app is quick.
        let was = was_at(&vm.log());
        assert!(!was.is_empty() && is_at.ends_with(&was), "in boot {n}: {was:?}");
    }
}

/// Three impostors on 5 GHz, all stronger than the network and one more on 2.4 GHz, don't keep the system out of it: of
/// the three that it tries after a look one is on 2.4 GHz, and after the next look only the strongest is tried again.
/// One look can miss a band, so the app has it listen a few times before it chooses the network: the kernel keeps what
/// it heard for 30 s.
#[test]
#[ignore = "boots a VM with radios; run with `just smoke_wifi`"]
fn wifi_tries_each_band() {
    let words = "rdinit=/apps/granted qd.user-test=granted:slow high=3";
    let mut vm = boot_two_apps("wifi_tries_each_band", words, &[]);
    let joined = "wlan0: joined a known network";
    if vm.booted() {
        vm.wait_until(Duration::from_secs(120), |log| log.contains(joined));
        vm.end("ctrl-alt-delete");
    }
    vm.check_board(BOOT_MARKERS, &["System shutting down", POWER_OFF]);
    vm.check(&[joined], &[]);
    let log = vm.log();
    let (before, _) = log.split_once(joined).unwrap();
    // What came of the first choice, or all if that let us in already. The access points on 2.4 GHz say so if they are
    // tried.
    let first = before.split("granted: got: reply 3: ").next().unwrap();
    assert!(["wlan1: STA ", "wlan2: STA "].iter().any(|tried| first.contains(tried)), "2.4 GHz had no turn");
    // Those that are silent on a busy machine are tried once more.
    let failed = before.matches("wlan0: a known network is not joined: ").count();
    assert!(failed <= 4 || before.contains("the access point does not answer"), "{failed} were tried in vain");
    assert_no_password(&log);
}

/// Of access points with one name the system tries those with WPA3 first. Once one let it in, it tries
/// none of that name that has only WPA2, nor when an app has it join the network and gives the password,
/// until that has it forget the network. Then it joins it by WPA2, and by itself after a restart. If one look misses
/// the access point with WPA3, as it opens only at its end, the app isn't told that there is none.
#[test]
#[ignore = "boots a VM with radios; run with `just smoke_wifi`"]
fn wifi_joins_no_wpa2_after_wpa3() {
    let test = "wifi_joins_no_wpa2_after_wpa3";
    let dir = tempfile::tempdir_in(common::root().join("target")).unwrap();
    let disk = dir.path().join("disk.img");
    fs::copy(common::root().join("out/two-apps").join(var("QDOS_IMAGE")), &disk).unwrap();
    let joined = "wlan0: joined a known network";
    let only_wpa2 = "wlan0: a known network is not joined: it has only WPA2 here, and had WPA3 before";
    // What an access point says of a failed handshake of WPA2.
    let tried = "AP-STA-POSSIBLE-PSK-MISMATCH";
    let told = |log: &str| {
        let mut replies: Vec<_> = replies(log).filter(|reply| *reply != "Wifi(NotHeard)").map(String::from).collect();
        replies.dedup();
        replies
    };
    let answers = ["Wifi(OnlyWpa2)", "Ok"];
    // In the first boot the system gets to know the network.
    for (boot, (words, wanted, times, answers)) in [
        ("", "wlan2: AP-ENABLED", 1, &[][..]),
        ("wpa=both impostor=wpa2", joined, 1, &[]),
        ("", only_wpa2, 2, &[]),
        ("qd.user-test=granted:only-wpa2 hidden=1 wpa=3 impostor=wpa2 high=1 late=1", joined, 1, &["Ok"]),
        ("qd.user-test=granted:only-wpa2", joined, 1, &answers),
        ("", joined, 1, &[]),
    ]
    .into_iter()
    .enumerate()
    {
        let words = format!("rdinit=/apps/granted {words}");
        let mut vm = boot_two_apps_on(&format!("{test}_{boot}"), &words, &[], disk.clone(), false);
        if vm.booted() {
            let done = |log: &str| log.matches(wanted).count() >= times && told(log).len() == answers.len();
            vm.wait_until(Duration::from_secs(120), done);
            vm.end("ctrl-alt-delete");
        }
        vm.check_board(BOOT_MARKERS, &["System shutting down", POWER_OFF]);
        vm.check(&[wanted], &[]);
        let log = vm.log();
        assert_eq!(told(&log), answers, "in boot {boot}");
        assert!(boot > 3 || !log.contains(tried), "WPA2 was tried in boot {boot}");
        assert_eq!(log.contains(joined), ![0, 2].contains(&boot), "in boot {boot}");
        assert_no_password(&log);
    }
}

/// The access points that don't answer are tried once more if the user chose their network, after another look: the
/// right one is slow here. The impostor, which refused the password, gets nothing more to test it on. On a busy
/// machine any can be slow again, so the app asks until it is in; but what the first time shows counts.
#[test]
#[ignore = "boots a VM with radios; run with `just smoke_wifi`"]
fn wifi_waits_for_a_slow_access_point() {
    for (boot, word) in ["", "wpa=3"].into_iter().enumerate() {
        let words = format!("rdinit=/apps/granted qd.user-test=granted:slow slow=1 {word}");
        let mut vm = boot_two_apps(&format!("wifi_waits_for_a_slow_access_point_{boot}"), &words, &[]);
        let (joined, not_joined) = ("wlan0: joined a known network", "wlan0: a known network is not joined: ");
        let is_in = |log: &str| log.lines().any(|line| line.contains("granted: got: reply ") && line.ends_with(": Ok"));
        if vm.booted() {
            vm.wait_until(Duration::from_secs(120), is_in);
            vm.end("ctrl-alt-delete");
        }
        vm.check_board(BOOT_MARKERS, &["System shutting down", POWER_OFF]);
        vm.check(&[joined], &[]);
        let log = vm.log();
        assert!(is_in(&log), "the app wasn't told");
        let (first, _) = log.split_once("granted: got: reply 3: ").unwrap();
        let tries: Vec<_> = first.lines().filter(|line| line.contains(joined) || line.contains(not_joined)).collect();
        // Both once, in any order, then again those that were silent, or up to the one that lets us in.
        let (once, again) = tries.split_at_checked(2).expect("both are heard");
        let silent = once.iter().filter(|line| line.ends_with("the access point does not answer")).count();
        let least = if again.last().is_some_and(|line| line.contains(joined)) { 1 } else { silent };
        assert!(silent > 0 && (least..=silent).contains(&again.len()), "{tries:?}");
        // The kernel has forgotten a silent one until the next look.
        assert!(!again.iter().any(|line| line.contains("os error")), "asked without a look: {tries:?}");
        assert_no_password(&log);
    }
}

/// The log has neither the network's password nor the first bytes of the key made of it.
fn assert_no_password(log: &str) {
    for secret in [&b"only for tests"[..], &[0xfc, 0xdf, 0x92, 0x70, 0xe7, 0xa2, 0x81, 0xc5]] {
        let (hex, list) = (|byte: &u8| format!("{byte:02x}"), |byte: &u8| byte.to_string());
        let shown = [
            String::from_utf8_lossy(secret).into_owned(),
            secret.iter().map(hex).collect(),
            secret.iter().map(hex).collect::<Vec<_>>().join(" "),
            secret.iter().map(hex).collect::<Vec<_>>().join(", "),
            secret.iter().map(list).collect::<Vec<_>>().join(", "),
        ];
        assert!(shown.iter().all(|shown| !log.to_lowercase().contains(shown)), "the log has {secret:?}");
    }
}

/// An app with the grant `wifi` lists the networks, joins one and forgets it, at the same access
/// points. Why it isn't joined is told, and a wrong password is not kept. A list that is asked for
/// just before is made all the same, and so is what is asked for just after.
#[test]
#[ignore = "boots a VM with radios; run with `just smoke_wifi`"]
fn wifi_is_chosen_and_forgotten() {
    let words = "rdinit=/apps/granted qd.user-test=granted:wifi";
    let mut vm = boot_two_apps("wifi_is_chosen_and_forgotten", words, &[]);
    let listed = |known| format!("networks: \"qdos-test\" Wpa2, strength Some(4), known {known}, joined {known}");
    let answers = [
        "Wifi(NoPassword)",
        "Wifi(NotHeard)",
        "Wifi(WrongPassword)",
        &listed(false),
        "Ok",
        &listed(true),
        // Asked for at once: a list, to forget it, and to join one that isn't there.
        &listed(false),
        "Ok",
        "Wifi(NotHeard)",
        &listed(false),
    ];
    // The first ones are lists, until the network is heard.
    let told = |log: &str| {
        replies(log).skip_while(|reply| !reply.starts_with("Wifi")).map(String::from).collect::<Vec<_>>()
    };
    let gone = "granted: got: disconnected wlan0";
    if vm.booted() {
        vm.wait_until(Duration::from_secs(90), |log| told(log).len() == answers.len() && log.contains(gone));
        vm.end("ctrl-alt-delete");
    }
    vm.check_board(BOOT_MARKERS, &["System shutting down", POWER_OFF]);
    vm.check(&["granted: got: connected wlan0", gone], &[]);
    let log = vm.log();
    assert_eq!(told(&log), answers);
    assert_no_password(&log);
}

const ADDRESS: [u8; 4] = [10, 0, 2, 15];

/// A request that the DHCP server got: its type, the address that it comes from, the one
/// it says its sender holds, and whether it asks for one in an option.
struct Request {
    at: Instant,
    kind: u8,
    source: [u8; 4],
    held: [u8; 4],
    asks: bool,
}

/// Serves DHCP on the Ethernet frames sent to the socket `path`, from 10.0.2.2, and tells
/// each request. It leaves the first four DISCOVERs unanswered, and every renewal but the first.
/// It is the name server and the time server too.
fn dhcp_server(path: &Path) -> mpsc::Receiver<Request> {
    let socket = UnixDatagram::bind(path).unwrap();
    let (tx, rx) = mpsc::channel();
    let answer = move || {
        let (mut frame, mut discovers, mut renewals, mut times) = ([0; 2048], 0, 0, 0);
        loop {
            let (len, from) = socket.recv_from(&mut frame).unwrap();
            if let Some(reply) = tell_the_time(&frame[..len], &mut times) {
                _ = socket.send_to_addr(&reply, &from);
                continue;
            }
            // Ethernet, IPv4 without options, UDP to the server's port, then the message.
            let Some((head, message)) = frame[..len].split_first_chunk::<42>() else { continue };
            if head[12..14] != [8, 0] || head[23] != 17 || head[36..38] != [0, 67] {
                continue;
            }
            let options = &message[240..];
            let (source, held) = (head[26..30].try_into().unwrap(), message[12..16].try_into().unwrap());
            // Our client's first option is the type; the requested address is its second.
            let request = Request { at: Instant::now(), kind: options[2], source, held, asks: options[3] == 50 };
            let answered = match (request.kind, held == ADDRESS) {
                (1, _) => {
                    discovers += 1;
                    discovers > 4
                }
                (_, true) => {
                    renewals += 1;
                    renewals == 1
                }
                _ => true,
            };
            let kind = if request.kind == 1 { 2 } else { 5 };
            if tx.send(request).is_err() {
                return;
            }
            if !answered {
                continue;
            }
            let mut reply = message[..240].to_vec();
            reply[0] = 2;
            reply[16..20].copy_from_slice(&ADDRESS);
            let (lease, router) = if renewals > 1 { (3600u32, [10, 0, 9, 9]) } else { (6, [10, 0, 2, 2]) };
            reply.extend([53, 1, kind, 54, 4, 10, 0, 2, 2, 51, 4]);
            reply.extend(lease.to_be_bytes());
            reply.extend([1, 4, 255, 255, 255, 0, 3, 4]);
            reply.extend(router);
            reply.extend([6, 4, 10, 0, 2, 3, 255]);
            let ethernet = PacketBuilder::ethernet2([2, 0, 0, 0, 0, 2], [255; 6]);
            let packet = ethernet.ipv4([10, 0, 2, 2], [255; 4], 64).udp(67, 68);
            let mut frame = vec![];
            packet.write(&mut frame, &reply).unwrap();
            // Fails once QEMU has ended.
            _ = socket.send_to_addr(&frame, &from);
        }
    };
    std::thread::spawn(answer);
    rx
}

/// The frame that answers `frame`, if that asks for the MAC address of 10.0.2.2 or 10.0.2.3,
/// for the address of any name, which is 10.0.2.2, or for the time. That is in 2001 the first
/// of the `times`, and in 2036 then.
fn tell_the_time(frame: &[u8], times: &mut u32) -> Option<Vec<u8>> {
    const SERVER: [u8; 6] = [2, 0, 0, 0, 0, 2];
    let (head, message) = frame.split_first_chunk::<42>()?;
    let client: [u8; 6] = head[6..12].try_into().unwrap();
    if head[12..14] == [8, 6] && head[38..41] == [10, 0, 2] && [2, 3].contains(&head[41]) {
        return Some([&client, &SERVER, &head[12..20], &[0, 2], &SERVER, &head[38..42], &head[22..32]].concat());
    }
    if head[12..14] != [8, 0] || head[23] != 17 {
        return None;
    }
    let port = |at: usize| u16::from_be_bytes([head[at], head[at + 1]]);
    let reply = match port(36) {
        53 => {
            let record = [0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 10, 0, 2, 2];
            [&message[..2], &[0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0], &message[12..], &record].concat()
        }
        123 => {
            *times += 1;
            // 1,000,000,000 and 2,100,000,000 seconds after 1970.
            let seconds: u32 = if *times == 1 { 3_208_988_800 } else { 14_021_504 };
            [&[0x24, 2][..], &[0; 22], &message[40..48], &[0; 8], &seconds.to_be_bytes(), &[0; 4]].concat()
        }
        _ => return None,
    };
    let (to, from) = (head[26..30].try_into().unwrap(), head[30..34].try_into().unwrap());
    let packet = PacketBuilder::ethernet2(SERVER, client).ipv4(from, to, 64).udp(port(36), port(34));
    let mut frame = vec![];
    packet.write(&mut frame, &reply).unwrap();
    Some(frame)
}

/// In the two-app image `granted` forks a child and exits once it has the state, at
/// each of its runs. The daemon starts it again after a second, afresh: the new
/// process gets its Hello, the state, and its lease and keyboard again. `other`, which has the
/// microphone, is ended each time their conduit is, though a signal stopped it, and is started
/// again, too, each time a second after its start at the soonest: that is no failure of its own.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn an_app_that_exits_is_started_again() {
    let words = "qd.user-test=granted:exit qd.user-test=other:hang";
    let mut vm = boot_two_apps("an_app_that_exits_is_started_again", words, &[]);
    let (ended, again) = ("app: App granted ended: exit code 0", "app: App granted: starting again in 1.0 s");
    let left = [
        "other: hangs",
        "app: App other lost a conduit, and may still have the microphone open",
        "app: App other ended: signal 9",
        "app: App other: starting again in ",
        " INFO app: Started app other (pid ",
        "other: hangs",
        "app: App other ended: signal 9",
        "app: App other: starting again in ",
    ];
    // A run after the first that the daemon started, as its pid shows, and that got
    // all it should, its lease and keyboard among them.
    let served = |log: &str| {
        let served = |&(pid, run): &(u32, &str)| {
            log.contains(&format!(" INFO app: Started app granted (pid {pid}, ")) && got_all(run, "granted")
        };
        runs(log, "granted").into_iter().skip(1).find(served).map(|(pid, _)| pid)
    };
    if vm.booted() {
        vm.wait_until(USER_TIMEOUT * 3, |log| served(log).is_some() && in_order(log, &left));
        vm.end("ctrl-alt-delete");
    }
    let log = vm.log();
    let first = runs(&log, "granted").first().map(|&(pid, _)| pid);
    assert!(served(&log).is_some(), "no run of app granted after the first ({first:?}) got all it should");
    assert!(in_order(&log, &left), "app other was not ended with its conduit, and started again");
    let stopped = ["System shutting down", UNMOUNT_MARKER, POWER_OFF];
    vm.check_board(BOOT_MARKERS, &[&[ended, again, " INFO app: Started app granted (pid "][..], &stopped].concat());
}

/// In the two-app image `other` exits once it has the state, at each of its runs.
/// `granted`, at the other end of their conduit, reads `other`'s name on it, then
/// the close, and once `other` runs again gets a new conduit, on which it reads its
/// name again. It is told that `other` ended and runs again, is served on, and is stopped as before.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn an_app_that_ends_gets_a_new_conduit() {
    let mut vm = boot_two_apps("an_app_that_ends_gets_a_new_conduit", "qd.user-test=other:exit", &[]);
    let read = " INFO app: granted: read: conduit other: ";
    let (name, closed) = (format!(r#"{read}"other""#), format!("{read}the other end closed"));
    // Its own name it sends after `other` may have exited.
    let opened = " INFO app: granted: got: conduit other opened; ";
    let again = [name.as_str(), &closed, opened, &name];
    let told = |log: &str| after(log, "granted: got: app other ended", "granted: got: app other running");
    if vm.booted() {
        vm.wait_until(USER_TIMEOUT * 3, |log| in_order(log, &again) && told(log));
        vm.end("ctrl-alt-delete");
    }
    assert!(told(&vm.log()), "app granted was not told that other ended and runs again");
    let ended = ["app: App other ended: exit code 0", "app: App other: starting again in 1.0 s"];
    let stopped = ["System shutting down", "app: App granted stopped", UNMOUNT_MARKER, POWER_OFF];
    vm.check_board(&[BOOT_MARKERS, &ended].concat(), &[&again[..], &stopped].concat());
}

/// The runs of the stand-in that runs as the app `app`, in their order, each its pid
/// and the lines it printed: all its runs write to one pipe, so each run's lines
/// follow its report of its pid and come before the next run's.
fn runs<'a>(log: &'a str, app: &str) -> Vec<(u32, &'a str)> {
    let pid = format!(" INFO app: {app}: pid: ");
    let runs = log.split(&pid).skip(1);
    runs.filter_map(|run| Some((run.lines().next()?.trim().parse().ok()?, run))).collect()
}

/// What the app `granted` was answered, one after the other.
fn replies(log: &str) -> impl Iterator<Item = &str> {
    log.lines().filter_map(|line| Some(line.split_once("granted: got: reply ")?.1.split_once(": ")?.1))
}

/// Boots the image of the tests' two-app distro, which `just smoke` packs into
/// `out/two-apps`, with `words` on the kernel command line.
fn boot_two_apps(test: &str, words: &str, extra: &[&str]) -> Vm {
    let out = common::root().join("out/two-apps");
    boot_two_apps_on(test, words, extra, out.join(var("QDOS_IMAGE")), true)
}

/// The same from this `disk`, a copy of that image unless it is a snapshot.
fn boot_two_apps_on(test: &str, words: &str, extra: &[&str], disk: PathBuf, snapshot: bool) -> Vm {
    let out = common::root().join("out/two-apps");
    let media = Media { initrd: out.join("initrd.cpio"), disk, snapshot };
    let cmdline = fs::read_to_string(out.join("direct.cmdline")).unwrap();
    Vm::boot_from(test, &format!("{} {words}", cmdline.trim()), &[&["-no-reboot"], extra].concat(), &media)
}

/// Each app has a folder of its own, and what it keeps there is there at its next start, after a
/// boot too. Neither gets out of it, to the other's or to the folder above both. The filesystem
/// they are on is smaller than its partition at first, as on a card larger than the image, and
/// takes all of it at the first boot.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn an_app_keeps_its_files_in_a_folder_it_cannot_leave() {
    let test = "an_app_keeps_its_files_in_a_folder_it_cannot_leave";
    // A gigabyte, so not under `/tmp`, and not left behind.
    let dir = tempfile::tempdir_in(common::root().join("target")).unwrap();
    let disk = dir.path().join("disk.img");
    fs::copy(common::root().join("out/two-apps").join(var("QDOS_IMAGE")), &disk).unwrap();
    let file = fs::File::options().read(true).write(true).open(&disk).unwrap();
    let data = gpt::partitions(&file, &[]).unwrap().into_iter().find(|partition| partition.name == "data").unwrap();
    btrfs::format(&file, data.first * 512, 300 << 20, "qdos").unwrap();
    let whole = (data.last + 1 - data.first) * 512 / 4096 * 4096 / 1_000_000;
    let grown = format!("The filesystem on /dev/vda6 takes its whole partition: {whole} MB, not 314");
    // The first boot has `other` run again and again.
    for (boot, words) in [(0, "qd.user-test=other:exit"), (1, "")] {
        let mut vm = boot_two_apps_on(&format!("{test}_{boot}"), words, &[], disk.clone(), false);
        let runs = |log: &str, app: &str| {
            let read = format!(" INFO app: {app}: read: folder: ");
            let runs = log.lines().filter_map(|line| line.split_once(&read)?.1.strip_suffix(" run(s) before"));
            runs.map(|runs| runs.parse().unwrap()).collect::<Vec<u32>>()
        };
        let wanted = 2 - boot;
        vm.wait_until(BOOT_TIMEOUT, |log| !runs(log, "granted").is_empty() && runs(log, "other").len() >= wanted);
        vm.end("ctrl-alt-delete");
        vm.check(&[], &[UNMOUNT_MARKER, POWER_OFF]);
        let log = vm.log();
        assert_eq!([log.contains(&grown), log.contains("takes its whole partition")], [boot == 0; 2]);
        assert_eq!(runs(&log, "granted"), [boot as u32]);
        let other = runs(&log, "other");
        assert!(other.len() >= wanted && other.windows(2).all(|two| two[1] == two[0] + 1), "{other:?}");
        assert_eq!(other[0] > 0, boot > 0, "{other:?}");
        for app in ["granted", "other"] {
            for led in FOLDER_WAYS {
                let line = format!(" INFO app: {app}: read: folder: {led}");
                assert!(log.lines().any(|got| got.ends_with(&line)), "app {app} did not report {led:?}");
            }
        }
    }
}

/// Where each way out of its folder leads the stand-in: `..` stays at the top of the folder's own
/// mount, where there is no other app's folder, and a path or a symlink ends at the closed folder
/// above them all.
const FOLDER_WAYS: [&str; 10] = [
    "nosuid, nodev and noexec: true",
    "..: the folder itself",
    "sub/../..: the folder itself",
    "up: the folder itself",
    "../granted: No such file or directory (os error 2)",
    "../other: No such file or directory (os error 2)",
    "up/other: No such file or directory (os error 2)",
    "across: Permission denied (os error 13)",
    "/qdos/kept: Permission denied (os error 13)",
    "/qdos/kept/other: Permission denied (os error 13)",
];

/// Booted without `qd.root`: the image's label alone mounts nothing, and a
/// failure has nowhere to keep its log.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_failure_without_a_root_keeps_no_log() {
    let test = "a_failure_without_a_root_keeps_no_log";
    let mut vm = Vm::boot_from(test, "sysrq_always_enabled", &["-no-reboot"], &Media::packed());
    vm.wait_until(BOOT_TIMEOUT, |log| ["System ready", "ready: keyboard"].iter().all(|m| log.contains(m)));
    vm.end("alt-sysrq-i");
    let ending = [KILLED, "supervisor: failure log: no root to keep it", FAILED_POWER_OFF];
    vm.check_board(&["No qd.root on the kernel command line: no root is mounted"], &ending);
}

/// The kernel kills every process but init, with no hook in the daemon.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_killed_system_process_powers_off() {
    // Overrides the daemon's restriction of sysrq.
    let mut vm = Vm::boot("a_killed_system_process_powers_off", "sysrq_always_enabled");
    if vm.booted() {
        vm.end("alt-sysrq-i");
    }
    vm.check_board(BOOT_MARKERS, &[KILLED, "supervisor: failure log: kept (", UNMOUNT_MARKER, FAILED_POWER_OFF]);
}

/// As above in a trial the boot script consumed (`qd.trial`): the supervisor
/// restarts at once, through the kernel's emergency restart with the watchdog armed
/// at its shortest timeout. QEMU runs without `-no-reboot`, so the machine boots
/// again; that boot does not report a watchdog reset, and is stopped with
/// ctrl-alt-del.
#[test]
#[ignore = "boots a VM twice; run with `just smoke`"]
fn a_failed_trial_restarts_with_the_watchdog_armed() {
    let words = format!("{} qd.trial sysrq_always_enabled", var("QDOS_CMDLINE"));
    let mut vm = Vm::boot_from("a_failed_trial_restarts_with_the_watchdog_armed", &words, &[], &Media::packed());
    let mut again = false;
    if vm.booted() {
        vm.monitor("sendkey alt-sysrq-i");
        again = vm.booted_again(FAILURE_RESTART);
        if again {
            vm.end("ctrl-alt-delete");
        }
    }
    let armed = board(&var("QDOS_BOARD")).watchdog.map(|_| "supervisor: watchdog armed for the restart: 1 s");
    let first = [KILLED, UNMOUNT_MARKER, FAILURE_RESTART];
    let ending = [&first[..], armed.as_slice(), &[EMERGENCY_RESTART, "System ready", POWER_OFF]];
    vm.check_board(BOOT_MARKERS, &ending.concat());
    let log = vm.log();
    assert!(again, "the second boot lacks a boot marker");
    assert!(!log.contains(WATCHDOG_RESET), "a restart was reported as a watchdog reset");
    assert!(!log.contains(KERNEL_RESTART), "the restart went through reboot(2)");
}

/// The OOM killer kills one process, the largest: the system process, as PID 1 is
/// exempt. The app is left, its working directory in /qdos, and would
/// keep the root busy: the supervisor kills it before it unmounts.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn what_the_system_leaves_is_killed() {
    let mut vm = Vm::boot("what_the_system_leaves_is_killed", "sysrq_always_enabled");
    if vm.booted() {
        vm.wait_until(USER_TIMEOUT, |log| log.contains(USER_READY));
        vm.end("alt-sysrq-f");
    }
    let ending = [KILLED, "supervisor: reaped what was left: 1 process(es)", UNMOUNT_MARKER, FAILED_POWER_OFF];
    vm.check_board(&[BOOT_MARKERS, &[USER_READY]].concat(), &ending);
}

/// The stand-in forks a child, then sends a second Hello: the daemon kills both and
/// starts it again, and the system runs on and stops cleanly.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn an_app_that_breaks_the_protocol_is_killed() {
    let ended = ["app: App test sent a second Hello", "App test ended: signal 9", AGAIN];
    app_ends("an_app_that_breaks_the_protocol_is_killed", "second-hello", &ended, AGAIN_IN_2);
}

/// The stand-in forks a child, then exits once it has the state: the daemon kills
/// the child and starts it again, and the system runs on and stops cleanly.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn an_app_that_exits_leaves_the_system_running() {
    let ended = ["app: App test ended: exit code 0", AGAIN];
    app_ends("an_app_that_exits_leaves_the_system_running", "exit", &ended, AGAIN_IN_2);
}

/// The stand-in forks a child, then exits a second after it has the state, asking to be
/// started afresh: that is no failure, and the daemon kills the child and starts it
/// again at once, as soon as the child is gone.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn an_app_that_asks_is_started_afresh() {
    let again = "app: App test: starting again in 0.0 s";
    let ended = ["app: App test asked to be started afresh", again];
    app_ends("an_app_that_asks_is_started_afresh", "restart", &ended, again);
}

/// The stand-in forks a child, then fills memory: past its cgroup's limit the
/// kernel kills it, the daemon says why and starts it again, and the system runs on
/// and stops cleanly.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn an_app_that_runs_out_of_memory_is_killed() {
    let oom = "App test was killed for want of memory: it reached its memory limit";
    let ended = ["App test ended: signal 9", oom, AGAIN];
    app_ends("an_app_that_runs_out_of_memory_is_killed", "oom", &ended, AGAIN_IN_2);
}

/// The daemon's line once the stand-in ended for the first time: it is started
/// again, and does the same at each run.
const AGAIN: &str = "app: App test: starting again in 1.0 s";
/// And its line once it ended again, unless it asked: the wait doubled.
const AGAIN_IN_2: &str = "app: App test: starting again in 2.0 s";

/// Boots with `qd.user-test={word}` and requires the daemon's lines `ended`, in
/// order, then its second start of the stand-in, which does the same and ends with
/// the daemon's line `again`, and the supervisor's reap of both runs' children before the
/// system stops on ctrl-alt-del, and nothing left at the stop, unless that met a third run: it
/// does if it came 2 s after, and nearly always if the stand-in is started again at once.
/// Each start had a new cgroup. The reap is not ordered against the daemon's lines:
/// an OOM kill takes the child with the stand-in, and one that is killed takes a while to
/// be gone. Of the stand-in only the child's pid, printed before its end: what it prints
/// after races its kill.
fn app_ends(test: &str, word: &str, ended: &[&str], again: &str) {
    let mut vm = Vm::boot(test, &format!("qd.user-test={word}"));
    let started_again = " INFO app: Started app test (pid ";
    // The first two runs', reaped by the supervisor, their parent once the stand-in is gone.
    let reaped = |log: &str| {
        let children = Vec::from_iter(children_reaped(log).take(2));
        children.len() == 2 && children.iter().all(|line| log.contains(line))
    };
    let mut before_stop = String::new();
    if vm.booted() {
        let ended_again = |log: &str| ended.last().is_some_and(|last| after(log, last, again));
        vm.wait_until(USER_TIMEOUT * 2, |log| ended_again(log) && reaped(log));
        before_stop = vm.log();
        vm.end("ctrl-alt-delete");
    }
    let stopped = ["System shutting down", UNMOUNT_MARKER, POWER_OFF];
    vm.check_board(BOOT_MARKERS, &[ended, &[started_again, again], &stopped].concat());
    let log = vm.log();
    let children = Vec::from_iter(children_reaped(&log));
    assert!(reaped(&before_stop), "the stand-in's children ({children:?}) were not killed before the stop");
    let third = log.matches(started_again).count() > 2;
    assert!(third || !log.contains("reaped what was left"), "a process was left at the stop");
    assert!(!log.contains("last cgroup cannot be removed"), "a start found its last cgroup in use");
}

/// The supervisor's line for the child of each run of the stand-in, from the pid that run printed.
fn children_reaped(log: &str) -> impl Iterator<Item = String> {
    let pids = log.lines().filter_map(|line| line.split_once(" INFO app: test: child: ")?.1.parse::<u32>().ok());
    pids.map(|pid| format!("supervisor: reaped child {pid} ("))
}

/// The stand-in ignores SIGTERM: the stop kills it, and ends cleanly. Booted
/// without the kernel's process and memory controllers: its cgroup then has no
/// limits, which the daemon warns of, and serves all the same.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn an_app_that_ignores_the_stop_is_killed() {
    let unlimited = [
        " WARN hw: No limit on the apps' processes",
        " WARN hw: No limit on the apps' memory",
        " INFO app: test: cgroup: 0::/apps/test",
    ];
    let test = "an_app_that_ignores_the_stop_is_killed";
    // It ignores the signal before it says it is connected.
    let ready = format!(" INFO app: test: connected: version {}", qdos::VERSION);
    killed_at_the_stop(test, "cgroup_disable=pids,memory qd.user-test=ignore-term", &ready, &unlimited);
}

/// The stand-in writes to its stderr without pause and ignores SIGTERM: the stop
/// still kills it and ends cleanly. Without the daemon's limit on its log the x86
/// VM stops hearing its keyboard, ctrl-alt-del included.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn an_app_that_floods_the_log_is_stopped() {
    let test = "an_app_that_floods_the_log_is_stopped";
    killed_at_the_stop(test, "qd.user-test=flood", " INFO app: test: xxxxxxxx", &[]);
}

/// Boots with `words` and stops the system a second after the log holds `ready`:
/// the stop kills the stand-in, and ends cleanly.
fn killed_at_the_stop(test: &str, words: &str, ready: &str, markers: &[&str]) {
    let mut vm = Vm::boot(test, words);
    if vm.booted() {
        vm.wait_until(USER_TIMEOUT, |log| log.contains(ready));
        vm.wait_until(Duration::from_secs(1), |_| false);
        vm.end("ctrl-alt-delete");
    }
    let ending = ["System shutting down", "app: App test stopped: signal 9", UNMOUNT_MARKER, POWER_OFF];
    vm.check_board(&[BOOT_MARKERS, markers].concat(), &ending);
}

/// As above, once the system process has run past the supervisor's 30 s: the
/// failure reboots, which ends QEMU since it runs with `-no-reboot`. The only test
/// that outlives the watchdog's timeout, so the only guard on its feeding.
#[test]
#[ignore = "boots a VM for over 30 s; run with `just smoke_slow`"]
fn a_late_failure_reboots() {
    let mut vm = Vm::boot("a_late_failure_reboots", "sysrq_always_enabled");
    if vm.booted() {
        // The system process started before the boot markers appeared.
        sleep(Duration::from_secs(31));
        // A watchdog left unfed has reset the machine: the check shows where.
        if !vm.exited() {
            vm.end("alt-sysrq-i");
        }
    }
    vm.check_board(BOOT_MARKERS, &[KILLED, "supervisor: failure log: kept (", UNMOUNT_MARKER, FAILURE_RESTART]);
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
    let words = format!("{} panic=0 sysrq_always_enabled", var("QDOS_CMDLINE"));
    let mut vm = Vm::boot_from("a_dead_kernel_is_reset", &words, &[], &Media::packed());
    vm.wait_until(BOOT_TIMEOUT, |log| log.contains(marker) && log.contains("System ready"));
    // Even with no marker, so that a missing watchdog shows as a hang. Then the
    // timeout, the reset and a whole boot.
    vm.monitor("sendkey alt-sysrq-c");
    if vm.booted_again(KERNEL_PANIC) {
        vm.end("ctrl-alt-delete");
    }
    // The panic ends the first boot.
    let log = vm.log();
    let (first, second) = log.split_once(KERNEL_PANIC).unwrap_or((&log, ""));
    let reported = (first.contains(marker), second.contains(marker), second.matches(WATCHDOG_RESET).count());
    vm.check(&[], &[KERNEL_PANIC, POWER_OFF]);
    assert!(
        reported == (true, true, 1) && !first.contains(WATCHDOG_RESET),
        "each boot logs the watchdog, and only the second its reset, once: (first, second, resets) = {reported:?}",
    );
}

/// For the companion to say what it heard, once the boot markers are in.
const COMPANION_TIMEOUT: Duration = Duration::from_secs(5);
const COMPANION_STARTED: &str = " INFO companion: Started the companion on hvc0 (pid ";
const COMPANION_UP: &str = " INFO companion: Companion up";
const COMPANION_SILENT: &str = " WARN companion: Companion silent";
/// The MCU's hello as the daemon logs it: the first four bytes of its identity.
const COMPANION_HELLO: &str = " INFO companion: Companion: hello version 1, identity 5a5a5a5a";
const COMPANION_ENDED: &str = "Companion ended";
/// How the stop ends it.
const COMPANION_STOP: &[&str] = &["System shutting down", " INFO companion: Companion stopped: signal 9"];

/// The companion runs as a user of its own, with no capabilities, as the kernel
/// says: not root, and not an app, which can see its pid in its cgroup
/// but cannot kill it. The MCU says hello, the companion answers, and the daemon
/// logs the hello and the link up. Boot text and bytes at random on the line
/// change nothing: the companion still hears the MCU, and the MCU it. At no time
/// does the MCU read its own frames back, or anything but whole frames.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn the_companion_runs_as_its_own_user_and_holds_the_link() {
    let test = "the_companion_runs_as_its_own_user_and_holds_the_link";
    let (mut vm, mcu, _socket) = boot_with_mcu(test, "qd.user-test=companion", true, &Media::packed());
    let tried = " INFO app: test: kill companion ";
    let (mut after_noise, mut heard, mut through) = (String::new(), false, false);
    if vm.booted() {
        vm.wait_until(COMPANION_TIMEOUT, |log| log.contains(COMPANION_UP) && log.contains(tried));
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
        vm.end("ctrl-alt-delete");
    }
    // First: with an echo nothing else holds.
    mcu.check_clean();
    assert!(through, "the SBC's hellos stopped with the noise");
    assert!(heard, "the SBC's last hello did not hear the MCU");
    for line in [COMPANION_SILENT, "Companion down", "Companion: hello"] {
        assert!(!after_noise.contains(line), "after the noise: {line}");
    }
    let log = vm.log();
    assert!(!log.contains(COMPANION_ENDED), "the companion ended");
    let pid = log.split_once(COMPANION_STARTED).and_then(|(_, rest)| rest.split_once(", ")).map_or("none", |p| p.0);
    let started = format!("{COMPANION_STARTED}{pid}, uid 999 999 999 999, capabilities 0000000000000000)");
    // The stand-in tries as soon as the companion is there, which can be before the link is up.
    let denied = format!("{tried}{pid}: Operation not permitted (os error 1)");
    let ending = [&[&*started, COMPANION_HELLO, COMPANION_UP], COMPANION_STOP].concat();
    vm.check_board(&[BOOT_MARKERS, &[&denied]].concat(), &ending);
}

/// The MCU's console is plugged in once the system is up: the daemon learns of its
/// tty from the kernel then, and starts the companion on it. Then the MCU stops:
/// the daemon logs it silent. It starts again under a new session id: its hello is
/// logged again, and the link is up again.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_console_plugged_in_later_gets_the_companion_which_notices_a_silent_mcu() {
    let test = "a_console_plugged_in_later_gets_the_companion_which_notices_a_silent_mcu";
    let (mut vm, mcu, _socket) = boot_with_mcu(test, "", false, &Media::packed());
    let mut before = String::new();
    if vm.booted() {
        before = vm.log();
        vm.monitor("device_add virtconsole,chardev=mcu,id=mcu");
        vm.wait_until(COMPANION_TIMEOUT, |log| log.contains(COMPANION_UP));
        mcu.speak(false);
        vm.wait_until(COMPANION_TIMEOUT, |log| log.contains(COMPANION_SILENT));
        mcu.restart();
        mcu.speak(true);
        vm.wait_until(COMPANION_TIMEOUT, |log| after(log, COMPANION_SILENT, COMPANION_UP));
        vm.end("ctrl-alt-delete");
    }
    assert!(!before.contains("companion:"), "the companion before its console");
    // On aarch64 the tty's uevent can come before its port opens: a first start
    // then fails with ENODEV, and the next, a second later, holds.
    let up = [COMPANION_STARTED, COMPANION_HELLO, COMPANION_UP, COMPANION_SILENT, COMPANION_HELLO, COMPANION_UP];
    vm.check_board(BOOT_MARKERS, &[&up[..], COMPANION_STOP].concat());
    assert!(!after(&vm.log(), COMPANION_UP, COMPANION_ENDED), "the companion ended");
    mcu.check_clean();
}

/// The MCU's console leaves, which hangs up the companion's tty: it ends, and the
/// daemon logs it and runs on. While the console is gone the companion's start
/// fails, and once it is back the companion is started again and the link is up.
#[test]
#[ignore = "boots a VM; run with `just smoke`"]
fn a_companion_that_ends_is_started_again() {
    let (mut vm, mcu, _socket) = boot_with_mcu("a_companion_that_ends_is_started_again", "", true, &Media::packed());
    let ended = " WARN companion: Companion ended: exit code 1";
    let failed = " WARN companion: Companion did not start on hvc0";
    if vm.booted() {
        vm.wait_until(COMPANION_TIMEOUT, |log| log.contains(COMPANION_UP));
        vm.monitor("device_del mcu");
        vm.wait_until(COMPANION_TIMEOUT, |log| log.contains(failed));
        vm.monitor("device_add virtconsole,chardev=mcu,id=mcu");
        // The backoff, at most 4 s by then, and the link.
        vm.wait_until(COMPANION_TIMEOUT * 2, |log| after(log, failed, COMPANION_UP));
        vm.end("ctrl-alt-delete");
    }
    let again = " INFO companion: Companion: starting again in ";
    let ending = [COMPANION_UP, ended, again, failed, again, COMPANION_STARTED, COMPANION_HELLO, COMPANION_UP];
    vm.check_board(BOOT_MARKERS, &[&ending[..], COMPANION_STOP].concat());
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
    for boot in 1..=2 {
        let (mut vm, mcu, _socket) = boot_with_mcu(&format!("{test}/{boot}"), "", true, &media);
        if vm.booted() {
            vm.wait_until(COMPANION_TIMEOUT * 2, |log| after(log, &used, COMPANION_UP));
            // Past the daemon's bound on the MCU's hello after a flash failed, 10 s:
            // nothing more is tried.
            sleep(Duration::from_secs(11));
            vm.end("ctrl-alt-delete");
        }
        let log = vm.log();
        let counts = (log.matches(FLASHING).count(), log.matches(FLASH_FAILED).count(), log.matches(&used).count());
        let (tried_1, tried_2) = (tried(1), tried(2));
        let (ending, expected) = match boot {
            1 => (vec![&*carried, &tried_1, FLASH_FAILED, &tried_2, FLASH_FAILED, &used, COMPANION_UP], (2, 2, 1)),
            _ => (vec![&*carried, &used, COMPANION_UP], (0, 0, 1)),
        };
        vm.check_board(BOOT_MARKERS, &[&ending[..], COMPANION_STOP].concat());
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

/// Boots `media` with `words` and a virtio serial device whose port for the MCU, if
/// `console`, is a console, `hvc0` in the VM; its other end is a socket QEMU serves
/// in the directory returned, with the MCU on it. Without `console`, the test plugs
/// it in as `device_add virtconsole,chardev=mcu,id=mcu`.
fn boot_with_mcu(test: &str, words: &str, console: bool, media: &Media) -> (Vm, Mcu, tempfile::TempDir) {
    // A socket's path is short: not under `target/`.
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("mcu");
    let chardev = format!("socket,id=mcu,path={},server=on,wait=off", socket.display());
    let mut args = vec!["-no-reboot", "-device", "virtio-serial-pci", "-chardev", &chardev];
    if console {
        args.extend(["-device", "virtconsole,chardev=mcu,id=mcu"]);
    }
    let vm = Vm::boot_from(test, &format!("{} {words}", var("QDOS_CMDLINE")), &args, media);
    (vm, Mcu::connect(&socket), dir)
}

/// Requires the report of the stand-in that runs as the app `app`, in `groups`,
/// line by line, as `USER_REPORT` has it.
fn check_user_report(log: &str, app: &str, groups: &str) {
    let id = Name::try_from(app.to_string()).unwrap().id();
    // A kernel line that cuts into one makes it match nothing.
    let prefix = format!(" INFO app: {app}: ");
    let report: Vec<_> = log
        .lines()
        .filter_map(|line| Some(line.split_once(&prefix)?.1))
        .filter(|line| !line.starts_with("got: ") && !line.starts_with("read: "))
        .collect();
    let pid = report.iter().find_map(|line| line.strip_prefix("pid: ")).unwrap_or("none");
    let fill = |line: &&str| {
        let line = line.replace("{app}", app).replace("{id}", &id.to_string()).replace("{groups}", groups);
        line.replace("{pid}", pid).replace("{version}", &qdos::VERSION.to_string())
    };
    let expected: Vec<_> = USER_REPORT.iter().map(fill).collect();
    let same = report.len() == expected.len() && report.iter().zip(&expected).all(|(line, e)| matches(e, line));
    assert!(same, "app {app} reported\n{}\ninstead of\n{}", report.join("\n"), expected.join("\n"));
}

/// The messages the stand-in that runs as the app `app` received, in short.
fn received<'a>(log: &'a str, app: &str) -> Vec<&'a str> {
    let got = format!(" INFO app: {app}: got: ");
    log.lines().filter_map(|line| Some(line.split_once(&got)?.1)).collect()
}

/// The messages that reach every app, whatever it was granted.
fn received_by_all() -> [&'static str; 3] {
    // The tests wait for DHCP before they stop the system.
    ["system ready", "root vda6 at /qdos", "connected eth0"]
}

/// Whether `line`, a message received, is one that reaches every app: those all
/// must receive, the stop, how the apps run, and the interfaces, which come or not
/// as the boot goes.
fn reaches_all(line: &str) -> bool {
    received_by_all().contains(&line)
        || line == "system stopping"
        || ["interface ", "app "].iter().any(|kind| line.starts_with(kind))
}

/// What the stand-in that runs as the app `app`, granted the display and input,
/// must have received by the time it is stopped, in any order: the state as of
/// its Hello comes in the order of the daemon's keys, and the events after it as
/// they happen. Left out: the interfaces, which come before the Hello or after it,
/// depending on the boot, and the input devices other than the keyboard, which
/// differ between boards.
fn missing_received(log: &str, app: &str) -> Vec<String> {
    let keyboard = board(&var("QDOS_BOARD")).keyboard;
    let own = [
        // Started before it said Hello.
        format!("app {app} running"),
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
    ];
    let got = received(log, app);
    let all = received_by_all().map(String::from);
    all.into_iter().chain(own).filter(|e| !got.iter().any(|line| matches(e, line))).collect()
}

/// Whether the stand-in that runs as the app `app` received all it must.
fn got_all(log: &str, app: &str) -> bool {
    missing_received(log, app).is_empty()
}

/// What the stand-in reads from the keyboard's descriptor as `a` is pressed.
const KEY_A: &str = "key 30 pressed";

/// The stand-in's line for `what` it read from the keyboard's descriptor, under the
/// id it was told last.
fn read_line(log: &str, what: &str) -> String {
    let added = format!(" added: keyboard {:?};", board(&var("QDOS_BOARD")).keyboard);
    let ids = log.lines().filter_map(|line| line.split_once(GOT)?.1.strip_prefix("input ")?.split_once(&added));
    format!("{READ}input {}: {what}", ids.last().map_or("none", |(id, _)| id))
}

/// Whether `log` holds `then` after its first `mark`.
fn after(log: &str, mark: &str, then: &str) -> bool {
    log.split_once(mark).is_some_and(|(_, rest)| rest.contains(then))
}

/// Whether `log` holds `marks` in their order.
fn in_order(log: &str, marks: &[&str]) -> bool {
    marks.iter().try_fold(log, |rest, mark| rest.split_once(mark).map(|(_, after)| after)).is_some()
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
        "qemu-x86" | "qemu-x86-wifi" => Board {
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
    /// Boots the board's image with `words` after the arguments the boot script
    /// would add. A reset or a kernel panic ends QEMU.
    fn boot(test: &str, words: &str) -> Vm {
        Vm::boot_from(test, &format!("{} {words}", var("QDOS_CMDLINE")), &["-no-reboot"], &Media::packed())
    }

    /// Boots `media` with `panic=-1` and `cmdline` added to the kernel command line,
    /// and `extra` arguments for QEMU, which may have a `-netdev` with the id `net0`. Without
    /// one, it gets an address and reaches nobody.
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
            .args(if extra.contains(&"-netdev") { &[][..] } else { &["-netdev", "user,id=net0,restrict=on"] })
            .args(["-device", "virtio-net-pci,netdev=net0"])
            .args(extra)
            .arg("-append")
            // `quiet`, as the boards have it: the kernel's lines would cut into ours.
            .arg(format!("console={} quiet panic=-1 {cmdline}", board.console));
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

    /// As `booted`, for a second boot, after `end` in the log.
    fn booted_again(&mut self, end: &str) -> bool {
        let ready = |log: &str| BOOT_MARKERS.iter().all(|m| after(log, end, m));
        self.wait_until(BOOT_TIMEOUT, ready);
        ready(&self.log()) && !self.exited()
    }
}
