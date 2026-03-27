//! PCM configuration builder.

use super::format::Format;

/// PCM stream direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Audio playback (write frames to device).
    Playback,
    /// Audio capture (read frames from device).
    Capture,
}

/// Configuration for opening a PCM device.
///
/// Required fields: `rate`, `channels`, `format`.
/// Optional: `period_size`, `periods`, `buffer_size`.
/// If omitted, the kernel picks sensible defaults.
pub struct Config {
    pub(crate) rate: u32,
    pub(crate) channels: u32,
    pub(crate) format: Format,
    pub(crate) period_size: Option<u32>,
    pub(crate) periods: Option<u32>,
    pub(crate) buffer_size: Option<u32>,
}

impl Config {
    /// Create a minimal config with required parameters.
    pub fn new(rate: u32, channels: u32, format: Format) -> Self {
        Self {
            rate,
            channels,
            format,
            period_size: None,
            periods: None,
            buffer_size: None,
        }
    }

    /// Set the period size in frames (typical: 256–4096).
    pub fn period_size(mut self, frames: u32) -> Self {
        self.period_size = Some(frames);
        self
    }

    /// Set the number of periods in the ring buffer (typical: 2–8).
    pub fn periods(mut self, n: u32) -> Self {
        self.periods = Some(n);
        self
    }

    /// Set total buffer size in frames. Overrides `periods × period_size`.
    pub fn buffer_size(mut self, frames: u32) -> Self {
        self.buffer_size = Some(frames);
        self
    }
}
