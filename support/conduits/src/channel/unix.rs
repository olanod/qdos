//! Unix socket transport implementing [`Channel`].

use std::io;
use std::marker::PhantomData;

use rancor::Strategy;
use rkyv::{Archive, Deserialize, api::high::HighValidator, de::Pool, util::AlignedVec};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use super::Channel;
use super::frame;

/// A channel over a Unix domain socket.
///
/// Generic over send (`S`) and receive (`R`) message types — both must
/// implement the appropriate rkyv traits.
pub struct UnixChannel<S, R> {
    reader: OwnedReadHalf,
    writer: OwnedWriteHalf,
    _types: PhantomData<fn(S) -> R>,
}

/// Send-only half of a split [`UnixChannel`]. Owns the socket write end.
pub struct UnixSender<S> {
    writer: OwnedWriteHalf,
    _types: PhantomData<fn(S)>,
}

/// Receive-only half of a split [`UnixChannel`]. Owns the socket read end.
pub struct UnixReceiver<R> {
    reader: OwnedReadHalf,
    _types: PhantomData<fn() -> R>,
}

impl<S, R> UnixChannel<S, R> {
    /// Connect to a Unix socket at `path`.
    pub async fn connect(path: &str) -> io::Result<Self> {
        let stream = UnixStream::connect(path).await?;
        Ok(Self::from_stream(stream))
    }

    /// Wrap an already-connected stream.
    pub fn from_stream(stream: UnixStream) -> Self {
        let (reader, writer) = stream.into_split();
        Self {
            reader,
            writer,
            _types: PhantomData,
        }
    }

    /// Split into independent send and receive halves so the two directions
    /// can be driven from separate tasks. This is required to avoid
    /// cancel-safety bugs: `tokio::time::timeout` cancels the inner future,
    /// and `AsyncReadExt::read_exact` is NOT cancel-safe — bytes already
    /// consumed from the kernel buffer are silently lost on cancel, which
    /// desyncs a length-prefixed framer. Splitting lets the reader loop
    /// forever in its own task while the writer / control path runs
    /// elsewhere.
    pub fn split(self) -> (UnixSender<S>, UnixReceiver<R>) {
        (
            UnixSender {
                writer: self.writer,
                _types: PhantomData,
            },
            UnixReceiver {
                reader: self.reader,
                _types: PhantomData,
            },
        )
    }
}

impl<S> UnixSender<S>
where
    S: for<'a> rkyv::Serialize<
            rkyv::api::high::HighSerializer<
                AlignedVec,
                rkyv::ser::allocator::ArenaHandle<'a>,
                rancor::Error,
            >,
        >,
{
    pub async fn send(&mut self, msg: &S) -> io::Result<()> {
        frame::write(&mut self.writer, msg).await
    }
}

impl<R> UnixReceiver<R>
where
    R: Archive,
    R::Archived: for<'a> rkyv::bytecheck::CheckBytes<HighValidator<'a, rancor::Error>>
        + Deserialize<R, Strategy<Pool, rancor::Error>>,
{
    pub async fn recv(&mut self) -> io::Result<Option<R>> {
        frame::read(&mut self.reader).await
    }
}

impl<S, R> Channel for UnixChannel<S, R>
where
    S: for<'a> rkyv::Serialize<
            rkyv::api::high::HighSerializer<
                AlignedVec,
                rkyv::ser::allocator::ArenaHandle<'a>,
                rancor::Error,
            >,
        >,
    R: Archive,
    R::Archived: for<'a> rkyv::bytecheck::CheckBytes<HighValidator<'a, rancor::Error>>
        + Deserialize<R, Strategy<Pool, rancor::Error>>,
{
    type Send = S;
    type Recv = R;

    async fn send(&mut self, msg: &S) -> io::Result<()> {
        frame::write(&mut self.writer, msg).await
    }

    async fn recv(&mut self) -> io::Result<Option<R>> {
        frame::read(&mut self.reader).await
    }
}
