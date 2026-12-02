//! Control plane — reliable, ordered message channels.
//!
//! All provided transports use [rkyv] for zero-copy serialization with
//! a 4-byte length-prefixed framing protocol. The [`Channel`] trait
//! itself is serialization-agnostic so test doubles can skip the wire
//! format entirely.
//!
//! # Example
//!
//! ```rust,no_run
//! use conduits::{Channel, channel::UnixChannel};
//! # use std::io;
//! # async fn example() -> io::Result<()> {
//! // Types must implement rkyv Archive + Serialize + Deserialize.
//! let mut ch: UnixChannel<MyRequest, MyResponse> =
//!     UnixChannel::connect("/tmp/my.sock").await?;
//! ch.send(&MyRequest::Ping).await?;
//! let resp = ch.recv().await?;
//! # Ok(())
//! # }
//! # #[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
//! # #[rkyv(compare(PartialEq), derive(Debug))]
//! # enum MyRequest { Ping }
//! # #[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
//! # #[rkyv(compare(PartialEq), derive(Debug))]
//! # enum MyResponse { Pong }
//! ```

#[cfg(feature = "channel")]
pub mod frame;
#[cfg(feature = "channel")]
pub mod scm;
#[cfg(feature = "channel")]
pub mod scm_channel;
#[cfg(feature = "channel")]
pub mod unix;

#[cfg(feature = "channel")]
pub use scm_channel::ScmChannel;
#[cfg(feature = "channel")]
pub use unix::{UnixChannel, UnixReceiver, UnixSender};

use std::io;

/// A reliable, ordered, message-oriented channel.
///
/// Generic over send/receive types to support asymmetric protocols
/// (e.g. client sends requests, receives responses).
#[allow(async_fn_in_trait)]
pub trait Channel {
    type Send;
    type Recv;

    /// Send a message. Returns when the message has been flushed.
    async fn send(&mut self, msg: &Self::Send) -> io::Result<()>;

    /// Receive the next message. Returns `None` on clean shutdown.
    async fn recv(&mut self) -> io::Result<Option<Self::Recv>>;
}
