//! Stands in for the user process in development images: reports on stderr, one
//! fact per line, what it was given and what it can reach, then each message its
//! connection brings, and stays in `/qdos` until it is killed. The smoke tests
//! read all of it from the serial console.

use std::{
    fmt::Display,
    fs,
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::{fs::MetadataExt, net::UnixStream},
    },
    thread,
    time::Duration,
};

use qdos_system_api::{
    Event, FromUser, MAX_TO_USER, ToUser, VERSION, decode, display, encode, input, network, storage, system,
};
use rustix::net::{self, RecvFlags, SendFlags};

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
    talk(&unsafe { OwnedFd::from_raw_fd(3) });
    loop {
        thread::park();
    }
}

/// Says Hello, now that the state holds the root, and prints each message it
/// gets as `got: …` until the connection closes.
fn talk(connection: &OwnedFd) {
    if let Err(e) = net::send(connection, &encode(&FromUser::Hello { version: VERSION }), SendFlags::NOSIGNAL) {
        return eprintln!("got: error {e}");
    }
    let mut buf = vec![0; MAX_TO_USER];
    loop {
        match net::recv(connection, &mut buf, RecvFlags::TRUNC) {
            Ok((_, 0)) => return,
            Ok((_, len)) if len > buf.len() => eprintln!("got: {len} bytes, over {MAX_TO_USER}"),
            Ok((len, _)) => match decode(&buf[..len]) {
                Ok(msg) => eprintln!("got: {}", line(&msg)),
                Err(e) => eprintln!("got: undecodable: {e}"),
            },
            Err(e) => return eprintln!("got: error {e}"),
        }
    }
}

/// `msg` in short, the same on every boot of a board.
fn line(msg: &ToUser) -> String {
    let event = match msg {
        ToUser::Hello { version } => return format!("hello {version}"),
        ToUser::Reply { id, reply } => return format!("reply {id}: {reply:?}"),
        ToUser::Lagged => return "lagged".into(),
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
        Event::Input(input::Event::Key(key)) => format!("key {} {:?}", key.code, key.state),
    }
}

/// `key:` and each of `values` after a space.
fn report<T: Display>(key: &str, values: impl IntoIterator<Item = T>) {
    eprintln!("{key}:{}", values.into_iter().map(|v| format!(" {v}")).collect::<String>());
}

fn create(path: &str) {
    match fs::File::create_new(path) {
        Ok(_) => eprintln!("create {path}: created"),
        Err(e) => eprintln!("create {path}: {e}"),
    }
}
