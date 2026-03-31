//! Data plane — streaming I/O for real-time media and arbitrary frame data.
//!
//! Provides [`Source`] and [`Sink`] traits for uniform access to audio
//! capture, video capture, and arbitrary data streams. Each backend
//! handles device access, format negotiation, and buffer management.
//!
//! Backends opened in nonblocking mode use `poll_fn` + `rustix::event::poll`
//! to yield when the device isn't ready, making them compatible with any
//! async runtime.

#[cfg(feature = "audio")]
pub mod audio;
pub mod ring;
#[cfg(feature = "video")]
pub mod video;

/// A source produces frames of type `F`.
///
/// Implementations wrapping hardware devices should also implement
/// [`std::os::unix::io::AsFd`] to allow callers to register the
/// underlying fd with an async reactor for readiness notifications.
#[allow(async_fn_in_trait)]
pub trait Source {
    type Frame: Copy;

    /// Read frames into `buf`. Returns the number of frames read.
    async fn read(&mut self, buf: &mut [Self::Frame]) -> crate::Result<usize>;

    /// Number of frames per logical block (period for audio, 1 for video).
    fn block_size(&self) -> usize;
}

/// A sink consumes frames of type `F`.
#[allow(async_fn_in_trait)]
pub trait Sink {
    type Frame: Copy;

    /// Write frames from `buf`. Returns the number of frames written.
    async fn write(&mut self, buf: &[Self::Frame]) -> crate::Result<usize>;
}
