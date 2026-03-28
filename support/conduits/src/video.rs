//! Video capture via V4L2.
//!
//! Placeholder — V4L2 ioctl implementation to follow.

use crate::Result;

/// Pixel format fourcc codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum PixelFormat {
    /// YUYV 4:2:2 packed
    Yuyv = fourcc(b"YUYV"),
    /// MJPEG compressed
    Mjpeg = fourcc(b"MJPG"),
    /// NV12 semi-planar YUV 4:2:0
    Nv12 = fourcc(b"NV12"),
    /// RGB24
    Rgb24 = fourcc(b"RGB3"),
}

const fn fourcc(b: &[u8; 4]) -> u32 {
    (b[0] as u32) | (b[1] as u32) << 8 | (b[2] as u32) << 16 | (b[3] as u32) << 24
}

/// Video capture configuration.
#[derive(Debug, Clone)]
pub struct VideoConfig {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    /// Requested framerate (driver may pick closest match).
    pub fps: u32,
}

impl VideoConfig {
    /// 720p YUYV at 30fps — common USB camera default.
    pub fn standard() -> Self {
        VideoConfig {
            width: 1280,
            height: 720,
            format: PixelFormat::Yuyv,
            fps: 30,
        }
    }
}

/// A video capture frame — borrowed pixel data from a mapped kernel buffer.
#[derive(Debug)]
pub struct VideoFrame<'a> {
    pub data: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub sequence: u32,
}

/// Video capture source backed by V4L2.
pub struct VideoSource {
    _config: VideoConfig,
}

impl VideoSource {
    /// Open a V4L2 capture device.
    pub fn open(_device: u32, _cfg: VideoConfig) -> Result<Self> {
        todo!("V4L2 ioctl implementation")
    }
}
