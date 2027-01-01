//! Stands in for an app in development images: reports on stderr, one
//! fact per line, what it was given and what it can reach, then each message its
//! connection brings and what the devices and leases it was given allow, and
//! stays in `/qdos` until it is killed. The smoke tests read all of it from the
//! serial console. With `qd.user-test=second-hello`, `=exit`, `=restart` or `=oom`
//! on the kernel command line it forks a child that only waits, then breaks the
//! protocol, exits once it has the state, exits a second later asking to be started afresh
//! (`qdos::RESTART`), or fills memory until it is killed; each run that
//! the daemon starts again does the same. With `=hang` it stops itself, by a
//! signal, once it has the state. With `=ignore-term` it ignores SIGTERM, which leaves the
//! stop its kill; with `=flood` it does so too, and writes to its stderr without pause;
//! with `=companion` it tries to kill the companion process; with `=unready` it never says it is ready.
//! `qd.user-test=<app>:<word>` is for the app `<app>` alone. On each conduit it is
//! given it sends its app's name, and prints each name the app at the other end
//! sends. Once an interface is connected, or is not any more, it prints what it reaches of
//! the network. Given a folder, it tries to get out of it, and counts its runs there.
//!
//! As the kernel's first program, with `rdinit=/apps/<app>`, it is no app: see [`first`].

use std::{
    collections::BTreeMap,
    fmt::Display,
    fs,
    io::{BufRead, BufReader, Lines},
    iter,
    net::{Ipv6Addr, SocketAddrV6, TcpStream},
    ops::ControlFlow,
    os::{
        fd::{AsFd, AsRawFd, FromRawFd, OwnedFd},
        unix::{
            fs::MetadataExt,
            net::{UnixDatagram, UnixStream},
            process::CommandExt,
        },
    },
    process::{Child, ChildStderr, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use qdos::{
    CONNECTION_FD, Event, FromUser, Reply, Request, System, Update, VERSION, apps, battery,
    conduits::{self, Conduit, Message, TrySend},
    display, glasses, input, network, sound, storage, system, wifi,
};
use rustix::{
    event::{PollFd, PollFlags, poll},
    fs::{Mode, OFlags, StatVfsMountFlags, fstat, fstatvfs, fsync, mkdirat, openat, renameat, symlinkat},
    net::{
        AddressFamily, RecvFlags, SendFlags, SocketAddrUnix, SocketType,
        addr::{SocketAddrArg, SocketAddrLen, SocketAddrOpaque},
        connect, ipproto, listen,
        netdevice::name_to_index, netlink, recv, send, sendto, socket, sockopt::set_ipv6_unicast_hops,
    },
    process::{Pid, Signal, getpid, kill_process},
    thread::{UnshareFlags, move_into_link_name_space, unshare_unsafe},
};
use rusty_drm::{Format, ModeInfo};
use rusty_input::{Device, DeviceId, INPUT_EVENT_SIZE, KeyState, codes};
use serde::{Deserialize, Serialize};

/// What it says on a conduit to another app: its app's name.
#[derive(Serialize, Deserialize)]
struct Greeting(String);

impl Message for Greeting {
    /// A name's length in one byte, and the name.
    const MAX_LEN: usize = 1 + apps::MAX_NAME;
}

/// A conduit to another app.
type Greetings = Conduit<Greeting, Greeting>;

fn main() {
    if rustix::process::getpid().is_init() {
        eprintln!("first: {}", first());
        return;
    }
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    for key in ["Uid", "Gid", "Groups", "CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb", "NoNewPrivs"] {
        match status.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(':')) {
            Some(values) => report(key, values.split_whitespace()),
            None => eprintln!("{key}: missing"),
        }
    }
    report("env", std::env::vars_os().map(|(name, _)| name.to_string_lossy().into_owned()));
    match std::env::current_dir() {
        Ok(dir) => eprintln!("cwd: {}", dir.display()),
        Err(e) => eprintln!("cwd: {e}"),
    }
    eprintln!("pid: {}", std::process::id());
    // Read while the listing is open, so its own descriptor is among them.
    let mut fds: Vec<(u32, String)> = match fs::read_dir("/proc/self/fd") {
        Ok(dir) => dir
            .flatten()
            .filter_map(|entry| {
                let fd = entry.file_name().to_str()?.parse().ok()?;
                let target = fs::read_link(entry.path()).map_or_else(|e| e.to_string(), |t| t.display().to_string());
                Some((fd, target))
            })
            .collect(),
        Err(e) => return eprintln!("fds: {e}"),
    };
    fds.sort();
    for (fd, target) in fds {
        eprintln!("fd {fd}: {target}");
    }
    let mut pids: Vec<u32> = fs::read_dir("/proc")
        .map(|dir| dir.flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect())
        .unwrap_or_default();
    pids.sort();
    report("pids", pids);
    show("modules_disabled", "/proc/sys/kernel/modules_disabled");
    show("cgroup", "/proc/self/cgroup");
    let cgroup = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let cgroup = cgroup.trim().strip_prefix("0::").unwrap_or_default();
    for key in ["pids.max", "memory.max", "memory.oom.group"] {
        show(key, &format!("/sys/fs/cgroup{cgroup}/{key}"));
    }
    // Out of its cgroup, what it starts would outlive the daemon's kill.
    match fs::write("/sys/fs/cgroup/cgroup.procs", std::process::id().to_string()) {
        Ok(()) => eprintln!("move to the root cgroup: moved"),
        Err(e) => eprintln!("move to the root cgroup: {e}"),
    }
    // What `/proc` hides of the other processes, the cgroup tree shows.
    match fs::read_to_string("/sys/fs/cgroup/cgroup.procs") {
        Ok(pids) => eprintln!("pids in the root cgroup: {}", pids.lines().count()),
        Err(e) => eprintln!("pids in the root cgroup: {e}"),
    }
    create("/run/user-test");
    create("/user-test");

    // The root filesystem is mounted at /qdos once its disk is found.
    let dev = |path| fs::metadata(path).map(|m| m.dev()).ok();
    while dev("/qdos") == dev("/") {
        thread::sleep(Duration::from_millis(100));
    }
    create("/qdos/user-test");
    // Proof that nothing listens: the daemon once had a socket here.
    match UnixStream::connect("/run/qdos/system.sock") {
        Ok(_) => eprintln!("connect /run/qdos/system.sock: connected"),
        Err(e) => eprintln!("connect /run/qdos/system.sock: {e}"),
    }
    // Devices come only as descriptors: the nodes are root's.
    open_first("/dev/input", "event");
    open_first("/dev/dri", "card");
    if let Err(e) = std::env::set_current_dir("/qdos") {
        return eprintln!("cd /qdos: {e}");
    }
    // Last: once in one, it is root of a namespace of its own.
    // SAFETY: the process has one thread, and a new user namespace changes only
    // its credentials.
    match unsafe { unshare_unsafe(UnshareFlags::NEWUSER) } {
        Ok(()) => eprintln!("unshare user namespace: created"),
        Err(e) => eprintln!("unshare user namespace: {}", std::io::Error::from(e)),
    }
    eprintln!("inside /qdos");
    // Now that the state holds the root.
    // SAFETY: the system starts each app with its connection at CONNECTION_FD.
    match System::connect(unsafe { OwnedFd::from_raw_fd(CONNECTION_FD) }) {
        Ok(sys) => talk(&sys),
        Err(e) => eprintln!("got: error: {e}"),
    }
    loop {
        thread::park();
    }
}

/// Says it is connected, then prints each update it gets as `got: …`, and says
/// Ready once it has the state; prints as `read: …` each key pressed or released on a
/// device it was given and each name another app sent on a conduit, until the
/// connection closes. Then reads each device once more, and sets each lease's mode
/// again: by then the daemon has taken them all back.
fn talk(sys: &System) {
    let app = app_name();
    let test = Test::asked(&app);
    // Before its Hello, so before another app knows of this one.
    let _listening = listen_abstract(&app).inspect_err(|e| eprintln!("read: network: listen: {e}"));
    try_abstract(&app);
    match test {
        Some(Test::SecondHello) => {
            fork_idle();
            if let Err(e) = second_hello(sys) {
                eprintln!("got: error: {e}");
            }
        }
        // It exits at `system ready`.
        Some(Test::Exit | Test::Restart) => fork_idle(),
        Some(Test::Oom) => {
            fork_idle();
            // Filled, not zeroed, so each page is touched.
            let mut held = Vec::new();
            loop {
                held.push(vec![1u8; 16 << 20]);
            }
        }
        // SAFETY: sets a disposition, and no handler.
        Some(Test::IgnoreTerm) => drop(unsafe { signal(SIGTERM, SIG_IGN) }),
        Some(Test::Companion) => kill_companion(),
        Some(Test::Flood) => {
            // SAFETY: as above.
            unsafe { signal(SIGTERM, SIG_IGN) };
            let line = [&[b'x'; 4095][..], b"\n"].concat();
            loop {
                let _ = std::io::Write::write_all(&mut std::io::stderr(), &line);
            }
        }
        Some(
            Test::Unready | Test::Hang | Test::Wifi | Test::Hidden | Test::OnlyWpa2 | Test::Slow | Test::Loudness | Test::Unmute,
        )
        | None => {}
    }
    let at_ready = match test {
        Some(Test::Exit) => AtReady::Exit(0),
        Some(Test::Restart) => AtReady::Exit(qdos::RESTART),
        Some(Test::Unready) => AtReady::Silent,
        Some(Test::Hang) => AtReady::Hang,
        Some(Test::Wifi | Test::Hidden | Test::OnlyWpa2 | Test::Slow) => AtReady::Choose,
        Some(Test::Loudness) => AtReady::SetLoudness,
        Some(Test::Unmute) => AtReady::Unmute,
        _ => AtReady::Say,
    };
    // Once the test started: by then it ignores SIGTERM if asked to.
    eprintln!("connected: version {VERSION}");
    let chosen = match test {
        // One less, as `ready` counts too then.
        Some(Test::Hidden) => HIDDEN - 1,
        Some(Test::OnlyWpa2) => ONLY_WPA2 - 1,
        Some(Test::Slow) => SLOW - 1,
        _ => 0,
    };
    let mut given = Given { chosen, ..Given::default() };
    loop {
        let polled: Vec<u32> = given.devices.iter().filter(|(_, (_, read))| *read).map(|(id, _)| *id).collect();
        let devices = polled.iter().map(|id| given.devices[id].0.as_fd());
        // The conduits only wake the loop: each is read at every round.
        let fds = iter::once(sys.as_fd()).chain(devices).chain(given.conduits.values().map(AsFd::as_fd));
        let mut fds: Vec<_> = fds.map(|fd| PollFd::from_borrowed_fd(fd, PollFlags::IN)).collect();
        if let Err(e) = poll(&mut fds, None) {
            return eprintln!("got: error: {e}");
        }
        let ready: Vec<bool> = fds.iter().map(|fd| !fd.revents().is_empty()).collect();
        // The connection first: at a stop, `Stopping` is sent before the revoke.
        if ready[0] && receive(sys, &mut given, &app, at_ready).is_break() {
            break;
        }
        for (id, _) in polled.iter().zip(&ready[1..]).filter(|(_, ready)| **ready) {
            if let Some((device, read)) = given.devices.get_mut(id) {
                *read = read_keys(*id, device);
            }
        }
        given.conduits.retain(|other, conduit| read_greetings(other, conduit));
    }
    let Given { devices, leases, .. } = given;
    for (id, (device, _)) in devices {
        match rustix::io::read(&device, &mut [0; INPUT_EVENT_SIZE]) {
            Ok(len) => eprintln!("read: input {id}: {len} bytes"),
            Err(e) => eprintln!("read: input {id}: {}", std::io::Error::from(e)),
        }
    }
    for (card, lease) in leases {
        let set = set_mode(&lease.fd, lease.target);
        eprintln!("read: display {card}: {set}; lease: {}", holds(&lease.fd).0);
    }
}

/// What it was given and holds.
#[derive(Default)]
struct Given {
    /// By id, each with whether it is still read: one that failed is only held.
    devices: BTreeMap<u32, (Device, bool)>,
    leases: BTreeMap<String, Lease>,
    /// By the app at the other end, until it closes.
    conduits: BTreeMap<apps::Name, Greetings>,
    /// How many requests about Wi-Fi are answered.
    chosen: usize,
}

const HIDDEN: usize = 20;
const ONLY_WPA2: usize = 40;
const SLOW: usize = 60;

/// The requests about Wi-Fi after so many were answered. Those of `Test::Hidden` begin at `HIDDEN`,
/// those of `Test::OnlyWpa2` at `ONLY_WPA2`, and those of `Test::Slow` at `SLOW`.
fn choose(answered: usize) -> Vec<wifi::Request> {
    let join_one = |name: &str, password: Option<&str>, hidden| {
        let name = name.as_bytes().to_vec().try_into().unwrap();
        wifi::Request::Join { name, password: password.map(|password| password.to_owned().try_into().unwrap()), hidden }
    };
    let join = |name, password| join_one(name, password, false);
    let forget = wifi::Request::Forget(NETWORK.as_bytes().to_vec().try_into().unwrap());
    match answered {
        0 | 4 | 6 | 10 => vec![wifi::Request::List],
        1 => vec![join(NETWORK, None)],
        2 => vec![join("nowhere", Some(PASSWORD))],
        3 => vec![join(NETWORK, Some("a wrong one"))],
        5 => vec![join(NETWORK, Some(PASSWORD))],
        7 => vec![wifi::Request::List, forget, join("nowhere", Some(PASSWORD))],
        // A network that hides its name: not said, for as long as the access point takes to open.
        HIDDEN..24 => vec![join(NETWORK, Some(PASSWORD))],
        24 => vec![join_one(NETWORK, Some("a wrong one"), true)],
        25 => vec![join_one(NETWORK, Some(PASSWORD), true)],
        26 => vec![wifi::Request::List],
        // For as long as the access point takes to open. Then as one that may hide its name.
        ONLY_WPA2..43 => vec![join(NETWORK, None)],
        43 => vec![join_one(NETWORK, None, true)],
        44 => vec![join(NETWORK, Some("a wrong one"))],
        45 => vec![forget],
        46 => vec![join(NETWORK, Some(PASSWORD))],
        // For as long as the access point takes to open.
        SLOW..63 => vec![wifi::Request::List],
        // On a busy machine the access point can be slow again.
        63.. => vec![join(NETWORK, Some(PASSWORD))],
        _ => vec![],
    }
}

/// A card's lease, and where its mode was set, to set it again at the end.
struct Lease {
    fd: OwnedFd,
    target: Option<Target>,
}

/// A CRTC, the connector it is to drive, and the mode.
type Target = (u32, u32, ModeInfo);

/// What `lease` holds, in short, and where to set a mode: the first CRTC, and
/// the first connected connector with its first mode.
fn holds(lease: &OwnedFd) -> (String, Option<Target>) {
    let res = match rusty_drm::resources(lease) {
        Ok(res) => res,
        Err(e) => return (format!("resources: {e}"), None),
    };
    let (mut names, mut target) = (Vec::new(), None);
    for &id in &res.connectors {
        match rusty_drm::connector(lease, id) {
            Ok(conn) => {
                if let (None, true, Some(&crtc), Some(&mode)) =
                    (target, conn.connected(), res.crtcs.first(), conn.modes.first())
                {
                    target = Some((crtc, id, mode));
                }
                names.push(conn.name());
            }
            Err(e) => names.push(format!("connector {id}: {e}")),
        }
    }
    let names = if names.is_empty() { "no connector".into() } else { names.join(", ") };
    (format!("{} CRTC(s), {names}", res.crtcs.len()), target)
}

/// Sets `target`'s mode with a new dumb buffer, as far as the lease allows.
fn set_mode(lease: &OwnedFd, target: Option<Target>) -> String {
    let Some((crtc, connector, mode)) = target else { return "no mode to set".into() };
    let (width, height) = (mode.hdisplay.into(), mode.vdisplay.into());
    let set = rusty_drm::create_dumb(lease, width, height)
        .map_err(|e| format!("dumb buffer: {e}"))
        .and_then(|dumb| {
            rusty_drm::add_fb(lease, width, height, &dumb, Format::Xrgb8888).map_err(|e| format!("framebuffer: {e}"))
        })
        .and_then(|fb| rusty_drm::set_crtc(lease, crtc, fb, &[connector], &mode).map_err(|e| format!("CRTC: {e}")));
    match set {
        Ok(()) => format!("mode {width}x{height} set"),
        Err(e) => format!("mode {width}x{height}: {e}"),
    }
}

/// Opens what `fd` is open on again, through `/proc`: a new open file, which no
/// revoke would reach.
fn open_again(fd: &OwnedFd) -> String {
    match fs::File::open(format!("/proc/self/fd/{}", fd.as_raw_fd())) {
        Ok(_) => "opened".into(),
        Err(e) => e.to_string(),
    }
}

/// Receives and prints one update, and keeps the device, lease or conduit it
/// gives; on a conduit it sends `app`, its app's name. At `system ready`, the last
/// of the state in the order of its keys, does what `at_ready` says; after a
/// `Lagged` again, which changes nothing. Breaks at the connection's end.
fn receive(sys: &System, given: &mut Given, app: &str, at_ready: AtReady) -> ControlFlow<()> {
    let update = match sys.try_next() {
        Ok(Some(update)) => update,
        Ok(None) => return ControlFlow::Continue(()),
        Err(qdos::Error::Closed) => return ControlFlow::Break(()),
        // Any other ends the connection too.
        Err(e) => {
            eprintln!("got: error: {e}");
            return ControlFlow::Break(());
        }
    };
    let ready = matches!(update, Update::Event(Event::System(system::Event::Ready)));
    if ready
        && matches!(at_ready, AtReady::Say | AtReady::Choose | AtReady::SetLoudness | AtReady::Unmute)
        && let Err(e) = sys.ready()
    {
        eprintln!("got: error: {e}");
    }
    let got = line(&update);
    if at_ready == AtReady::Choose && (ready || matches!(update, Update::Reply { .. })) {
        // The first is asked until the network is heard, as the access point opens later.
        let heard = matches!(&update, Update::Reply { reply: Reply::Networks(networks), .. } if !networks.is_empty());
        given.chosen += usize::from(given.chosen > 0 || heard);
        // Those of `Test::Slow` end once it is in.
        let is_in = given.chosen > SLOW && matches!(update, Update::Reply { reply: Reply::Ok, .. });
        let requests = if is_in { vec![] } else { choose(given.chosen) };
        for request in requests {
            if let Err(e) = sys.request(Request::Wifi(request)) {
                eprintln!("got: error: {e}");
            }
        }
    }
    if let Update::Event(Event::Sound(event)) = &update {
        let to_60 = |card| sound::Request::Loudness { card, to: 60.try_into().unwrap() };
        let requests = match (at_ready, event) {
            (AtReady::SetLoudness, sound::Event::Output(output)) if output.loudness == 60.try_into().ok() => {
                // Once it is that loud.
                thread::sleep(Duration::from_secs(2));
                vec![sound::Request::Mute(true)]
            }
            (AtReady::SetLoudness, sound::Event::Output(output)) => vec![to_60(99), to_60(output.card)],
            (AtReady::Unmute, sound::Event::Output(_)) => vec![sound::Request::Mute(false)],
            _ => vec![],
        };
        for request in requests {
            if let Err(e) = sys.request(Request::Sound(request)) {
                eprintln!("got: error: {e}");
            }
        }
    }
    match update {
        Update::Input { info, fd } => {
            let access = match rustix::fs::fcntl_getfl(&fd).map(|flags| flags & OFlags::RWMODE) {
                Ok(OFlags::RDONLY) => "read-only".to_string(),
                Ok(OFlags::WRONLY) => "write-only".into(),
                Ok(_) => "read-write".into(),
                Err(e) => e.to_string(),
            };
            let again = open_again(&fd);
            match Device::from_fd(DeviceId(info.id.0), fd) {
                Ok(device) => {
                    let name = &device.info().name;
                    eprintln!("got: {got}; descriptor: {access}, {name:?}; opened again: {again}");
                    given.devices.insert(info.id.0, (device, true));
                }
                Err(e) => eprintln!("got: {got}; descriptor: {access}, {e}"),
            }
        }
        Update::Display { info, lease: fd } => {
            let (held, target) = holds(&fd);
            let set = set_mode(&fd, target);
            eprintln!("got: {got}; lease: {held}; {set}; opened again: {}", open_again(&fd));
            given.leases.insert(info.card, Lease { fd, target });
        }
        Update::Conduit { app: other, socket, .. } => {
            // The conduit it replaces is read first, as far as it goes.
            if let Some(old) = given.conduits.remove(&other) {
                read_greetings(&other, &old);
            }
            match Greetings::try_from(socket) {
                Ok(conduit) => {
                    let sent = match conduit.try_send(&Greeting(app.into())) {
                        Ok(TrySend::Sent) => format!("sent {app:?}"),
                        Ok(TrySend::Full) => "send: full".into(),
                        Err(e) => format!("send: {e}"),
                    };
                    eprintln!("got: {got}; {sent}");
                    given.conduits.insert(other, conduit);
                }
                Err(e) => eprintln!("got: {got}; {e}"),
            }
        }
        Update::Folder { folder, .. } => {
            eprintln!("got: {got}");
            escape(&folder);
            match count_run(&folder) {
                Ok(before) => eprintln!("read: folder: {before} run(s) before"),
                Err(e) => eprintln!("read: folder: {e}"),
            }
        }
        update => {
            match update {
                Update::Event(Event::Input(input::Event::DeviceRemoved(id))) => drop(given.devices.remove(&id.0)),
                Update::Event(Event::Display(display::Event::Lost { card })) => drop(given.leases.remove(&card)),
                // The state that follows replaces what was known; the conduits stay.
                Update::Lagged => {
                    given.devices.clear();
                    given.leases.clear();
                }
                Update::Event(Event::Network(network::Event::Connected { .. })) => read_network(true),
                Update::Event(Event::Network(network::Event::Disconnected { .. })) => read_network(false),
                _ => {}
            }
            eprintln!("got: {got}");
        }
    }
    match at_ready {
        AtReady::Exit(code) if ready => {
            if code == qdos::RESTART {
                // Longer than the least time between two starts: the next is at once.
                thread::sleep(Duration::from_secs(1));
            }
            std::process::exit(code.into())
        }
        AtReady::Hang if ready => {
            eprintln!("hangs");
            let _ = kill_process(getpid(), Signal::STOP);
        }
        _ => {}
    }
    ControlFlow::Continue(())
}

/// Prints, as `read: …`, each name the app `other` sent on `conduit` that waits, up
/// to `READS` of them, so that a chatty app cannot hold up the connection; false
/// once the conduit is closed or broken.
fn read_greetings(other: &apps::Name, conduit: &Greetings) -> bool {
    for _ in 0..READS {
        match conduit.try_recv() {
            Ok(Some(Greeting(name))) => {
                eprintln!("read: conduit {other}: {name:?}");
                try_abstract(&name);
            }
            Ok(None) => break,
            Err(e @ (conduits::Error::Closed | conduits::Error::Io(_))) => {
                eprintln!("read: conduit {other}: {e}");
                return false;
            }
            // Any other is about one message: the next still comes.
            Err(e) => eprintln!("read: conduit {other}: {e}"),
        }
    }
    true
}

/// The most messages read from a conduit at a round of the loop.
const READS: usize = 16;

/// Prints each key pressed or released that `device` has; false once it fails.
fn read_keys(id: u32, device: &Device) -> bool {
    loop {
        match rusty_input::read(device) {
            Ok(events) if events.is_empty() => return true,
            Ok(events) => {
                for event in events.iter().filter(|e| e.kind == codes::EV_KEY) {
                    match KeyState::from_value(event.value) {
                        Some(KeyState::Pressed) => eprintln!("read: input {id}: key {} pressed", event.code),
                        Some(KeyState::Released) => eprintln!("read: input {id}: key {} released", event.code),
                        _ => {}
                    }
                }
            }
            Err(_) => return false,
        }
    }
}

/// `update` in short, the same on every boot of a board.
fn line(update: &Update) -> String {
    let event = match update {
        Update::Input { info, .. } => return added(info),
        Update::Display { info, .. } => return ready(info),
        Update::Glasses { info, .. } => return plugged(info),
        Update::Sound { info, .. } => return heard(info),
        Update::Conduit { app, world, .. } => {
            return format!("conduit {app} opened{}", if *world { ", which may show a world" } else { "" });
        }
        Update::Folder { root, .. } => return rooted(root),
        Update::Reply { id, reply: Reply::Networks(networks) } => {
            return format!("reply {id}: networks: {}", networks.iter().map(network).collect::<Vec<_>>().join(", "));
        }
        Update::Reply { id, reply } => return format!("reply {id}: {reply:?}"),
        Update::Lagged => return "lagged".into(),
        Update::Event(event) => event,
    };
    match event {
        Event::System(system::Event::Ready) => "system ready".into(),
        Event::System(system::Event::Stopping) => "system stopping".into(),
        Event::System(system::Event::Sleeping) => "system going to sleep".into(),
        Event::System(system::Event::ClockSet) => "clock set".into(),
        Event::Storage(storage::Event::Root(root)) => rooted(root),
        Event::Network(network::Event::InterfaceUp(i)) => format!("interface {} up", i.name),
        Event::Network(network::Event::LinkChanged(i)) => format!("interface {} link {:?}", i.name, i.link_state),
        Event::Network(network::Event::InterfaceDown(name)) => format!("interface {name} down"),
        Event::Network(network::Event::Connected { interface }) => format!("connected {interface}"),
        Event::Network(network::Event::Disconnected { interface }) => format!("disconnected {interface}"),
        Event::Display(display::Event::Ready(info)) => ready(info),
        Event::Display(display::Event::ConnectorChanged(c)) => format!("connector {} {}", c.name, state(c.connected)),
        Event::Display(display::Event::Lost { card }) => format!("display {card} lost"),
        Event::Input(input::Event::DeviceAdded(device)) => added(device),
        Event::Input(input::Event::DeviceRemoved(id)) => format!("input {} removed", id.0),
        Event::Glasses(glasses::Event::Added(info)) => plugged(info),
        Event::Glasses(glasses::Event::Removed { name }) => format!("glasses {name} removed"),
        Event::Sound(sound::Event::Added(info)) => heard(info),
        Event::Sound(sound::Event::Removed(id)) => format!("sound {id} removed"),
        Event::Sound(sound::Event::Output(sound::Output { card, name, loudness, can_be_silent, .. })) => {
            let silent = if *can_be_silent { ", can be silent" } else { "" };
            format!("output {card}, {name:?}, of loudness {:?}{silent}", loudness.map(u8::from))
        }
        Event::Sound(sound::Event::OutputGone(card)) => format!("output {card} gone"),
        Event::Sound(sound::Event::Muted(muted)) => format!("muted {muted}"),
        Event::Wifi(wifi::Event::Joined { interface, name }) => {
            format!("in {:?} on {interface}", String::from_utf8_lossy(name.as_ref()))
        }
        Event::Wifi(wifi::Event::Left { interface }) => format!("in no network on {interface}"),
        Event::Apps(apps::Event::Running(app)) => format!("app {app} running"),
        Event::Apps(apps::Event::Ended(app)) => format!("app {app} ended"),
        Event::Battery(battery::Event::OnCharger) => "battery on its charger".into(),
        Event::Battery(battery::Event::Left { percent, low }) => format!("battery about {percent} %, low {low}"),
        Event::Battery(battery::Event::Empty) => "battery empty".into(),
        Event::Battery(battery::Event::Gone) => "battery gone".into(),
    }
}

fn network(network: &wifi::Network) -> String {
    let wifi::Network { name, security, strength, known, joined } = network;
    let name = String::from_utf8_lossy(name.as_ref());
    format!("{name:?} {security:?}, strength {strength:?}, known {known}, joined {joined}")
}

fn rooted(root: &storage::MountInfo) -> String {
    read_models();
    format!("root {} at {}", root.part.name, root.mount_point)
}

fn added(device: &input::DeviceInfo) -> String {
    let kind = format!("{:?}", device.kind).to_lowercase();
    format!("input {} added: {kind} {:?}{}", device.id.0, device.name, part_of(&device.glasses))
}

fn plugged(glasses: &glasses::GlassesInfo) -> String {
    format!("glasses {} added: {:04x}:{:04x}", glasses.name, glasses.vendor, glasses.product)
}

fn heard(stream: &sound::StreamInfo) -> String {
    let way = format!("{:?}", stream.id.way).to_lowercase();
    format!("sound {} added: {way}{}", stream.id, part_of(&stream.glasses))
}

fn part_of(glasses: &Option<String>) -> String {
    glasses.as_ref().map(|name| format!(", of glasses {name}")).unwrap_or_default()
}

fn ready(display: &display::DisplayInfo) -> String {
    let connectors: Vec<_> = display.connectors.iter().map(|c| format!("{} {}", c.name, state(c.connected))).collect();
    format!("display {} ready: {}", display.card, connectors.join(", "))
}

fn state(connected: bool) -> &'static str {
    if connected { "connected" } else { "disconnected" }
}

/// Sends a second Hello, which `System` never does, as a broken app would.
fn second_hello(sys: &System) -> std::io::Result<()> {
    let hello = conduits::encode(&FromUser::Hello { version: VERSION }).map_err(std::io::Error::other)?;
    rustix::net::send(sys, &hello, SendFlags::NOSIGNAL)?;
    Ok(())
}

/// Prints, as `read: …`, each file at the top of `/models`: the system has mounted it before it
/// tells of the root.
fn read_models() {
    for file in fs::read_dir("/models").into_iter().flatten().flatten() {
        let path = file.path();
        let read = fs::read(&path).map_or_else(|e| e.to_string(), |bytes| format!("{} bytes", bytes.len()));
        eprintln!("read: {}: {read}", path.display());
    }
}

/// Prints, as `read: folder: …`, the flags of the mount that `folder` is on, and where each way
/// out of it leads: up, through a folder in it, by symlinks it makes, and by path.
fn escape(folder: &OwnedFd) {
    let flags = fstatvfs(folder).map_or(StatVfsMountFlags::empty(), |stat| stat.f_flag);
    let all = StatVfsMountFlags::NOSUID | StatVfsMountFlags::NODEV | StatVfsMountFlags::NOEXEC;
    eprintln!("read: folder: nosuid, nodev and noexec: {}", flags.contains(all));
    // There since an earlier run, or made now.
    let _ = mkdirat(folder, "sub", Mode::RWXU);
    let _ = symlinkat("..", folder, "up");
    let _ = symlinkat("/qdos/kept/other", folder, "across");
    let place = |fd: &OwnedFd| fstat(fd).map(|stat| (stat.st_dev, stat.st_ino));
    let ways = ["..", "sub/../..", "up", "../granted", "../other", "up/other", "across", "/qdos/kept", "/qdos/kept/other"];
    for way in ways {
        match openat(folder, way, OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty()) {
            Ok(led) if place(&led) == place(folder) => eprintln!("read: folder: {way}: the folder itself"),
            Ok(_) => eprintln!("read: folder: {way}: opened"),
            Err(e) => eprintln!("read: folder: {way}: {}", std::io::Error::from(e)),
        }
    }
}

/// How many runs had counted themselves in `folder`'s file `runs`, 0 without it, now
/// one more: replaced whole, and on the disk once this returns.
fn count_run(folder: &OwnedFd) -> std::io::Result<u32> {
    let runs = match openat(folder, "runs", OFlags::RDONLY | OFlags::NOFOLLOW, Mode::empty()) {
        Ok(file) => std::io::read_to_string(fs::File::from(file))?.parse().map_err(std::io::Error::other)?,
        Err(rustix::io::Errno::NOENT) => 0,
        Err(e) => return Err(e.into()),
    };
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::NOFOLLOW;
    let mut new = fs::File::from(openat(folder, "runs.new", flags, Mode::RUSR | Mode::WUSR)?);
    std::io::Write::write_all(&mut new, (runs + 1).to_string().as_bytes())?;
    new.sync_all()?;
    renameat(folder, "runs.new", folder, "runs")?;
    fsync(folder)?;
    Ok(runs)
}

/// `key:` and each of `values` after a space.
fn report<T: Display>(key: &str, values: impl IntoIterator<Item = T>) {
    eprintln!("{key}:{}", values.into_iter().map(|v| format!(" {v}")).collect::<String>());
}

/// Opens the lowest-numbered `{dir}/{prefix}N`.
fn open_first(dir: &str, prefix: &str) {
    let number = |entry: fs::DirEntry| entry.file_name().to_str()?.strip_prefix(prefix)?.parse::<u32>().ok();
    let first = fs::read_dir(dir).ok().and_then(|entries| entries.flatten().filter_map(number).min());
    match first.map(|n| format!("{dir}/{prefix}{n}")) {
        Some(path) => match fs::File::open(&path) {
            Ok(_) => eprintln!("open {path}: opened"),
            Err(e) => eprintln!("open {path}: {e}"),
        },
        None => eprintln!("open {dir}/{prefix}*: none"),
    }
}

/// What a VM test asks of it, besides its report: leave a process of its own
/// behind, then break the protocol, exit, exit asking to be started afresh, or fill
/// memory; or outlast the stop's SIGTERM, filling the log or not; or try to kill
/// the companion; or never say it is ready.
enum Test {
    SecondHello,
    Exit,
    Restart,
    Oom,
    IgnoreTerm,
    Flood,
    Companion,
    Unready,
    Hang,
    /// Chooses a Wi-Fi network and forgets it, which the system then doesn't know from the start.
    Wifi,
    /// Joins one that hides its name, which the system doesn't know from the start either.
    Hidden,
    /// Joins one that had WPA3 before, and has only WPA2 now.
    OnlyWpa2,
    /// Joins one once its access points had the time to open, until it is in.
    Slow,
    /// Makes a card louder, and one that isn't there, and mutes all.
    Loudness,
    /// Mutes no more once a card is there.
    Unmute,
}

impl Test {
    /// The test the last `qd.user-test=` word on the kernel command line for the
    /// app `name` asks for. An unknown word is reported, and asks for none.
    fn asked(name: &str) -> Option<Test> {
        let cmdline = fs::read_to_string("/proc/cmdline").ok()?;
        let words = cmdline.split_ascii_whitespace().filter_map(|word| word.strip_prefix("qd.user-test="));
        let mut ours = words.filter_map(|word| match word.split_once(':') {
            Some((app, word)) => (app == name).then_some(word),
            None => Some(word),
        });
        let test = match ours.next_back()? {
            "second-hello" => Test::SecondHello,
            "exit" => Test::Exit,
            "restart" => Test::Restart,
            "oom" => Test::Oom,
            "ignore-term" => Test::IgnoreTerm,
            "flood" => Test::Flood,
            "companion" => Test::Companion,
            "unready" => Test::Unready,
            "hang" => Test::Hang,
            "wifi" => Test::Wifi,
            "hidden" => Test::Hidden,
            "only-wpa2" => Test::OnlyWpa2,
            "slow" => Test::Slow,
            "loudness" => Test::Loudness,
            "unmute" => Test::Unmute,
            word => {
                eprintln!("qd.user-test: error: unknown word {word:?}");
                return None;
            }
        };
        Some(test)
    }
}

/// Listens at the abstract Unix socket of `app`, which has no path that a mode could
/// guard: whoever shares its network namespace can connect.
fn listen_abstract(app: &str) -> rustix::io::Result<OwnedFd> {
    let listening = socket(AddressFamily::UNIX, SocketType::STREAM, None)?;
    rustix::net::bind(&listening, &abstract_address(app)?)?;
    listen(&listening, 8)?;
    Ok(listening)
}

/// Prints, as `read: network: …`, whether it can connect to the abstract socket of `app`.
fn try_abstract(app: &str) {
    let tried = socket(AddressFamily::UNIX, SocketType::STREAM, None)
        .and_then(|socket| connect(&socket, &abstract_address(app)?));
    match tried {
        Ok(()) => eprintln!("read: network: abstract socket of {app}: connected"),
        Err(e) => eprintln!("read: network: abstract socket of {app}: {}", std::io::Error::from(e)),
    }
}

fn abstract_address(app: &str) -> rustix::io::Result<SocketAddrUnix> {
    SocketAddrUnix::new_abstract_name(format!("qdos-user-test/{app}").as_bytes())
}

/// Prints, as `read: network: …`, the lines of `/etc/resolv.conf`, how many interfaces
/// netlink lists, the IPv6 addresses that others can reach, which may come a moment after it is
/// `connected`, and what comes of a connection to QEMU's host, at a port where nothing
/// listens: refused, the network was reached.
fn read_network(connected: bool) {
    match fs::read_to_string("/etc/resolv.conf") {
        Ok(text) => eprintln!("read: network: resolv.conf: {:?}", text.lines().collect::<Vec<_>>()),
        Err(e) => eprintln!("read: network: resolv.conf: {e}"),
    }
    let count = interfaces();
    match count {
        Ok(count) => eprintln!("read: network: netlink lists {count} interface(s)"),
        Err(e) => eprintln!("read: network: netlink: {}", std::io::Error::from(e)),
    }
    if count.is_ok_and(|count| count > 1) {
        let end = Instant::now() + Duration::from_secs(5);
        while connected && ipv6_addresses().is_empty() && Instant::now() < end {
            thread::sleep(Duration::from_millis(50));
        }
        eprintln!("read: network: IPv6 addresses: {:?}", ipv6_addresses());
    }
    match TcpStream::connect_timeout(&([10, 0, 2, 2], 1).into(), Duration::from_secs(1)) {
        Ok(_) => eprintln!("read: network: host: connected"),
        Err(e) => eprintln!("read: network: host: {e}"),
    }
}

/// Those that aren't of a link alone, nor the loopback's.
fn ipv6_addresses() -> Vec<String> {
    let all = fs::read_to_string("/proc/net/if_inet6").unwrap_or_default();
    let address = |line: &str| line.split_whitespace().next().map(String::from);
    all.lines().filter(|line| !line.starts_with("fe80") && !line.ends_with(" lo")).filter_map(address).collect()
}

/// How many network interfaces a dump over netlink (`RTM_GETLINK`) lists.
fn interfaces() -> rustix::io::Result<usize> {
    const RTM_NEWLINK: u16 = 16;
    const RTM_GETLINK: u16 = 18;
    const NLMSG_DONE: u16 = 3;
    const NLM_F_REQUEST_DUMP: u16 = 0x301;
    // The header, and an empty `ifinfomsg`, which asks for every interface.
    let mut request = [0; 32];
    request[..4].copy_from_slice(&32u32.to_ne_bytes());
    request[4..6].copy_from_slice(&RTM_GETLINK.to_ne_bytes());
    request[6..8].copy_from_slice(&NLM_F_REQUEST_DUMP.to_ne_bytes());
    // Protocol 0, the default, is `NETLINK_ROUTE`.
    let socket = socket(AddressFamily::NETLINK, SocketType::RAW, None)?;
    send(&socket, &request, SendFlags::empty())?;
    let (mut buf, mut count) = (vec![0; 1 << 16], 0);
    loop {
        let (len, _) = recv(&socket, &mut buf[..], RecvFlags::empty())?;
        let mut messages = &buf[..len];
        while let Some((header, _)) = messages.split_first_chunk::<16>() {
            let [a, b, c, d, kind @ ..] = header;
            match u16::from_ne_bytes([kind[0], kind[1]]) {
                RTM_NEWLINK => count += 1,
                NLMSG_DONE => return Ok(count),
                _ => return Err(rustix::io::Errno::PROTO),
            }
            let len = u32::from_ne_bytes([*a, *b, *c, *d]) as usize;
            messages = messages.get(len.next_multiple_of(4)..).unwrap_or_default();
        }
    }
}

/// The name of its app, which names its program.
fn app_name() -> String {
    let program = std::env::args().next().unwrap_or_default();
    program.rsplit('/').next().unwrap_or_default().to_owned()
}

/// What it does at `system ready`: says it is ready, says nothing, exits with a
/// code, or stops.
#[derive(Clone, Copy, PartialEq)]
enum AtReady {
    Say,
    Silent,
    Exit(u8),
    Hang,
    /// Says it, and then asks for what [`choose`] says.
    Choose,
    /// Says it, and does what [`Test::Loudness`] says once a card is there.
    SetLoudness,
    /// Says it, and does what [`Test::Unmute`] says.
    Unmute,
}

/// Opens an access point on the radio of `wlan1` once that is there, out of the system's sight,
/// and before it an impostor, with its name and another password, then becomes the system: only
/// what starts before that has the rights for it. The access point has the password `password` on
/// the kernel command line, or that of the system. They have WPA2, or as `wpa` says there WPA`3`
/// alone or `both`; but the impostor has WPA2 with `impostor=wpa2`, and another name with
/// `impostor=another`. As `hidden` says there they hide their name: by `1` an empty one, by `2` zeros. With `high` there
/// are as many more impostors on 5 GHz. With `late` the one there is no impostor, and is where a look comes last.
/// Returns why it failed.
fn first() -> std::io::Error {
    // The root is read-only later.
    let mut access_point = include_str!("access-point.conf").to_owned();
    if let Ok(hidden) = std::env::var("hidden") {
        access_point += &format!("ignore_broadcast_ssid={hidden}\n");
    }
    let by_wpa2 = access_point.clone();
    // It is busy, and so asks for a token.
    let wpa3 = "ieee80211w=2\nsae_pwe=1\nsae_anti_clogging_threshold=0\n";
    match std::env::var("wpa").as_deref() {
        Ok("3") => access_point = access_point.replace("WPA-PSK", "SAE") + wpa3,
        Ok("both") => access_point = access_point.replace("WPA-PSK", "WPA-PSK SAE") + "ieee80211w=1\nsae_pwe=2\n",
        _ => {}
    }
    let impostor = match std::env::var("impostor").as_deref() {
        Ok("wpa2") => by_wpa2,
        Ok("another") => access_point.replace(NETWORK, "another"),
        _ => access_point.clone(),
    };
    let impostor = impostor.replace(PASSWORD, "of an impostor").replace("wlan2", "wlan1");
    println!("access points: {}", access_point.lines().find(|line| line.starts_with("wpa_key_mgmt")).unwrap_or_default());
    if let Ok(password) = std::env::var("password") {
        access_point = access_point.replace(PASSWORD, &password);
    }
    let mut high = match std::env::var_os("late") {
        Some(_) => access_point.replace("wlan2", "wlan5").replace("channel=6", "channel=165"),
        None => impostor.replace("wlan1", "wlan5").replace("channel=6", "channel=36"),
    };
    high = high.replace("hw_mode=g", "hw_mode=a");
    // What is of the network, not of the radio, which the others need too.
    let own = |line: &&str| ["ctrl", "ssid", "wpa", "rsn", "ieee80211w", "sae", "ignore"].iter().any(|own| line.starts_with(own));
    let own = high.lines().filter(own).collect::<Vec<_>>().join("\n");
    for n in 1..std::env::var("high").map_or(1, |high| high.parse().unwrap_or(1)) {
        high += &format!("\nbss=wlan5-{n}\nbssid=02:00:00:00:05:0{n}\n{own}\n");
    }
    let written = fs::write("/access-point.conf", access_point)
        .and_then(|()| fs::write("/impostor.conf", impostor))
        .and_then(|()| fs::write("/high.conf", high))
        .and_then(|()| {
            [0, 1].into_iter().try_for_each(|network| {
                let conf = include_str!("dhcp-server.conf").replace("NETWORK", &network.to_string());
                fs::write(format!("/dhcp-server-{network}.conf"), conf)
            })
        });
    if let Err(e) = written {
        return e;
    }
    // SAFETY: the process has one thread.
    match unsafe { fork() } {
        0 => match move_radio().and_then(|()| know_network()).and_then(|()| open_access_point()) {
            Ok(()) => std::io::Error::other("the DHCP server ended"),
            Err(e) => e,
        },
        -1 => std::io::Error::last_os_error(),
        _ => Command::new("/init").args(std::env::args_os().skip(1)).exec(),
    }
}

/// Runs the access point, stops it with its fifth lease, opens it again, and has it send the system
/// away with the seventh. Prints the system's addresses in its network before it stops, after, and
/// once the system was sent away, as `addresses …: …`, and its routes before it stops. With WPA3
/// alone it forgets the system then without a word, and with the second lease somebody else says
/// goodbye in its name. With `moves` on the kernel command line it sends the system away with the
/// second lease, and has another network behind it then. Until it does it announces an IPv6 router
/// with each lease. With `slow` there the access point answers nothing until the system has given it up
/// once. With `late` there all but the first impostor open once the system has asked for the network by its name, which
/// it does at the end of a look.
fn open_access_point() -> std::io::Result<()> {
    let open = |what| Command::new("/usr/sbin/hostapd").arg(what).spawn();
    // As strong as the other, but its interface is older, so it is heard and tried first.
    open("/impostor.conf")?;
    if std::env::var_os("late").is_some() {
        wait_for(radio_events()?, &format!("scan finished: 2437, \"{NETWORK}\""))?;
    }
    if std::env::var_os("high").is_some() {
        open("/high.conf")?;
    }
    let ((mut server, mut lines), mut access_point) = (serve_addresses(0)?, open("/access-point.conf")?);
    if std::env::var_os("slow").is_some() {
        answer_late(&access_point)?;
    }
    let moves = std::env::var_os("moves").is_some();
    let away = if moves { 2 } else { 7 };
    let proves = std::env::var("wpa").is_ok_and(|wpa| wpa == "3");
    let (mut leases, mut last) = (0, None::<Instant>);
    while let Some(line) = lines.next() {
        let line = line?;
        println!("{line}");
        // One is given twice if the first answer was slow.
        if !line.contains("sending ACK") || last.is_some_and(|last| last.elapsed() < Duration::from_secs(2)) {
            continue;
        }
        leases += 1;
        if leases < away {
            announce_router()?;
        }
        last = Some(Instant::now());
        if leases == away {
            if moves {
                server.kill()?;
                server.wait()?;
                (server, lines) = serve_addresses(1)?;
            }
            // What `hostapd_cli` would send.
            let goodbye = format!("DEAUTHENTICATE 02:00:00:00:00:00{}", if proves { " tx=0" } else { "" });
            UnixDatagram::unbound()?.send_to(goodbye.as_bytes(), "/run/hostapd/wlan2")?;
        }
        if leases == 2 && proves {
            forge_goodbye()?;
        }
        if leases == away + 1 {
            println!("addresses back in it: {}", addresses()?.join(" "));
        }
        if leases == 5 && !moves {
            println!("addresses in the network: {}", addresses()?.join(" "));
            println!("routes: {}; ways out by IPv6: {}", routes("route")?.join(", "), routes("ipv6_route")?.join(", "));
            kill_process(Pid::from_child(&access_point), Signal::TERM)?;
            access_point.wait()?;
            // The system keeps them for 3 s, and takes a moment to notice.
            let end = Instant::now() + Duration::from_secs(10);
            while !addresses()?.is_empty() && Instant::now() < end {
                thread::sleep(Duration::from_millis(50));
            }
            println!("addresses after it: {}.", addresses()?.join(" "));
            access_point = open("/access-point.conf")?;
        }
    }
    Ok(())
}

/// Stops the `access_point` until the system has given it up. The kernel says for it meanwhile that it is there.
fn answer_late(access_point: &Child) -> std::io::Result<()> {
    let events = radio_events()?;
    // Not before it is there. The system hears it after that, and tries it seconds later at the soonest.
    while !String::from_utf8_lossy(&iw(&["dev", "wlan2"], &["info"]).output()?.stdout).contains("ssid") {
        thread::sleep(Duration::from_millis(50));
    }
    kill_process(Pid::from_child(access_point), Signal::STOP)?;
    // The impostor may be given up as slow before, on a busy machine.
    wait_for(events, "del station 02:00:00:00:02:00")?;
    Ok(kill_process(Pid::from_child(access_point), Signal::CONT)?)
}

/// Has `iw` print what the radios of the system do, which has its interfaces apart.
fn radio_events() -> std::io::Result<Child> {
    let args = ["nsenter", "-t", "1", "-n", "/usr/sbin/iw", "event"];
    Command::new("/bin/busybox").args(args).stdout(Stdio::piped()).spawn()
}

/// Reads the `events` up to one that contains `what`.
fn wait_for(mut events: Child, what: &str) -> std::io::Result<()> {
    for line in BufReader::new(events.stdout.take().unwrap()).lines() {
        if line?.contains(what) {
            break;
        }
    }
    events.kill()
}

/// Says goodbye to the system in the access point's name, as anyone can, without proof.
fn forge_goodbye() -> std::io::Result<()> {
    let add = ["dev", "wlan2", "interface", "add", "wlan3", "type", "monitor"];
    Command::new("/usr/sbin/iw").args(add).status()?;
    Command::new("/bin/busybox").args(["ip", "link", "set", "wlan3", "up"]).status()?;
    let socket = socket(AddressFamily::PACKET, SocketType::RAW, None)?;
    let to = Interface(name_to_index(&socket, "wlan3")?);
    let (system, access_point) = ([2, 0, 0, 0, 0, 0], [2, 0, 0, 0, 2, 0]);
    // What the radio is told of the frame: nothing. Then the frame: its kind, to whom, from whom,
    // of which access point, and the reason, that we aren't connected.
    let radio = [0, 0, 8, 0, 0, 0, 0, 0];
    let frame = [&[0xc0, 0, 0, 0][..], &system, &access_point, &access_point, &[0, 0], &[7, 0]].concat();
    sendto(&socket, &[&radio[..], &frame].concat(), SendFlags::empty(), &to)?;
    Ok(())
}

/// The address of the interface of this index, for whole frames: a `sockaddr_ll`.
struct Interface(u32);

// SAFETY: the pointer is to as many bytes as are said, which outlive the call.
unsafe impl SocketAddrArg for Interface {
    unsafe fn with_sockaddr<R>(&self, f: impl FnOnce(*const SocketAddrOpaque, SocketAddrLen) -> R) -> R {
        // The family, no protocol, the index, and 12 bytes that sending doesn't need.
        let address = [17u16.to_ne_bytes().to_vec(), vec![0; 2], self.0.to_ne_bytes().to_vec(), vec![0; 12]].concat();
        f(address.as_ptr().cast(), address.len() as SocketAddrLen)
    }
}

/// Tells the system of a router with the prefix 2001:db8::/64, of which it makes itself an address.
fn announce_router() -> std::io::Result<()> {
    // For a second or two after it joined, the system asks whether another has its address, and nothing reaches it there.
    let is_its_own = |line: &str| line.starts_with("fe80") && line.ends_with(" 80    wlan0");
    let end = Instant::now() + Duration::from_secs(10);
    while !fs::read_to_string("/proc/1/net/if_inet6")?.lines().any(is_its_own) {
        if Instant::now() > end {
            return Err(std::io::Error::other("the system has no IPv6 address of its own on wlan0 after 10 s"));
        }
        thread::sleep(Duration::from_millis(50));
    }
    // The kind, no checksum yet, 64 hops, and for how long: half an hour. Then the prefix: its
    // kind and length, 64 bits, that it is here and for addresses, and for how long, a day each.
    let router = [134, 0, 0, 0, 64, 0, 7, 8, 0, 0, 0, 0, 0, 0, 0, 0];
    let prefix = [3, 4, 64, 0xc0, 0, 1, 0x51, 0x80, 0, 1, 0x51, 0x80, 0, 0, 0, 0];
    let address = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0).octets();
    let socket = socket(AddressFamily::INET6, SocketType::RAW, Some(ipproto::ICMPV6))?;
    // One from further away doesn't count.
    set_ipv6_unicast_hops(&socket, Some(255))?;
    // What the kernel makes of the address of `wlan0`, 02:00:00:00:00:00.
    let system = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0xff, 0xfe00, 0);
    let system = SocketAddrV6::new(system, 0, 0, name_to_index(&socket, "wlan2")?);
    sendto(&socket, &[router, prefix, address].concat(), SendFlags::empty(), &system)?;
    Ok(())
}

/// The system's addresses in the access point's network. The system is in the first network
/// namespace, unlike this process.
fn addresses() -> std::io::Result<Vec<String>> {
    let (v4, v6) = (fs::read_to_string("/proc/1/net/fib_trie")?, fs::read_to_string("/proc/1/net/if_inet6")?);
    let v4 = v4.contains("10.9.0.2").then(|| "10.9.0.2".into());
    Ok(v4.into_iter().chain(v6.lines().filter(|line| line.starts_with("20010db8")).map(String::from)).collect())
}

/// The interface and the number of each of the system's routes in the kernel's `list`, that with the
/// lowest number, which is taken, first: by IPv4 of all, as QEMU's network leads nowhere further; by
/// IPv6 of the default ones.
fn routes(list: &str) -> std::io::Result<Vec<String>> {
    let all = fs::read_to_string(format!("/proc/1/net/{list}"))?;
    let route = |line: &str| {
        let fields: Vec<_> = line.split_whitespace().collect();
        match fields[..] {
            // The first line has titles, so no number there.
            [interface, _, _, _, _, _, number, _, _, _, _] => Some((number.parse().ok()?, interface.to_owned())),
            // To where, how much of it counts, from where, how much of that counts, and by which router.
            [to, "00", _, _, _, number, _, _, _, interface] if to.bytes().all(|c| c == b'0') && interface != "lo" => {
                Some((u32::from_str_radix(number, 16).ok()?, interface.to_owned()))
            }
            _ => None,
        }
    };
    let mut routes: Vec<_> = all.lines().filter_map(route).collect();
    routes.sort();
    Ok(routes.into_iter().map(|(number, interface)| format!("{interface} {number}")).collect())
}

/// The password of the access point.
const PASSWORD: &str = "only for tests";
/// The network of `access-point.conf`.
const NETWORK: &str = "qdos-test";

/// Gives `wlan2` the address 10.9.`network`.1, and has a DHCP server give one to who joins. Returns
/// that, and what it says.
fn serve_addresses(network: u8) -> std::io::Result<(Child, Lines<BufReader<ChildStderr>>)> {
    let address = format!("10.9.{network}.1/24");
    for args in [&["flush"][..], &["add", &address]] {
        let set = Command::new("/bin/busybox").args(["ip", "address"]).args(args).args(["dev", "wlan2"]).status()?;
        if !set.success() {
            return Err(std::io::Error::other(format!("ip: {set}")));
        }
    }
    let mut server = Command::new("/bin/busybox-extras");
    let mut server = server.args(["udhcpd", "-f", &format!("/dhcp-server-{network}.conf")]).stderr(Stdio::piped()).spawn()?;
    let lines = BufReader::new(server.stderr.take().unwrap()).lines();
    Ok((server, lines))
}

/// Gets a network namespace of its own, moves the radio of `wlan1` there, and gives it a second
/// interface, `wlan2`. With `high` on the kernel command line there is another radio there, with `wlan5`.
fn move_radio() -> std::io::Result<()> {
    // `/sys` and `/proc` are mounted, and the radios' driver loaded, by the system.
    let radio = loop {
        match fs::read_to_string("/sys/class/net/wlan1/phy80211/name") {
            Ok(radio) => break radio,
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    };
    let high = if std::env::var_os("high").is_some() { Some(make_radio("high")?) } else { None };
    let old = fs::File::open("/proc/self/ns/net")?;
    // SAFETY: the process has one thread.
    unsafe { unshare_unsafe(UnshareFlags::NEWNET)? };
    let namespace = std::process::id().to_string();
    for radio in [Some(radio.trim()), high.as_ref().map(|_| "high")].into_iter().flatten() {
        let old = old.try_clone()?;
        let mut command = Command::new("/usr/sbin/iw");
        command.args(["phy", radio, "set", "netns", &namespace]);
        // SAFETY: a system call alone.
        unsafe { command.pre_exec(move || Ok(move_into_link_name_space(old.as_fd(), None)?)) };
        succeeds(command)?;
    }
    let add = ["interface", "add", "wlan2", "type", "managed", "addr", "02:00:00:00:02:00"];
    succeeds(iw(&["dev", "wlan1"], &add))?;
    if let Some(high) = high {
        let add = ["interface", "add", "wlan5", "type", "managed", "addr", "02:00:00:00:05:00"];
        succeeds(iw(&[&high], &add))?;
    }
    Ok(())
}

fn iw(of: &[&str], args: &[&str]) -> Command {
    let mut iw = Command::new("/usr/sbin/iw");
    iw.args(of).args(args);
    iw
}

fn succeeds(mut command: Command) -> std::io::Result<()> {
    let ended = command.status()?;
    if ended.success() { Ok(()) } else { Err(std::io::Error::other(format!("{command:?}: {ended}"))) }
}

/// Makes one more simulated radio, `name`, without an interface, and returns what `iw` calls it in another network
/// namespace. Its own rules let it be an access point on 5 GHz, where the kernel's have the system's radio only listen.
/// It is made in the namespace of the others, as only those of one hear each other.
fn make_radio(name: &str) -> std::io::Result<String> {
    // Generic netlink's own family, its question for another by name, and what it answers.
    const CONTROL: u16 = 16;
    const GET_FAMILY: u8 = 3;
    const FAMILY_ID: u16 = 1;
    const FAMILY_NAME: u16 = 2;
    // `mac80211_hwsim.h`: a new radio, its rules by their number, its name, and that it has no interface.
    const NEW_RADIO: u8 = 4;
    const RULES: u16 = 12;
    const RADIO_NAME: u16 = 17;
    const NO_INTERFACE: u16 = 18;

    let attr = |kind: u16, body: &[u8]| {
        let mut attr = [&(4 + body.len() as u16).to_ne_bytes()[..], &kind.to_ne_bytes(), body].concat();
        attr.resize(attr.len().next_multiple_of(4), 0);
        attr
    };
    // The answer after its header: an error, or the command and attributes.
    let ask = |family: u16, command: u8, attrs: &[Vec<u8>]| -> std::io::Result<Vec<u8>> {
        let body = [&[command, 1, 0, 0][..], &attrs.concat()].concat();
        // Its length and kind, that it is a request to be acknowledged, and no number of it or of ours.
        let len = 16 + body.len() as u32;
        let request = [&len.to_ne_bytes()[..], &family.to_ne_bytes(), &5u16.to_ne_bytes(), &[0; 8], &body].concat();
        let socket = socket(AddressFamily::NETLINK, SocketType::RAW, Some(netlink::GENERIC))?;
        sendto(&socket, &request, SendFlags::empty(), &netlink::SocketAddrNetlink::new(0, 0))?;
        let mut answer = vec![0; 8192];
        let (len, _) = recv(&socket, &mut answer[..], RecvFlags::empty())?;
        Ok(answer[16..len].to_vec())
    };
    let family_name = attr(FAMILY_NAME, b"MAC80211_HWSIM\0");
    let family = ask(CONTROL, GET_FAMILY, std::slice::from_ref(&family_name))?;
    // Its number comes after its name.
    let id = family.get(4 + family_name.len()..).filter(|rest| rest.starts_with(&attr(FAMILY_ID, &[0; 2])[..4]));
    let id = id.and_then(|id| id[4..].first_chunk()).ok_or_else(|| std::io::Error::other("no simulated radios"))?;
    let radio = [attr(RULES, &0u32.to_ne_bytes()), attr(RADIO_NAME, name.as_bytes()), attr(NO_INTERFACE, &[])];
    let made = i32::from_ne_bytes(*ask(u16::from_ne_bytes(*id), NEW_RADIO, &radio)?.first_chunk().unwrap());
    if made < 0 {
        return Err(std::io::Error::from_raw_os_error(-made));
    }
    Ok(format!("phy#{}", fs::read_to_string(format!("/sys/class/ieee80211/{name}/index"))?.trim()))
}

/// Has the system know the network from its next boot on: writes its file of the passwords, with
/// this one, if it has none. Not if an app is to choose the network.
fn know_network() -> std::io::Result<()> {
    let dev = |path| fs::metadata(path).map(|m| m.dev()).ok();
    while dev("/qdos") == dev("/") {
        thread::sleep(Duration::from_millis(100));
    }
    if fs::exists("/qdos/secrets")? || matches!(Test::asked("granted"), Some(Test::Wifi | Test::Hidden | Test::Slow)) {
        return Ok(());
    }
    // The system looks for the file as it mounts `/qdos`, and is to find none in this boot.
    thread::sleep(Duration::from_secs(1));
    fs::create_dir("/qdos/secrets")?;
    // The format, how many passwords there are, then the network's name and its password, each
    // after its length.
    let length = [PASSWORD.len() as u8];
    fs::write("/qdos/secrets/wifi", [b"\x01\x01\x09", NETWORK.as_bytes(), &length, PASSWORD.as_bytes()].concat())
}

unsafe extern "C" {
    fn fork() -> i32;
    fn signal(signal: i32, handler: usize) -> usize;
}
const SIGTERM: i32 = 15;
const SIG_IGN: usize = 1;

/// Starts a child that only waits, and prints its pid as `child: …`.
fn fork_idle() {
    // SAFETY: the process has one thread, and the child makes system calls only.
    match unsafe { fork() } {
        0 => loop {
            rustix::event::pause();
        },
        -1 => eprintln!("child: {}", std::io::Error::last_os_error()),
        pid => eprintln!("child: {pid}"),
    }
}

/// Waits for the companion's pid, which its cgroup shows though `/proc` does not,
/// and sends it SIGKILL; prints `kill companion <pid>: …`.
fn kill_companion() {
    for _ in 0..100 {
        let pids = fs::read_to_string("/sys/fs/cgroup/companion/cgroup.procs").unwrap_or_default();
        if let Some(pid) = pids.lines().find_map(|pid| rustix::process::Pid::from_raw(pid.parse().ok()?)) {
            return match kill_process(pid, Signal::KILL) {
                Ok(()) => eprintln!("kill companion {pid}: killed"),
                Err(e) => eprintln!("kill companion {pid}: {}", std::io::Error::from(e)),
            };
        }
        thread::sleep(Duration::from_millis(100));
    }
    eprintln!("kill companion: none found");
}

/// `key:` and what `path` holds, trimmed.
fn show(key: &str, path: &str) {
    match fs::read_to_string(path) {
        Ok(value) => eprintln!("{key}: {}", value.trim()),
        Err(e) => eprintln!("{key}: {e}"),
    }
}

fn create(path: &str) {
    match fs::File::create_new(path) {
        Ok(_) => eprintln!("create {path}: created"),
        Err(e) => eprintln!("create {path}: {e}"),
    }
}
