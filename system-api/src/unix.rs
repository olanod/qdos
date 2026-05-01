use crate::msg::{ClientMsg, ServerMsg};

/// Unix socket transport for the qdos IPC protocol.
pub type UnixTransport = conduits::channel::UnixChannel<ClientMsg, ServerMsg>;

pub use conduits::channel::{UnixReceiver, UnixSender};

/// SCM_RIGHTS-aware transport — same wire protocol as [`UnixTransport`]
/// but every read uses `recvmsg`, so fds attached to inbound frames
/// (e.g. a `Surface::Content::Pixels { ring: ConduitHandle, .. }` carrying
/// a memfd) survive instead of being silently dropped by the kernel.
///
/// Unlike [`UnixTransport`], this does NOT split into independent halves
/// — internal mutexes serialise concurrent send/recv. Share it across
/// tasks by `Clone` (cheap: it's an `Arc` internally).
pub type ScmTransport = conduits::channel::ScmChannel<ClientMsg, ServerMsg>;
