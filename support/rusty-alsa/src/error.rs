use std::fmt;

use rustix::io::Errno;

use crate::pcm::{Part, Takes};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// There is no such card, or stream of it.
    NotFound,
    /// The card has no control of this name that is a volume or a switch.
    NoControl,
    /// Another holds the stream, or it is running.
    Busy,
    /// The device was unplugged.
    Gone,
    PermissionDenied,
    /// The stream does not take this part of the [`Config`](crate::pcm::Config), and
    /// what it takes, given the parts before it: the format, then the channels, then the
    /// rate.
    Refused { part: Part, takes: Takes },
    /// Samples that are no whole frames, a channel a control does not have, or a period
    /// or buffer the stream cannot have.
    InvalidParam,
    /// Samples of another type than the stream's, or a percentage of a switch.
    WrongType,
    /// A player had nothing to play, or what was recorded was not read in time.
    Xrun,
    /// The machine slept meanwhile.
    Suspended,
    /// Nothing to read yet, or no room to write to.
    WouldBlock,
    Os(Errno),
}

pub type Result<T> = std::result::Result<T, Error>;

impl From<Errno> for Error {
    fn from(e: Errno) -> Self {
        match e {
            Errno::NOENT => Error::NotFound,
            Errno::ACCESS | Errno::PERM => Error::PermissionDenied,
            Errno::BUSY => Error::Busy,
            Errno::NODEV => Error::Gone,
            Errno::INVAL => Error::InvalidParam,
            Errno::PIPE => Error::Xrun,
            Errno::STRPIPE => Error::Suspended,
            Errno::AGAIN => Error::WouldBlock,
            e => Error::Os(e),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Error::NotFound => "no such sound device",
            Error::NoControl => "no such volume or switch",
            Error::Busy => "the stream is in use",
            Error::Gone => "the sound device is gone",
            Error::PermissionDenied => "permission denied",
            Error::Refused { part, takes } => return write!(f, "the stream does not take this {part}: it takes {takes}"),
            Error::InvalidParam => "invalid parameter",
            Error::WrongType => "wrong type",
            Error::Xrun => "the stream ran out",
            Error::Suspended => "the stream is suspended",
            Error::WouldBlock => "the stream is not ready",
            Error::Os(e) => return e.fmt(f),
        };
        f.write_str(text)
    }
}

impl std::error::Error for Error {}
