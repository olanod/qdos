//! Conduits — I/O substrate for streaming data between processing nodes.
//!
//! Provides [`Source`] and [`Sink`] traits for uniform access to audio
//! capture, video capture, and arbitrary data streams. Each backend
//! handles device access, format negotiation, and buffer management.
//!
//! Traits are async but runtime-independent — backends that wrap blocking
//! I/O (e.g. ALSA ioctls) expose their fd via [`std::os::unix::io::AsFd`]
//! so callers can register with their own reactor for readiness.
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
#[cfg(feature = "video")]
pub mod video;
pub mod buffer;

mod error;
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
    ///
    /// May block internally waiting for hardware. Callers in async
    /// contexts should await fd readiness first or use a blocking
    /// task pool.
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
