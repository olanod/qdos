//! Unix socket transport implementing [`Channel`].

use std::io;
use std::marker::PhantomData;

use rancor::Strategy;
use rkyv::{Archive, Deserialize, api::high::HighValidator, de::Pool, util::AlignedVec};
use tokio::net::UnixStream;

use super::Channel;
use super::frame;

/// A channel over a Unix domain socket.
///
/// Generic over send (`S`) and receive (`R`) message types — both must
/// implement the appropriate rkyv traits.
pub struct UnixChannel<S, R> {
    reader: tokio::io::ReadHalf<UnixStream>,
    writer: tokio::io::WriteHalf<UnixStream>,
    _types: PhantomData<fn(S) -> R>,
}

impl<S, R> UnixChannel<S, R> {
    /// Connect to a Unix socket at `path`.
    pub async fn connect(path: &str) -> io::Result<Self> {
        let stream = UnixStream::connect(path).await?;
        Ok(Self::from_stream(stream))
    }

    /// Wrap an already-connected stream.
    pub fn from_stream(stream: UnixStream) -> Self {
        let (reader, writer) = tokio::io::split(stream);
        Self {
            reader,
            writer,
            _types: PhantomData,
        }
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
