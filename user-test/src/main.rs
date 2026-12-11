//! Stands in for an app in development images: reports on stderr, one
//! fact per line, what it was given and what it can reach, then each message its
//! connection brings and what the devices and leases it was given allow, and
//! stays in `/qdos` until it is killed. The smoke tests read all of it from the
//! serial console. With `qd.user-test=second-hello`, `=exit` or `=oom` on the
//! kernel command line it forks a child that only waits, then breaks the protocol,
//! exits once it has the state, or fills memory until it is killed; each run that
//! the daemon starts again does the same. With `=ignore-term` it ignores
//! SIGTERM, which leaves the stop its kill; with `=flood` it does so too, and
//! writes to its stderr without pause; with `=companion` it tries to kill the
//! companion process; with `=unready` it never says it is ready.
//! `qd.user-test=<app>:<word>` is for the app `<app>` alone. On each conduit it is
//! given it sends its app's name, and prints each name the app at the other end
//! sends.

use std::{
    collections::BTreeMap,
    fmt::Display,
    fs, iter,
    ops::ControlFlow,
    os::{
        fd::{AsFd, AsRawFd, FromRawFd, OwnedFd},
        unix::{fs::MetadataExt, net::UnixStream},
    },
    thread,
    time::Duration,
};

use conduits::{Conduit, Error, Message, TrySend};
use qdos_system_api::{AppEnd, Event, FromUser, ToUser, VERSION, apps, display, input, network, storage, system};
use rustix::{
    event::{PollFd, PollFlags, poll},
    fs::OFlags,
};
use rusty_drm::ModeInfo;
use rusty_input::{Device, DeviceId, INPUT_EVENT_SIZE, InputEvent, KeyState, codes};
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
    match unsafe { rustix::thread::unshare_unsafe(rustix::thread::UnshareFlags::NEWUSER) } {
        Ok(()) => eprintln!("unshare user namespace: created"),
        Err(e) => eprintln!("unshare user namespace: {}", std::io::Error::from(e)),
    }
    eprintln!("inside /qdos");
    // SAFETY: fd 3 is the connection the daemon started it with, owned by nothing else.
    match AppEnd::try_from(unsafe { OwnedFd::from_raw_fd(3) }) {
        Ok(connection) => talk(&connection),
        Err(e) => eprintln!("got: error {e}"),
    }
    loop {
        thread::park();
    }
}

/// Says Hello, now that the state holds the root, and Ready once it has the state.
/// Prints each message it gets as `got: …`, and as `read: …` each key pressed or
/// released on a device it was given and each name another app sent on a conduit,
/// until the connection closes. Then reads each device once more, and sets each
/// lease's mode again: by then the daemon has taken them all back.
fn talk(connection: &AppEnd) {
    let hello = FromUser::Hello { version: VERSION };
    if let Err(e) = connection.send(&hello, &[]) {
        return eprintln!("got: error {e}");
    }
    let app = app_name();
    let test = Test::asked(&app);
    match test {
        Some(Test::SecondHello) => {
            fork_idle();
            if let Err(e) = connection.send(&hello, &[]) {
                eprintln!("got: error {e}");
            }
        }
        // It exits at `system ready`.
        Some(Test::Exit) => fork_idle(),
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
        Some(Test::Unready) | None => {}
    }
    let at_ready = match test {
        Some(Test::Exit) => AtReady::Exit,
        Some(Test::Unready) => AtReady::Silent,
        _ => AtReady::Say,
    };
    let mut given = Given::default();
    loop {
        let polled: Vec<u32> = given.devices.iter().filter(|(_, (_, read))| *read).map(|(id, _)| *id).collect();
        let devices = polled.iter().map(|id| given.devices[id].0.as_fd());
        // The conduits only wake the loop: each is read at every round.
        let fds = iter::once(connection.as_fd()).chain(devices).chain(given.conduits.values().map(AsFd::as_fd));
        let mut fds: Vec<_> = fds.map(|fd| PollFd::from_borrowed_fd(fd, PollFlags::IN)).collect();
        if let Err(e) = poll(&mut fds, None) {
            return eprintln!("got: error {e}");
        }
        let ready: Vec<bool> = fds.iter().map(|fd| !fd.revents().is_empty()).collect();
        // The connection first: at a stop, `Stopping` is sent before the revoke.
        if ready[0] && receive(connection, &mut given, &app, at_ready).is_break() {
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
        .and_then(|dumb| rusty_drm::add_fb(lease, width, height, &dumb).map_err(|e| format!("framebuffer: {e}")))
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

/// Receives and prints one message, and keeps the device, lease or conduit it
/// gives; on a conduit it sends `app`, its app's name. At `system ready`, the last
/// of the state in the order of its keys, does what `at_ready` says; after a
/// `Lagged` again, which changes nothing. Breaks at the connection's end.
fn receive(connection: &AppEnd, given: &mut Given, app: &str, at_ready: AtReady) -> ControlFlow<()> {
    let (msg, mut fds) = match connection.try_recv() {
        Ok(Some(received)) => received,
        Ok(None) => return ControlFlow::Continue(()),
        Err(Error::Closed) => return ControlFlow::Break(()),
        Err(e @ Error::Io(_)) => {
            eprintln!("got: error {e}");
            return ControlFlow::Break(());
        }
        // Any other is about one message, which is lost alone: the next still comes.
        Err(e) => {
            eprintln!("got: error: {e}");
            return ControlFlow::Continue(());
        }
    };
    let ready = matches!(msg, ToUser::Event(Event::System(system::Event::Ready)));
    if ready
        && at_ready == AtReady::Say
        && let Err(e) = connection.send(&FromUser::Ready, &[])
    {
        eprintln!("got: error {e}");
    }
    match (&msg, fds.pop()) {
        (ToUser::Event(Event::Input(input::Event::DeviceAdded(info))), Some(fd)) => {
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
                    eprintln!("got: {}; descriptor: {access}, {name:?}; opened again: {again}", line(&msg));
                    given.devices.insert(info.id.0, (device, true));
                }
                Err(e) => eprintln!("got: {}; descriptor: {access}, {e}", line(&msg)),
            }
        }
        (ToUser::Event(Event::Display(display::Event::Ready(info))), Some(fd)) => {
            let (held, target) = holds(&fd);
            let set = set_mode(&fd, target);
            eprintln!("got: {}; lease: {held}; {set}; opened again: {}", line(&msg), open_again(&fd));
            given.leases.insert(info.card.clone(), Lease { fd, target });
        }
        (ToUser::ConduitOpened(other), Some(end)) => {
            // The conduit it replaces is read first, as far as it goes.
            if let Some(old) = given.conduits.remove(other) {
                read_greetings(other, &old);
            }
            match Greetings::try_from(end) {
                Ok(conduit) => {
                    let sent = match conduit.try_send(&Greeting(app.into()), &[]) {
                        Ok(TrySend::Sent) => format!("sent {app:?}"),
                        Ok(TrySend::Full) => "send: full".into(),
                        Err(e) => format!("send: {e}"),
                    };
                    eprintln!("got: {}; {sent}", line(&msg));
                    given.conduits.insert(other.clone(), conduit);
                }
                Err(e) => eprintln!("got: {}; {e}", line(&msg)),
            }
        }
        (
            ToUser::Event(Event::Input(input::Event::DeviceAdded(_)) | Event::Display(display::Event::Ready(_)))
            | ToUser::ConduitOpened(_),
            None,
        ) => eprintln!("got: error: {} came without a descriptor", line(&msg)),
        (_, Some(_)) => eprintln!("got: error: {} came with a descriptor", line(&msg)),
        (_, None) => {
            match msg {
                ToUser::Event(Event::Input(input::Event::DeviceRemoved(id))) => drop(given.devices.remove(&id.0)),
                ToUser::Event(Event::Display(display::Event::Lost { ref card })) => drop(given.leases.remove(card)),
                // The state that follows replaces what was known; the conduits stay.
                ToUser::Lagged => {
                    given.devices.clear();
                    given.leases.clear();
                }
                _ => {}
            }
            eprintln!("got: {}", line(&msg));
        }
    }
    if ready && at_ready == AtReady::Exit {
        std::process::exit(0);
    }
    ControlFlow::Continue(())
}

/// Prints, as `read: …`, each name the app `other` sent on `conduit` that waits, up
/// to `READS` of them, so that a chatty app cannot hold up the connection; false
/// once the conduit is closed or broken.
fn read_greetings(other: &apps::Name, conduit: &Greetings) -> bool {
    for _ in 0..READS {
        match conduit.try_recv() {
            Ok(Some((Greeting(name), _))) => eprintln!("read: conduit {other}: {name:?}"),
            Ok(None) => break,
            Err(e @ (Error::Closed | Error::Io(_))) => {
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
    let mut events = [InputEvent::default(); 16];
    loop {
        match device.read_pending(&mut events) {
            Ok(0) => return true,
            Ok(n) => {
                for event in events[..n].iter().filter(|e| e.kind == codes::EV_KEY) {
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

/// `msg` in short, the same on every boot of a board.
fn line(msg: &ToUser) -> String {
    let event = match msg {
        ToUser::Hello { version } => return format!("hello {version}"),
        ToUser::Reply { id, reply } => return format!("reply {id}: {reply:?}"),
        ToUser::Lagged => return "lagged".into(),
        ToUser::ConduitOpened(other) => return format!("conduit {other} opened"),
        ToUser::Event(event) => event,
    };
    let state = |connected| if connected { "connected" } else { "disconnected" };
    match event {
        Event::System(system::Event::Ready) => "system ready".into(),
        Event::System(system::Event::Stopping) => "system stopping".into(),
        Event::Storage(storage::Event::Root(root)) => format!("root {} at {}", root.part.name, root.mount_point),
        Event::Network(network::Event::InterfaceUp(i)) => format!("interface {} up", i.name),
        Event::Network(network::Event::LinkChanged(i)) => format!("interface {} link {:?}", i.name, i.link_state),
        Event::Network(network::Event::InterfaceDown(name)) => format!("interface {name} down"),
        Event::Network(network::Event::Connected { interface }) => format!("connected {interface}"),
        Event::Display(display::Event::Ready(info)) => {
            let connectors: Vec<_> =
                info.connectors.iter().map(|c| format!("{} {}", c.name, state(c.connected))).collect();
            format!("display {} ready: {}", info.card, connectors.join(", "))
        }
        Event::Display(display::Event::ConnectorChanged(c)) => format!("connector {} {}", c.name, state(c.connected)),
        Event::Display(display::Event::Lost { card }) => format!("display {card} lost"),
        Event::Input(input::Event::DeviceAdded(d)) => {
            format!("input {} added: {} {:?}", d.id.0, format!("{:?}", d.kind).to_lowercase(), d.name)
        }
        Event::Input(input::Event::DeviceRemoved(id)) => format!("input {} removed", id.0),
        Event::Apps(apps::Event::Running(app)) => format!("app {app} running"),
        Event::Apps(apps::Event::Ended(app)) => format!("app {app} ended"),
    }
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
/// behind, then break the protocol, exit, or fill memory; or outlast the stop's
/// SIGTERM, filling the log or not; or try to kill the companion; or never say it
/// is ready.
enum Test {
    SecondHello,
    Exit,
    Oom,
    IgnoreTerm,
    Flood,
    Companion,
    Unready,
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
            "oom" => Test::Oom,
            "ignore-term" => Test::IgnoreTerm,
            "flood" => Test::Flood,
            "companion" => Test::Companion,
            "unready" => Test::Unready,
            word => {
                eprintln!("qd.user-test: error: unknown word {word:?}");
                return None;
            }
        };
        Some(test)
    }
}

/// The name of its app, which names its program.
fn app_name() -> String {
    let program = std::env::args().next().unwrap_or_default();
    program.rsplit('/').next().unwrap_or_default().to_owned()
}

/// What it does at `system ready`: says it is ready, says nothing, or exits.
#[derive(Clone, Copy, PartialEq)]
enum AtReady {
    Say,
    Silent,
    Exit,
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
            return match rustix::process::kill_process(pid, rustix::process::Signal::KILL) {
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
