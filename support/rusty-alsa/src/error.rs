use std::fmt;

use rustix::io::Errno;

use crate::pcm::{Part, Takes};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// [`Recorder::start`](crate::Recorder::start) of one that records, or
    /// [`Player::recover`](crate::Player::recover) of one that plays.
    Busy,
    /// The device was unplugged.
    Gone,
    /// The stream does not take this part of the [`Config`](crate::pcm::Config), and
    /// what it takes, given the parts before it: the format, then the channels, then the
    /// rate.
    Refused { part: Part, takes: Takes },
    /// Samples that are no whole frames, a period or buffer the stream cannot have, or a value the
    /// control cannot have.
    InvalidParam,
    /// Samples of another type than the stream's.
    WrongType,
    /// A stream that records, to play on, or the other way round.
    WrongWay,
    /// A recorder has no samples before its start, and a player takes none while a copy of
    /// its file drains.
    WrongState,
    /// A player ran out of samples or could not start, or what was recorded was not read in
    /// time: nothing is played or recorded until [`Player::recover`](crate::Player::recover) or
    /// [`Recorder::start`](crate::Recorder::start).
    Xrun,
    /// The machine slept meanwhile: go on as after [`Error::Xrun`].
    Suspended,
    /// Nothing to read yet, or no room to write to.
    WouldBlock,
    Os(Errno),
}

pub type Result<T> = std::result::Result<T, Error>;

impl From<Errno> for Error {
    fn from(e: Errno) -> Self {
        match e {
            Errno::BUSY => Error::Busy,
            Errno::NODEV => Error::Gone,
            Errno::INVAL => Error::InvalidParam,
            Errno::PIPE => Error::Xrun,
            Errno::STRPIPE => Error::Suspended,
            Errno::BADFD => Error::WrongState,
            Errno::AGAIN => Error::WouldBlock,
            e => Error::Os(e),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Error::Busy => "the stream is running already",
            Error::Gone => "the sound device is gone",
            Error::Refused { part, takes } => {
                return write!(f, "the stream does not take this {part}: it takes {takes}");
            }
            Error::InvalidParam => "samples that are no whole frames, or a period, buffer or value that cannot be",
            Error::WrongType => "the samples are of another type than the stream's",
            Error::WrongWay => "the stream records, and does not play, or the other way round",
            Error::WrongState => "the recorder was not started, or a copy of the player's file drains",
            Error::Xrun => "the player ran out of samples or could not start, or the recording was not read in time",
            Error::Suspended => "the machine slept, and the stream is to be started again",
            Error::WouldBlock => "the stream is not ready",
            Error::Os(e) => return e.fmt(f),
        };
        f.write_str(text)
    }
}

impl std::error::Error for Error {}
