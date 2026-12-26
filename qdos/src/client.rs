//! An app's end of its connection, after the Hellos: each message an [`Update`].

use std::{
    fmt, io,
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd},
    sync::atomic::{AtomicU32, Ordering},
};

use rustix::io::{FdFlags, fcntl_setfd};

use crate::{AppEnd, FromUser, Request, ToUser, Update, VERSION};

/// Where the system puts an app's end of its connection.
pub const CONNECTION_FD: RawFd = 3;

/// An app's connection to the system.
///
/// `ready` and `request` block while the socket is full, which takes hundreds of
/// unread messages. The system stops reading an app that does not read what it is
/// sent, so an app that only sends blocks for good.
#[derive(Debug)]
pub struct System {
    conduit: AppEnd,
    /// The next request's id.
    ids: AtomicU32,
}

impl System {
    /// Takes `fd`, the connection the system started the process with at
    /// [`CONNECTION_FD`], says Hello and waits for the system's. Fails unless `fd` is
    /// a Unix `SOCK_SEQPACKET` socket, and with [`Error::Version`] if the system's
    /// Hello is of another version. The system checks the app's Hello first, and
    /// closes a connection of another version without its own, which reads
    /// [`Error::Closed`].
    ///
    /// The connection is closed on exec: no program the app starts holds it.
    pub fn connect(fd: OwnedFd) -> Result<Self, Error> {
        let conduit = connection(fd)?;
        conduit.send(&HELLO)?;
        hello(conduit.recv()?)?;
        Ok(System { conduit, ids: AtomicU32::new(0) })
    }

    /// The next update, waiting for one.
    pub fn next(&self) -> Result<Update, Error> {
        update(self.conduit.recv()?)
    }

    /// The next update, if one is there.
    pub fn try_next(&self) -> Result<Option<Update>, Error> {
        self.conduit.try_recv()?.map(update).transpose()
    }

    /// Says the app is ready: a trial commits once every essential app is. Not
    /// answered, and a second changes nothing.
    pub fn ready(&self) -> Result<(), Error> {
        Ok(self.conduit.send(&FromUser::Ready)?)
    }

    /// Asks the system for `request`, and returns its id, which the
    /// [`Update::Reply`] to it has.
    pub fn request(&self, request: Request) -> Result<u32, Error> {
        let id = self.ids.fetch_add(1, Ordering::Relaxed);
        self.conduit.send(&FromUser::Request { id, request })?;
        Ok(id)
    }
}

impl AsFd for System {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.conduit.as_fd()
    }
}

impl AsRawFd for System {
    fn as_raw_fd(&self) -> RawFd {
        self.conduit.as_raw_fd()
    }
}

/// Why the connection ended. Each error ends it: the system and its apps are one
/// build, so a message this client cannot take is a bug.
#[derive(Debug)]
pub enum Error {
    /// The system closed the connection.
    Closed,
    /// The system's Hello is of this version, not [`VERSION`].
    Version(u32),
    /// The system sent what this client cannot take, as described: a message over
    /// its limits or that does not decode, or one out of the protocol.
    Unexpected(String),
    /// The connection failed, or what `connect` was given is no Unix
    /// `SOCK_SEQPACKET` socket.
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Closed => write!(f, "the system closed the connection"),
            Error::Version(version) => write!(f, "the system speaks version {version}, not {VERSION}"),
            Error::Unexpected(what) => write!(f, "the system sent {what}"),
            Error::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            Error::Closed | Error::Version(_) | Error::Unexpected(_) => None,
        }
    }
}

impl From<conduits::Error> for Error {
    fn from(e: conduits::Error) -> Self {
        match e {
            conduits::Error::Closed => Error::Closed,
            conduits::Error::Io(e) => Error::Io(e),
            e => Error::Unexpected(e.to_string()),
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

pub(crate) const HELLO: FromUser = FromUser::Hello { version: VERSION };

/// `fd` as the app's end, closed on exec.
pub(crate) fn connection(fd: OwnedFd) -> Result<AppEnd, Error> {
    let conduit = AppEnd::try_from(fd)?;
    fcntl_setfd(&conduit, FdFlags::CLOEXEC).map_err(io::Error::from)?;
    Ok(conduit)
}

/// Whether the system's first message is its Hello, of this version.
pub(crate) fn hello(msg: ToUser) -> Result<(), Error> {
    match msg {
        ToUser::Hello { version: VERSION } => Ok(()),
        ToUser::Hello { version } => Err(Error::Version(version)),
        ToUser::Update(update) => Err(Error::Unexpected(format!("{update:?} before its Hello"))),
    }
}

/// A message after the Hello: an update, never a second Hello.
pub(crate) fn update(msg: ToUser) -> Result<Update, Error> {
    match msg {
        ToUser::Update(update) => Ok(update),
        ToUser::Hello { .. } => Err(Error::Unexpected("a second Hello".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Event, Power, Reply, SystemEnd, apps, display, input, system};
    use rustix::{
        io::{fcntl_getfd, read, write},
        net::{AddressFamily, SocketFlags, SocketType, socketpair},
        pipe::{PipeFlags, pipe_with},
    };

    /// An app's end, not closed on exec, as the system starts it with, and the
    /// system's end.
    fn pair() -> (OwnedFd, SystemEnd) {
        let (app, sys) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::empty(), None).unwrap();
        (app, SystemEnd::try_from(sys).unwrap())
    }

    /// An app's `System`, and the system's end, after the Hellos.
    fn connected() -> (System, SystemEnd) {
        let (app, sys) = pair();
        sys.send(&ToUser::Hello { version: VERSION }).unwrap();
        let app = System::connect(app).unwrap();
        assert_eq!(sys.recv().unwrap(), HELLO);
        (app, sys)
    }

    /// A pipe that never blocks: its read end, and its write end.
    fn pipe() -> (OwnedFd, OwnedFd) {
        pipe_with(PipeFlags::NONBLOCK | PipeFlags::CLOEXEC).unwrap()
    }

    fn system_ready() -> ToUser {
        ToUser::Update(Update::Event(Event::System(system::Event::Ready)))
    }

    /// The connection a program the app starts would inherit is closed on exec.
    #[test]
    fn the_connection_is_closed_on_exec() {
        let (app, sys) = pair();
        assert!(!fcntl_getfd(&app).unwrap().contains(FdFlags::CLOEXEC));
        sys.send(&ToUser::Hello { version: VERSION }).unwrap();
        let app = System::connect(app).unwrap();
        assert!(fcntl_getfd(&app).unwrap().contains(FdFlags::CLOEXEC));
    }

    /// The app's Hello goes first; the system's of another version, or a first
    /// message that is no Hello, fails the handshake. So does a descriptor that is
    /// no connection.
    #[test]
    fn the_handshake_wants_the_system_hello_of_this_version() {
        let refused = |first: ToUser| {
            let (app, sys) = pair();
            sys.send(&first).unwrap();
            let e = System::connect(app).unwrap_err();
            assert_eq!(sys.recv().unwrap(), HELLO);
            e
        };
        let newer = refused(ToUser::Hello { version: VERSION + 1 });
        assert!(matches!(newer, Error::Version(v) if v == VERSION + 1), "{newer}");
        assert!(matches!(refused(ToUser::Update(Update::Lagged)), Error::Unexpected(_)));
        assert!(matches!(refused(system_ready()), Error::Unexpected(_)));
        assert!(matches!(System::connect(pipe().1), Err(Error::Io(_))));
    }

    /// A system that closes before its Hello fails the handshake as `Closed`.
    #[test]
    fn closed_before_the_hello() {
        let (app, sys) = pair();
        drop(sys);
        assert!(matches!(System::connect(app), Err(Error::Closed)));
    }

    /// Each descriptor comes in the update it was sent in.
    #[test]
    fn each_descriptor_comes_in_its_update() {
        let (app, sys) = connected();
        let [(r0, w0), (r1, w1), (r2, w2)] = [pipe(), pipe(), pipe()];
        let (id, name, kind) = (input::DeviceId(3), "keys".into(), input::DeviceKind::Keyboard);
        let keys = input::DeviceInfo { id, name, kind, glasses: None };
        let card0 = display::DisplayInfo { card: "card0".into(), connectors: vec![] };
        let vos = apps::Name::try_from("vos".to_string()).unwrap();
        for update in [
            Update::Input { info: keys, fd: w0 },
            Update::Display { info: card0, lease: w1 },
            Update::Conduit { app: vos, world: true, says: false, socket: w2 },
        ] {
            sys.send(&ToUser::Update(update)).unwrap();
        }
        let fds = [app.next().unwrap(), app.next().unwrap(), app.next().unwrap()].map(|update| match update {
            Update::Input { info, fd } if info.id == input::DeviceId(3) => fd,
            Update::Display { info, lease } if info.card == "card0" => lease,
            Update::Conduit { app, world: true, socket, .. } if &*app == "vos" => socket,
            update => panic!("{update:?}"),
        });
        // Each writes into its own pipe, and is its last writer.
        for (i, (fd, reader)) in fds.into_iter().zip([r0, r1, r2]).enumerate() {
            assert_eq!(write(&fd, &[i as u8]), Ok(1));
            drop(fd);
            let mut byte = [0xff];
            assert_eq!(read(&reader, &mut byte), Ok(1));
            assert_eq!((byte, read(&reader, &mut byte)), ([i as u8], Ok(0)));
        }
    }

    #[test]
    fn a_second_hello_is_an_error() {
        let (app, sys) = connected();
        sys.send(&ToUser::Hello { version: VERSION }).unwrap();
        assert!(matches!(app.next(), Err(Error::Unexpected(_))));
    }

    /// `try_next` never waits.
    #[test]
    fn try_next_takes_what_is_there() {
        let (app, sys) = connected();
        assert!(matches!(app.try_next(), Ok(None)));
        sys.send(&system_ready()).unwrap();
        assert!(matches!(app.try_next(), Ok(Some(Update::Event(Event::System(system::Event::Ready))))));
        assert!(matches!(app.try_next(), Ok(None)));
    }

    /// Once the system closes, what it sent before still comes, then every receive
    /// says `Closed`.
    #[test]
    fn closed_is_final() {
        let (app, sys) = connected();
        sys.send(&ToUser::Update(Update::Lagged)).unwrap();
        drop(sys);
        assert!(matches!(app.next(), Ok(Update::Lagged)));
        assert!(matches!(app.try_next(), Err(Error::Closed)));
        assert!(matches!(app.next(), Err(Error::Closed)));
    }

    /// Each request has an id of its own, and `Ready` goes as it is.
    #[test]
    fn requests_have_ids() {
        let (app, sys) = connected();
        assert_eq!(app.request(Request::Power(Power::Reboot)).unwrap(), 0);
        app.ready().unwrap();
        assert_eq!(app.request(Request::File(Default::default())).unwrap(), 1);
        let sent: Vec<_> = (0..3).map(|_| sys.recv().unwrap()).collect();
        let expected = [
            FromUser::Request { id: 0, request: Request::Power(Power::Reboot) },
            FromUser::Ready,
            FromUser::Request { id: 1, request: Request::File(Default::default()) },
        ];
        assert_eq!(sent, expected);
        sys.send(&ToUser::Update(Update::Reply { id: 1, reply: Reply::Refused })).unwrap();
        assert!(matches!(app.next(), Ok(Update::Reply { id: 1, reply: Reply::Refused })));
    }
}
