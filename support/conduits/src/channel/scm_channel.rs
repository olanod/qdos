//! [`ScmChannel`] — length-prefixed rkyv framer that always uses
//! recvmsg, so fds attached to inbound frames via SCM_RIGHTS aren't
//! silently dropped.
//!
//! Use this when *any* message on the channel may carry a file
//! descriptor (e.g. a conduit ring memfd handed to the OS in a Surface
//! declaration). For pure data-only channels, plain
//! [`super::UnixChannel`] is fine.
//!
//! # Threading model
//!
//! Unlike `UnixChannel`, this does not split into independent halves.
//! The single `&self` send/recv methods serialize internally so multiple
//! tasks can drive the channel without interleaving SCM_RIGHTS payloads
//! with the wrong frame.

use std::io;
use std::marker::PhantomData;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::sync::Arc;

use rancor::Strategy;
use rkyv::{Archive, Deserialize, api::high::HighValidator, de::Pool, util::AlignedVec};
use tokio::net::UnixStream;
use tokio::sync::Mutex;

use super::scm;
use super::Channel;

/// Maximum frame size — matches `super::frame::MAX_FRAME`.
const MAX_FRAME: u32 = 1024 * 1024;

/// SCM_RIGHTS-safe channel over a Unix domain socket.
pub struct ScmChannel<S, R> {
    inner: Arc<Inner>,
    _types: PhantomData<fn(S) -> R>,
}

impl<S, R> Clone for ScmChannel<S, R> {
    /// Cheap: shares the underlying socket and locks via `Arc`.
    /// Use this to give a reader task and a dispatch loop independent
    /// handles to the same connection.
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            _types: PhantomData,
        }
    }
}

struct Inner {
    stream: UnixStream,
    /// Serializes `sendmsg` calls so two tasks don't interleave a frame.
    write_lock: Mutex<()>,
    /// Serializes `recvmsg` calls and stashes pending fds the caller
    /// hasn't picked up yet (e.g. fds attached to a frame the caller
    /// drained via plain `recv`).
    read_state: Mutex<ReadState>,
}

#[derive(Default)]
struct ReadState {
    /// Bytes pulled from `recvmsg` that exceed the current frame's
    /// length. Drained on subsequent reads before issuing more recvmsg
    /// calls. Empty in the steady state because we read in two phases
    /// (length prefix, then body) and each phase issues its own recvmsg.
    spillover: Vec<u8>,
    /// Fds collected by `recvmsg` calls that the caller hasn't taken yet.
    pending_fds: Vec<OwnedFd>,
}

impl<S, R> ScmChannel<S, R> {
    pub async fn connect(path: &str) -> io::Result<Self> {
        let stream = UnixStream::connect(path).await?;
        Ok(Self::from_stream(stream))
    }

    pub fn from_stream(stream: UnixStream) -> Self {
        Self {
            inner: Arc::new(Inner {
                stream,
                write_lock: Mutex::new(()),
                read_state: Mutex::new(ReadState::default()),
            }),
            _types: PhantomData,
        }
    }

    /// Drain any fds that recvmsg captured on previous reads but the
    /// caller hasn't picked up yet. Useful after a plain `recv` call
    /// when you realize the message logically expected an fd.
    pub async fn drain_pending_fds(&self) -> Vec<OwnedFd> {
        let mut state = self.inner.read_state.lock().await;
        std::mem::take(&mut state.pending_fds)
    }
}

impl<S, R> ScmChannel<S, R>
where
    S: for<'a> rkyv::Serialize<
            rkyv::api::high::HighSerializer<
                AlignedVec,
                rkyv::ser::allocator::ArenaHandle<'a>,
                rancor::Error,
            >,
        >,
{
    /// Send a frame with no fds. Wire-compatible with `frame::write`.
    pub async fn send(&self, msg: &S) -> io::Result<()> {
        self.send_with_fds(msg, &[]).await
    }

    /// Send a frame with `fds` attached as SCM_RIGHTS to the leading
    /// length-prefix bytes.
    pub async fn send_with_fds(&self, msg: &S, fds: &[BorrowedFd<'_>]) -> io::Result<()> {
        let payload = rkyv::to_bytes::<rancor::Error>(msg)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        if payload.len() as u32 > MAX_FRAME {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("frame too large: {} (max {MAX_FRAME})", payload.len()),
            ));
        }

        let mut framed = Vec::with_capacity(4 + payload.len());
        framed.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        framed.extend_from_slice(&payload);

        let _guard = self.inner.write_lock.lock().await;
        // Drive the send to completion. The first chunk carries the fds;
        // subsequent partial-write top-ups must NOT re-attach.
        let mut written = 0usize;
        let mut first = true;
        while written < framed.len() {
            let chunk = &framed[written..];
            let n = if first {
                let n = scm::send_with_fds(&self.inner.stream, chunk, fds).await?;
                first = false;
                n
            } else {
                self.write_remaining(chunk).await?
            };
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "socket closed mid-send"));
            }
            written += n;
        }
        Ok(())
    }

    async fn write_remaining(&self, bytes: &[u8]) -> io::Result<usize> {
        use tokio::io::Interest;
        loop {
            self.inner.stream.writable().await?;
            match self
                .inner
                .stream
                .try_io(Interest::WRITABLE, || {
                    rustix::net::send(&self.inner.stream, bytes, rustix::net::SendFlags::NOSIGNAL)
                        .map_err(|e| io::Error::from_raw_os_error(e.raw_os_error()))
                }) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

impl<S, R> ScmChannel<S, R>
where
    R: Archive,
    R::Archived: for<'a> rkyv::bytecheck::CheckBytes<HighValidator<'a, rancor::Error>>
        + Deserialize<R, Strategy<Pool, rancor::Error>>,
{
    /// Receive the next frame. Any fds attached are buffered into
    /// `pending_fds`; call [`Self::drain_pending_fds`] to pick them up,
    /// or use [`Self::recv_with_fds`] to receive both at once.
    pub async fn recv(&self) -> io::Result<Option<R>> {
        match self.recv_with_fds().await? {
            None => Ok(None),
            Some((msg, fds)) => {
                if !fds.is_empty() {
                    let mut state = self.inner.read_state.lock().await;
                    state.pending_fds.extend(fds);
                }
                Ok(Some(msg))
            }
        }
    }

    /// Receive the next frame plus any fds that were attached. Returns
    /// `None` on clean EOF.
    pub async fn recv_with_fds(&self) -> io::Result<Option<(R, Vec<OwnedFd>)>> {
        let mut state = self.inner.read_state.lock().await;
        let mut collected_fds = std::mem::take(&mut state.pending_fds);

        // Length prefix.
        let mut len_buf = [0u8; 4];
        match self.read_exact(&mut state, &mut len_buf, &mut collected_fds).await? {
            ReadOutcome::Eof => return Ok(None),
            ReadOutcome::Done => {}
        }
        let len = u32::from_be_bytes(len_buf);
        if len > MAX_FRAME {
            let ascii: String = len_buf
                .iter()
                .map(|b| if (0x20..=0x7e).contains(b) { *b as char } else { '·' })
                .collect();
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "frame too large: {len} bytes (max {MAX_FRAME}) — len bytes = {len_buf:02x?} (\"{ascii}\") — stream desynced"
                ),
            ));
        }

        // Body.
        let mut buf: AlignedVec<16> = AlignedVec::with_capacity(len as usize);
        buf.resize(len as usize, 0);
        match self.read_exact(&mut state, &mut buf[..], &mut collected_fds).await? {
            ReadOutcome::Eof => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "socket closed mid-frame",
                ));
            }
            ReadOutcome::Done => {}
        }

        let msg = rkyv::from_bytes::<R, rancor::Error>(&buf)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        Ok(Some((msg, collected_fds)))
    }

    async fn read_exact(
        &self,
        state: &mut ReadState,
        buf: &mut [u8],
        fds: &mut Vec<OwnedFd>,
    ) -> io::Result<ReadOutcome> {
        let mut filled = 0usize;
        // Drain any spillover from a previous oversized recvmsg first.
        if !state.spillover.is_empty() {
            let take = state.spillover.len().min(buf.len());
            buf[..take].copy_from_slice(&state.spillover[..take]);
            state.spillover.drain(..take);
            filled += take;
        }
        while filled < buf.len() {
            let (n, recv_fds) = scm::recv_with_fds(&self.inner.stream, &mut buf[filled..]).await?;
            for fd in recv_fds {
                fds.push(fd);
            }
            if n == 0 {
                return Ok(if filled == 0 {
                    ReadOutcome::Eof
                } else {
                    ReadOutcome::Done
                });
            }
            filled += n;
        }
        Ok(ReadOutcome::Done)
    }
}

enum ReadOutcome {
    Done,
    Eof,
}

/// `Channel` impl: `&mut self` is stricter than the underlying inherent
/// `&self` methods need, but that's fine — exclusive borrow at the
/// trait surface is compatible with the internal mutex serialisation.
/// Lets `ScmChannel` slot in anywhere a `Channel` (and by blanket impl,
/// a `Transport`) is expected.
impl<S, R> Channel for ScmChannel<S, R>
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
        ScmChannel::send(self, msg).await
    }

    async fn recv(&mut self) -> io::Result<Option<R>> {
        ScmChannel::recv(self).await
    }
}
