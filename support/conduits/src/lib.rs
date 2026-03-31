//! Conduits — streaming and messaging primitives for inter-process communication.
//!
//! Two planes, one crate:
//!
//! - **[`stream`]** — Real-time data plane. [`Source`]/[`Sink`] traits for
//!   audio, video, and arbitrary frame streams. Shared-memory
//!   [`ring`](stream::ring) buffers for zero-copy IPC.
//!
//! - **[`channel`]** — Reliable control plane. Length-prefixed
//!   [rkyv](https://rkyv.org) framing over Unix sockets. The [`Channel`]
//!   trait provides ordered, message-oriented delivery.
//!
//! # Quick start
//!
//! ```no_run
//! # async fn example() -> Result<(), conduits::Error> {
//! use conduits::{Source, stream::audio::{AudioSource, AudioConfig}};
//!
//! let mut src = AudioSource::open(0, 0, AudioConfig::speech())?;
//! let mut buf = vec![0i16; src.block_size()];
//! let n = src.read(&mut buf).await?;
//! # Ok(())
//! # }
//! ```

pub mod channel;
pub mod stream;

mod error;
#[cfg(any(feature = "audio", feature = "video"))]
mod poll;

pub use channel::Channel;
pub use error::{Error, Result};
pub use stream::{Sink, Source};
