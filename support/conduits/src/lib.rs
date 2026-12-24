//! Typed channels between qdos processes. A [`Conduit`] is one end of a
//! `SOCK_SEQPACKET` socket: each message is one datagram, encoded with postcard. The
//! descriptors a message carries are fields of it ([`fd`]), and come with it
//! (`SCM_RIGHTS`). A message type sets its limits ([`Message`]), and both ends take
//! them from the one type.
//!
//! ```
//! use std::{fs::File, io::Read};
//!
//! use conduits::{Conduit, Message};
//! use serde::{Deserialize, Serialize};
//!
//! #[derive(Debug, PartialEq, Serialize, Deserialize)]
//! enum Ask {
//!     Time,
//!     Log,
//! }
//!
//! impl Message for Ask {
//!     /// A variant.
//!     const MAX_LEN: usize = 1;
//! }
//!
//! #[derive(Debug, Serialize, Deserialize)]
//! enum Answer {
//!     Time { seconds: u64 },
//!     Log(#[serde(with = "conduits::fd")] File),
//! }
//!
//! impl Message for Answer {
//!     /// A variant, and a `u64` of up to 10 bytes.
//!     const MAX_LEN: usize = 11;
//!     /// The log.
//!     const MAX_FDS: usize = 1;
//! }
//!
//! let (app, system) = Conduit::<Ask, Answer>::pair()?;
//! app.send(&Ask::Time)?;
//! assert_eq!(system.recv()?, Ask::Time);
//! system.send(&Answer::Time { seconds: 7 })?;
//! assert!(matches!(app.recv()?, Answer::Time { seconds: 7 }));
//! system.send(&Answer::Log(File::open("/proc/self/stat")?))?;
//! let Answer::Log(mut log) = app.recv()? else { panic!("no log") };
//! log.read_to_string(&mut String::new())?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! What the other end sends is untrusted. A datagram over its type's limits, with
//! more descriptors than it may carry, or that does not decode whole, or whose
//! descriptors are not each taken by one field, is an error for that message alone,
//! never a partial value: its descriptors are closed, and the next message still
//! comes.
//!
//! [`Conduit::try_send`] and [`Conduit::try_recv`] never wait: each passes
//! `MSG_DONTWAIT`, and none relies on the socket's `O_NONBLOCK`, which another
//! holder of the socket can change. [`Conduit::send`] and [`Conduit::recv`] wait in
//! `poll`. One end can send and receive at once, from two threads or one `select!`.
//! A runtime drives a conduit through its descriptor ([`AsFd`]): under tokio it goes
//! in an `AsyncFd`, and a `try_` call is made again each time the socket is ready,
//! as the feature `tokio` has `conduits::tokio` do. A message to be tried again can
//! be encoded and checked once, as a [`Datagram`].

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::{
    fmt,
    io::{self, IoSlice, IoSliceMut},
    marker::PhantomData,
    mem::MaybeUninit,
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd},
    sync::{Mutex, PoisonError},
};

use rustix::{
    event::{PollFd, PollFlags, poll},
    io::Errno,
    net::{
        AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
        SendAncillaryMessage, SendFlags, SocketFlags, SocketType, recvmsg, sendmsg, socketpair, sockopt,
    },
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeOwned};

use fd::{Table, scope};

/// The ceiling of [`Message::MAX_LEN`]: 64 KiB, which a socket's default buffer
/// holds three times.
pub const LEN_CEILING: usize = 64 << 10;
/// The ceiling of [`Message::MAX_FDS`].
pub const FDS_CEILING: usize = 8;

/// A type one datagram carries, with its limits. A conduit of a type over the
/// ceilings, [`LEN_CEILING`] and [`FDS_CEILING`], fails to build once its code is
/// generated (`cargo check` and clippy pass it):
///
/// ```compile_fail
/// #[derive(serde::Serialize, serde::Deserialize)]
/// struct Huge;
///
/// impl conduits::Message for Huge {
///     const MAX_LEN: usize = conduits::LEN_CEILING + 1;
/// }
///
/// let _ = conduits::Conduit::<Huge, Huge>::pair();
/// ```
///
/// Decoding one must take no more than its length, so the type must not be
/// recursive, nor hold a sequence or map whose elements encode to nothing: a
/// `Vec<()>` of five bytes claims billions of elements, and the reader decodes each.
pub trait Message: Serialize + DeserializeOwned {
    /// The most bytes one may encode to: from 1 to [`LEN_CEILING`].
    const MAX_LEN: usize;
    /// The most descriptor fields one holds ([`fd`]), up to [`FDS_CEILING`].
    const MAX_FDS: usize = 0;
}

const fn fits<M: Message>() -> bool {
    1 <= M::MAX_LEN && M::MAX_LEN <= LEN_CEILING && M::MAX_FDS <= FDS_CEILING
}

/// One end of a `SOCK_SEQPACKET` socket, which sends `S` and receives `R`.
pub struct Conduit<S, R> {
    socket: OwnedFd,
    /// What a receive works in, locked for that one call and never across a wait.
    incoming: Mutex<Incoming>,
    types: PhantomData<fn(S) -> R>,
}

struct Incoming {
    /// Room for the longest `R`, made at the first receive: an end that never
    /// receives, such as one handed to another process, never makes it.
    buf: Vec<u8>,
    /// Room for `R`'s descriptors, and maybe a few more.
    control: Vec<MaybeUninit<u8>>,
    /// A receive said [`Error::Closed`].
    closed: bool,
}

/// What [`Conduit::try_send`] or [`Conduit::try_send_datagram`] did with a message.
#[must_use = "a full socket took nothing: the message is still to be sent"]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrySend {
    Sent,
    /// The socket is full, and nothing was sent.
    Full,
}

/// Why a message did not go or come. Each but `Closed` and `Io` is about that one
/// message, and the conduit stays usable.
#[derive(Debug)]
pub enum Error {
    /// The other end closed, or sent an empty datagram, which reads as a close. Once a
    /// receive says so, every later receive does. After a send says so, what the other
    /// end sent before it closed can still be received.
    Closed,
    /// A message of `len` bytes, over its type's `max`.
    TooLarge { len: usize, max: usize },
    /// More descriptors than its type's `max`.
    TooManyFds { max: usize },
    /// A message that encodes to nothing, which would read as a close.
    EmptyMessage,
    Encode(postcard::Error),
    Decode(DecodeError),
    /// The socket failed; or a descriptor of this one message could not be copied
    /// (such as at `EMFILE`), after which the conduit still works.
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Closed => write!(f, "the other end closed"),
            Error::TooLarge { len, max } => write!(f, "a message of {len} bytes, over {max}"),
            Error::TooManyFds { max: 0 } => write!(f, "a message with a descriptor, which its type never carries"),
            Error::TooManyFds { max } => write!(f, "a message with more than {max} descriptor(s)"),
            Error::EmptyMessage => write!(f, "a message that encodes to nothing"),
            Error::Encode(e) => write!(f, "a message that does not encode: {e}"),
            Error::Decode(e) => write!(f, "a message that does not decode: {e}"),
            Error::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<Error> for io::Error {
    fn from(e: Error) -> Self {
        match e {
            Error::Io(e) => e,
            Error::Closed => io::ErrorKind::BrokenPipe.into(),
            e => io::Error::new(io::ErrorKind::InvalidData, e),
        }
    }
}

/// Why a datagram and its descriptors are not a message.
#[derive(Debug, PartialEq)]
pub enum DecodeError {
    Invalid(postcard::Error),
    /// A message followed by this many bytes.
    Trailing(usize),
    /// A field names the descriptor at this index, and none came there, or another
    /// field took it.
    MissingFd(u8),
    /// The descriptor at this index is not what its field takes, such as a conduit
    /// that is no Unix `SOCK_SEQPACKET` socket.
    WrongFd(u8),
    /// This many descriptors came that no field took.
    UnusedFds(usize),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            DecodeError::Invalid(e) => write!(f, "{e}"),
            DecodeError::Trailing(n) => write!(f, "{n} byte(s) after the message"),
            DecodeError::MissingFd(i) => write!(f, "no descriptor {i}, or one taken twice"),
            DecodeError::WrongFd(i) => write!(f, "descriptor {i} is not what its field takes"),
            DecodeError::UnusedFds(n) => write!(f, "{n} descriptor(s) no field takes"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// `msg` as one datagram. Fails for a type postcard cannot encode, such as a
/// sequence of unknown length, and for a descriptor field, which only a conduit
/// sends.
pub fn encode<T: Serialize>(msg: &T) -> postcard::Result<Vec<u8>> {
    scope(None, || postcard::to_allocvec(msg)).0
}

/// The message `datagram` holds, all of it: postcard's own `from_bytes` ignores
/// what follows a message. Fails for a descriptor field, which only a conduit
/// receives.
pub fn decode<'a, T: Deserialize<'a>>(datagram: &'a [u8]) -> Result<T, DecodeError> {
    scope(None, || whole(datagram)).0
}

/// The message `datagram` holds, all of it, with the thread's table.
fn whole<'a, T: Deserialize<'a>>(datagram: &'a [u8]) -> Result<T, DecodeError> {
    match postcard::take_from_bytes(datagram) {
        Ok((msg, [])) => Ok(msg),
        Ok((_, rest)) => Err(DecodeError::Trailing(rest.len())),
        Err(e) => Err(DecodeError::Invalid(e)),
    }
}

/// The message `datagram` and `fds` hold, each descriptor taken by a field. Those
/// of a message refused are closed.
fn decode_with_fds<R: Message>(datagram: &[u8], fds: Vec<OwnedFd>) -> Result<R, Error> {
    let (msg, table) = scope(Some(Table::decoding(fds)), || whole(datagram));
    let table = table.unwrap_or_default();
    if let Some(fault) = table.fault {
        return Err(fault);
    }
    let msg = msg.map_err(Error::Decode)?;
    match table.fds.iter().flatten().count() {
        0 => Ok(msg),
        unused => Err(Error::Decode(DecodeError::UnusedFds(unused))),
    }
}

impl<S: Message, R: Message> Conduit<S, R> {
    /// A connected pair: what one end sends, the other receives.
    pub fn pair() -> io::Result<(Self, Conduit<R, S>)> {
        let (a, b) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
        Ok((Self::new(a), Conduit::new(b)))
    }

    fn new(socket: OwnedFd) -> Self {
        const { assert!(fits::<S>() && fits::<R>(), "a message type over LEN_CEILING or FDS_CEILING") };
        let control = match R::MAX_FDS {
            0 => 0,
            fds => rustix::cmsg_space!(ScmRights(fds)),
        };
        let control = vec![MaybeUninit::uninit(); control];
        let incoming = Mutex::new(Incoming { buf: Vec::new(), control, closed: false });
        Conduit { socket, incoming, types: PhantomData }
    }

    /// Sends `msg` if the socket has room for it now.
    pub fn try_send(&self, msg: &S) -> Result<TrySend, Error> {
        self.try_send_datagram(&Datagram::new(msg)?)
    }

    /// Sends `msg`, waiting while the socket is full.
    pub fn send(&self, msg: &S) -> Result<(), Error> {
        let datagram = Datagram::new(msg)?;
        while self.try_send_datagram(&datagram)? == TrySend::Full {
            wait(&self.socket, PollFlags::OUT)?;
        }
        Ok(())
    }

    /// Sends `datagram` if the socket has room for it now.
    pub fn try_send_datagram(&self, datagram: &Datagram<S>) -> Result<TrySend, Error> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(FDS_CEILING))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        let fds: Vec<BorrowedFd<'_>> = datagram.fds.iter().map(AsFd::as_fd).collect();
        // `Datagram::new` counted them.
        if !(fds.is_empty() || control.push(SendAncillaryMessage::ScmRights(&fds))) {
            return Err(Error::TooManyFds { max: S::MAX_FDS });
        }
        let flags = SendFlags::DONTWAIT | SendFlags::NOSIGNAL;
        match sendmsg(&self.socket, &[IoSlice::new(&datagram.bytes)], &mut control, flags) {
            Ok(_) => Ok(TrySend::Sent),
            Err(Errno::AGAIN) => Ok(TrySend::Full),
            Err(Errno::PIPE | Errno::CONNRESET) => Err(Error::Closed),
            Err(e) => Err(Error::Io(e.into())),
        }
    }

    /// The next message, if one is there.
    pub fn try_recv(&self) -> Result<Option<R>, Error> {
        // Nothing here panics, and what a panic could leave behind is still sound.
        let mut incoming = self.incoming.lock().unwrap_or_else(PoisonError::into_inner);
        let Incoming { buf, control, closed } = &mut *incoming;
        if *closed {
            return Err(Error::Closed);
        }
        if buf.is_empty() {
            buf.resize(R::MAX_LEN, 0);
        }
        let mut control = RecvAncillaryBuffer::new(control);
        let flags = RecvFlags::DONTWAIT | RecvFlags::TRUNC | RecvFlags::CMSG_CLOEXEC;
        let mut reset = false;
        let got = loop {
            match recvmsg(&self.socket, &mut [IoSliceMut::new(buf)], &mut control, flags) {
                Ok(got) => break got,
                Err(Errno::AGAIN) => return Ok(None),
                // The other end closed with a message of ours unread. The kernel says
                // so once, before what that end sent, which still comes.
                Err(Errno::CONNRESET) if !reset => reset = true,
                Err(e) => return Err(Error::Io(e.into())),
            }
        };
        // Taken first, so that every return below closes them.
        let fds: Vec<OwnedFd> = control
            .drain()
            .filter_map(|msg| match msg {
                RecvAncillaryMessage::ScmRights(fds) => Some(fds),
                _ => None,
            })
            .flatten()
            .collect();
        if got.bytes == 0 {
            *closed = true;
            return Err(Error::Closed);
        }
        // `MSG_TRUNC` made `bytes` the datagram's full length.
        let Some(datagram) = buf.get(..got.bytes) else {
            return Err(Error::TooLarge { len: got.bytes, max: R::MAX_LEN });
        };
        // The control buffer may have had room for more than `R::MAX_FDS`.
        if got.flags.contains(ReturnFlags::CTRUNC) || fds.len() > R::MAX_FDS {
            return Err(Error::TooManyFds { max: R::MAX_FDS });
        }
        decode_with_fds(datagram, fds).map(Some)
    }

    /// The next message, waiting for one.
    pub fn recv(&self) -> Result<R, Error> {
        loop {
            if let Some(received) = self.try_recv()? {
                return Ok(received);
            }
            wait(&self.socket, PollFlags::IN)?;
        }
    }
}

impl<S: Message, R: Message> TryFrom<OwnedFd> for Conduit<S, R> {
    type Error = io::Error;

    /// Fails unless `socket` is a Unix `SOCK_SEQPACKET` socket. It must come from a
    /// maker we trust, and no one else may hold it: a holder can set `SO_PASSCRED` or
    /// `SO_PASSPIDFD` on it, and the control messages those bring are dropped without
    /// closing what they carry, so an `SCM_PIDFD` leaks a descriptor per message.
    fn try_from(socket: OwnedFd) -> io::Result<Self> {
        if sockopt::socket_domain(&socket)? != AddressFamily::UNIX
            || sockopt::socket_type(&socket)? != SocketType::SEQPACKET
        {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a Unix SOCK_SEQPACKET socket"));
        }
        Ok(Self::new(socket))
    }
}

/// A conduit is a field of a message as its socket is ([`fd`]).
impl<S, R> Serialize for Conduit<S, R> {
    fn serialize<Z: Serializer>(&self, serializer: Z) -> Result<Z::Ok, Z::Error> {
        fd::serialize(&self.socket, serializer)
    }
}

/// A conduit received is checked as [`Conduit::try_from`] checks, with its caveat: a
/// sender that may keep a copy of it can turn on `SO_PASSPIDFD`, and its datagrams
/// then leak a descriptor each. Such a conduit is safe only with `R::MAX_FDS` 0.
impl<'de, S: Message, R: Message> Deserialize<'de> for Conduit<S, R> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        fd::take(deserializer, |socket| Conduit::try_from(socket).ok())
    }
}

/// A message of `S`, encoded and checked against `S::MAX_LEN` and `S::MAX_FDS`
/// once, with copies of its descriptors: one that does not fit fails as it is made,
/// before the sender does anything else for it. [`Conduit::try_send_datagram`]
/// sends it as it is, as often as asked.
pub struct Datagram<S> {
    bytes: Vec<u8>,
    fds: Vec<OwnedFd>,
    types: PhantomData<fn(S)>,
}

impl<S> fmt::Debug for Datagram<S> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Datagram").field("len", &self.bytes.len()).finish()
    }
}

impl<S: Message> Datagram<S> {
    /// `msg` encoded; fails if it is over `S::MAX_LEN` or `S::MAX_FDS`, or encodes to
    /// nothing.
    pub fn new(msg: &S) -> Result<Self, Error> {
        const { assert!(fits::<S>(), "a message type over LEN_CEILING or FDS_CEILING") };
        let (bytes, table) = scope(Some(Table::encoding(S::MAX_FDS)), || postcard::to_allocvec(msg));
        let table = table.unwrap_or_default();
        if let Some(fault) = table.fault {
            return Err(fault);
        }
        let bytes = bytes.map_err(Error::Encode)?;
        let fds = table.fds.into_iter().flatten().collect();
        match bytes.len() {
            0 => Err(Error::EmptyMessage),
            len if len > S::MAX_LEN => Err(Error::TooLarge { len, max: S::MAX_LEN }),
            _ => Ok(Datagram { bytes, fds, types: PhantomData }),
        }
    }
}

/// Waits until `socket` may be ready for `flags`, or a signal comes.
fn wait(socket: &OwnedFd, flags: PollFlags) -> Result<(), Error> {
    match poll(&mut [PollFd::new(socket, flags)], None) {
        Ok(_) | Err(Errno::INTR) => Ok(()),
        Err(e) => Err(Error::Io(e.into())),
    }
}

impl<S, R> fmt::Debug for Conduit<S, R> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Conduit").field("socket", &self.socket).finish_non_exhaustive()
    }
}

impl<S, R> AsFd for Conduit<S, R> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

impl<S, R> AsRawFd for Conduit<S, R> {
    fn as_raw_fd(&self) -> RawFd {
        self.socket.as_raw_fd()
    }
}

/// Whether `c` does something other than show, in a text from another process: such a text is
/// refused, or the character replaced, before it is shown or handed to a reader that takes in
/// more than the user sees. These are the control characters, those that end a line or turn the
/// text around them (by which `txt.exe` reads as `exe.txt`), and those that nobody sees and
/// whole texts can be written in. With these go the few flags made of tags, and the selectors
/// of rare variants of kanji. The joiners and the selectors U+FE00 to U+FE0F, which some scripts
/// and emoji need, are none, though a run of them could still tell yes from no.
pub fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}' | '\u{61c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}'
        )
}

pub mod fd;
#[cfg(test)]
mod tests;
#[cfg(feature = "tokio")]
pub mod tokio;
