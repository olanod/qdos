use crate::msg::{ClientMsg, ServerMsg};

/// Unix socket transport for the qdos IPC protocol.
pub type UnixTransport = conduits::channel::UnixChannel<ClientMsg, ServerMsg>;

pub use conduits::channel::{UnixReceiver, UnixSender};
