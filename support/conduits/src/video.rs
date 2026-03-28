//! Video capture via V4L2.

use std::os::unix::io::{AsFd, BorrowedFd};

use rusty_v4l2::{self, Device, Streaming};

use crate::{Error, Result, Source};

pub use rusty_v4l2::PixelFormat;

/// Video capture configuration.
#[derive(Debug, Clone)]
pub struct VideoConfig {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
}

impl VideoConfig {
    /// 720p YUYV — common USB camera default.
    pub fn standard() -> Self {
        VideoConfig {
            width: 1280,
            height: 720,
            format: PixelFormat::YUYV,
        }
    }

    /// 480p YUYV — lower bandwidth, good for embedded.
    pub fn low() -> Self {
        VideoConfig {
            width: 640,
            height: 480,
            format: PixelFormat::YUYV,
        }
    }

    /// MJPEG at 720p — compressed, lower bandwidth than raw YUYV.
    pub fn mjpeg() -> Self {
        VideoConfig {
            width: 1280,
            height: 720,
            format: PixelFormat::MJPEG,
        }
    }
}

/// Video capture source backed by V4L2 with mmap zero-copy.
///
/// Each [`Source::read`] call dequeues a frame, copies it into the
/// provided buffer, and requeues the kernel buffer. For zero-copy
/// access use [`VideoSource::dequeue`] / [`VideoSource::requeue`]
/// directly.
pub struct VideoSource {
    device: Device<Streaming>,
    sizeimage: usize,
}

/// A captured video frame — zero-copy reference to a kernel mmap buffer.
/// Must be returned via [`VideoSource::requeue`].
pub struct VideoFrame<'a> {
    inner: rusty_v4l2::Frame<'a>,
}

impl<'a> VideoFrame<'a> {
    /// Raw pixel data.
    pub fn data(&self) -> &[u8] {
        self.inner.data
    }

    /// Frame sequence number.
    pub fn sequence(&self) -> u32 {
        self.inner.sequence
    }

    /// Bytes actually used by this frame.
    pub fn len(&self) -> usize {
        self.inner.bytesused as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl VideoSource {
    /// Open a V4L2 capture device and start streaming.
    pub fn open(device_index: u32, cfg: VideoConfig) -> Result<Self> {
        Self::open_inner(Device::open(device_index).map_err(v4l2_err)?, cfg)
    }

    /// Open a V4L2 capture device in nonblocking mode and start streaming.
    ///
    /// The [`Source::read`] impl will yield when no frame is ready,
    /// polling the fd with 1 ms granularity. For tighter wakeups,
    /// register [`AsFd`] with your runtime's reactor.
    pub fn open_nonblock(device_index: u32, cfg: VideoConfig) -> Result<Self> {
        Self::open_inner(Device::open_nonblock(device_index).map_err(v4l2_err)?, cfg)
    }

    fn open_inner(dev: Device<rusty_v4l2::Open>, cfg: VideoConfig) -> Result<Self> {
        let v4l2_cfg = rusty_v4l2::Config::new(cfg.width, cfg.height, cfg.format);
        let dev = dev.configure(v4l2_cfg).map_err(v4l2_err)?;

        let sizeimage = dev.config().sizeimage as usize;

        let dev = dev.start().map_err(v4l2_err)?;

        Ok(VideoSource {
            device: dev,
            sizeimage,
        })
    }

    /// Dequeue a frame for zero-copy access. Must be returned via [`requeue`].
    pub fn dequeue(&self) -> Result<VideoFrame<'_>> {
        let frame = self.device.dequeue().map_err(v4l2_err)?;
        Ok(VideoFrame { inner: frame })
    }

    /// Return a frame to the driver.
    pub fn requeue(&self, frame: VideoFrame<'_>) -> Result<()> {
        self.device.requeue(frame.inner).map_err(v4l2_err)
    }

    /// Wait for a frame to be ready.
    pub fn wait(&self, timeout_ms: u32) -> Result<bool> {
        self.device.wait(timeout_ms).map_err(v4l2_err)
    }
}

impl AsFd for VideoSource {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.device.as_fd()
    }
}

impl Source for VideoSource {
    type Frame = u8;

    async fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        loop {
            match self.device.dequeue() {
                Ok(frame) => {
                    let used = frame.bytesused as usize;
                    let n = buf.len().min(used);
                    buf[..n].copy_from_slice(&frame.data[..n]);
                    self.device.requeue(frame).map_err(v4l2_err)?;
                    return Ok(n);
                }
                Err(rusty_v4l2::Error::WouldBlock) => {
                    crate::poll::wait_readable(self.device.as_fd()).await;
                }
                Err(e) => return Err(v4l2_err(e)),
            }
        }
    }

    fn block_size(&self) -> usize {
        self.sizeimage
    }
}

fn v4l2_err(e: rusty_v4l2::Error) -> Error {
    match e {
        rusty_v4l2::Error::DeviceNotFound => Error::DeviceNotFound,
        rusty_v4l2::Error::DeviceBusy => Error::DeviceBusy,
        rusty_v4l2::Error::PermissionDenied => Error::PermissionDenied,
        rusty_v4l2::Error::InvalidParam => Error::InvalidConfig("v4l2 rejected parameters".into()),
        rusty_v4l2::Error::NotSupported => {
            Error::InvalidConfig("device does not support requested capability".into())
        }
        rusty_v4l2::Error::Disconnected => Error::Disconnected,
        _ => Error::InvalidConfig(format!("{e}")),
    }
}
