//! Conduits — I/O substrate for streaming data between processing nodes.
//!
//! Provides [`Source`] and [`Sink`] traits for uniform access to audio
//! capture, video capture, and arbitrary data streams. Each backend
//! handles device access, format negotiation, and buffer management.
//!
//! Backends opened in nonblocking mode use `poll_fn` + `rustix::event::poll`
//! to yield when the device isn't ready, making them compatible with any
//! async runtime. Backends opened in blocking mode work as before (the
//! async fn completes in a single poll, never returning `Pending`).
//!
//! All device wrappers implement [`std::os::unix::io::AsFd`] so callers
//! can optionally register the fd with their own reactor for zero-latency
//! wakeups (e.g. tokio's `AsyncFd`).
//!
//! # Audio capture
//!
//! ```no_run
//! # async fn example() -> Result<(), conduits::Error> {
//! use conduits::audio::{AudioSource, AudioConfig};
//! use conduits::Source;
//!
//! let mut src = AudioSource::open(0, 0, AudioConfig::speech())?;
//! let mut buf = vec![0i16; src.block_size()];
//! let n = src.read(&mut buf).await?;
//! # Ok(())
//! # }
//! ```

#[cfg(feature = "audio")]
pub mod audio;
pub mod buffer;
#[cfg(feature = "video")]
pub mod video;

mod error;
mod poll;
pub use error::{Error, Result};

/// A source produces frames of type `F`.
///
/// Implementations wrapping hardware devices should also implement
/// [`std::os::unix::io::AsFd`] to allow callers to register the
/// underlying fd with an async reactor for readiness notifications.
#[allow(async_fn_in_trait)]
pub trait Source {
    type Frame: Copy;

    /// Read frames into `buf`. Returns the number of frames read.
    async fn read(&mut self, buf: &mut [Self::Frame]) -> Result<usize>;

    /// Number of frames per logical block (period for audio, 1 for video).
    fn block_size(&self) -> usize;
}

/// A sink consumes frames of type `F`.
#[allow(async_fn_in_trait)]
pub trait Sink {
    type Frame: Copy;

    /// Write frames from `buf`. Returns the number of frames written.
    async fn write(&mut self, buf: &[Self::Frame]) -> Result<usize>;
}
