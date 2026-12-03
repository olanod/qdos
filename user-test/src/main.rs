//! Stands in for the user process in development images: reports on stderr, one
//! fact per line, what it was given and what it can reach, then each message its
//! connection brings, and stays in `/qdos` until it is killed. The smoke tests
//! read all of it from the serial console.

use std::{
    collections::BTreeMap,
    fmt::Display,
    fs,
    io::IoSliceMut,
    iter,
    mem::MaybeUninit,
    os::{
        fd::{AsFd, AsRawFd, FromRawFd, OwnedFd},
        unix::{fs::MetadataExt, net::UnixStream},
    },
    thread,
    time::Duration,
};

use qdos_system_api::{
    Event, FromUser, MAX_TO_USER, ToUser, VERSION, decode, display, encode, input, network, storage, system,
};
use rustix::{
    event::{PollFd, PollFlags, poll},
    fs::OFlags,
    net::{self, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendFlags},
};
use rusty_input::{Device, DeviceId, INPUT_EVENT_SIZE, InputEvent, KeyState, codes};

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
    // Devices come only as descriptors: the nodes are root's.
    let event = |entry: fs::DirEntry| entry.file_name().to_str()?.strip_prefix("event")?.parse::<u32>().ok();
    let first = fs::read_dir("/dev/input").ok().and_then(|dir| dir.flatten().filter_map(event).min());
    match first.map(|n| format!("/dev/input/event{n}")) {
        Some(path) => match fs::File::open(&path) {
            Ok(_) => eprintln!("open {path}: opened"),
            Err(e) => eprintln!("open {path}: {e}"),
        },
        None => eprintln!("open /dev/input/event*: none"),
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
/// gets as `got: …` and each key pressed or released on a device it was given as
/// `read: …`, until the connection closes. Then reads each device once more:
/// by then the daemon has revoked them all.
fn talk(connection: &OwnedFd) {
    if let Err(e) = net::send(connection, &encode(&FromUser::Hello { version: VERSION }), SendFlags::NOSIGNAL) {
        return eprintln!("got: error {e}");
    }
    let mut buf = vec![0; MAX_TO_USER];
    // By id, each with whether it is still read: one that failed is only held.
    let mut devices: BTreeMap<u32, (Device, bool)> = BTreeMap::new();
    loop {
        let polled: Vec<u32> = devices.iter().filter(|(_, (_, read))| *read).map(|(id, _)| *id).collect();
        let fds = iter::once(connection.as_fd()).chain(polled.iter().map(|id| devices[id].0.as_fd()));
        let mut fds: Vec<_> = fds.map(|fd| PollFd::from_borrowed_fd(fd, PollFlags::IN)).collect();
        if let Err(e) = poll(&mut fds, None) {
            return eprintln!("got: error {e}");
        }
        let ready: Vec<bool> = fds.iter().map(|fd| !fd.revents().is_empty()).collect();
        // The connection first: at a stop, `Stopping` is sent before the revoke.
        if ready[0] && !receive(connection, &mut buf, &mut devices) {
            break;
        }
        for (id, _) in polled.iter().zip(&ready[1..]).filter(|(_, ready)| **ready) {
            if let Some((device, read)) = devices.get_mut(id) {
                *read = read_keys(*id, device);
            }
        }
    }
    for (id, (device, _)) in devices {
        match rustix::io::read(&device, &mut [0; INPUT_EVENT_SIZE]) {
            Ok(len) => eprintln!("read: input {id}: {len} bytes"),
            Err(e) => eprintln!("read: input {id}: {}", std::io::Error::from(e)),
        }
    }
}

/// Receives and prints one message, and keeps the device it gives. False at the
/// connection's end.
fn receive(connection: &OwnedFd, buf: &mut [u8], devices: &mut BTreeMap<u32, (Device, bool)>) -> bool {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let flags = RecvFlags::TRUNC | RecvFlags::CMSG_CLOEXEC;
    let received = match net::recvmsg(connection, &mut [IoSliceMut::new(buf)], &mut control, flags) {
        Ok(received) => received,
        Err(e) => {
            eprintln!("got: error {e}");
            return false;
        }
    };
    let mut fds: Vec<OwnedFd> = control
        .drain()
        .flat_map(|msg| match msg {
            RecvAncillaryMessage::ScmRights(fds) => fds.collect(),
            _ => Vec::new(),
        })
        .collect();
    if fds.len() > 1 || received.flags.contains(ReturnFlags::CTRUNC) {
        eprintln!("got: error: more than one descriptor");
    }
    let msg = match received.bytes {
        0 => return false,
        len if len > buf.len() => Err(format!("{len} bytes, over {MAX_TO_USER}")),
        len => decode(&buf[..len]).map_err(|e| format!("undecodable: {e}")),
    };
    let msg = match msg {
        Ok(msg) => msg,
        Err(e) => {
            eprintln!("got: {e}");
            return true;
        }
    };
    match (&msg, fds.pop()) {
        (ToUser::Event(Event::Input(input::Event::DeviceAdded(info))), Some(fd)) => {
            let access = match rustix::fs::fcntl_getfl(&fd).map(|flags| flags & OFlags::RWMODE) {
                Ok(OFlags::RDONLY) => "read-only".to_string(),
                Ok(OFlags::WRONLY) => "write-only".into(),
                Ok(_) => "read-write".into(),
                Err(e) => e.to_string(),
            };
            // A new open file of the device is one no revoke would reach.
            let again = match fs::File::open(format!("/proc/self/fd/{}", fd.as_raw_fd())) {
                Ok(_) => "opened".to_string(),
                Err(e) => e.to_string(),
            };
            match Device::from_fd(DeviceId(info.id.0), fd) {
                Ok(device) => {
                    let name = &device.info().name;
                    eprintln!("got: {}; descriptor: {access}, {name:?}; opened again: {again}", line(&msg));
                    devices.insert(info.id.0, (device, true));
                }
                Err(e) => eprintln!("got: {}; descriptor: {access}, {e}", line(&msg)),
            }
        }
        (ToUser::Event(Event::Input(input::Event::DeviceAdded(_))), None) => {
            eprintln!("got: error: {} came without a descriptor", line(&msg))
        }
        (_, Some(_)) => eprintln!("got: error: {} came with a descriptor", line(&msg)),
        (_, None) => {
            match msg {
                ToUser::Event(Event::Input(input::Event::DeviceRemoved(id))) => drop(devices.remove(&id.0)),
                // The state that follows replaces what was known.
                ToUser::Lagged => devices.clear(),
                _ => {}
            }
            eprintln!("got: {}", line(&msg));
        }
    }
    true
}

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
