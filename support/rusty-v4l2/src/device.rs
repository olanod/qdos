//! V4L2 capture device with typestate lifecycle.
//!
//! ```text
//! Open → configure() → start() → Streaming (dequeue/requeue loop)
//!                                     │
//!                                     └─ stop() → Open (can reconfigure)
//! ```

use core::ffi::CStr;
use core::marker::PhantomData;

use rustix::fd::{AsFd, OwnedFd};

use crate::error::{Error, Result};
use crate::sys::abi::*;
use crate::sys::{self, ioctl as cmd, ioctl_update};

// -- State markers --

/// Device opened, not yet configured or streaming.
pub struct Open;
/// Actively streaming video frames.
pub struct Streaming;

/// Negotiated capture format.
#[derive(Debug, Clone)]
pub struct Config {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    /// Bytes per scanline (set by driver after negotiation).
    pub bytesperline: u32,
    /// Total image size in bytes (set by driver).
    pub sizeimage: u32,
}

impl Config {
    /// Request a capture format. The driver may adjust width/height/format.
    pub fn new(width: u32, height: u32, format: PixelFormat) -> Self {
        Config {
            width,
            height,
            format,
            bytesperline: 0,
            sizeimage: 0,
        }
    }
}

/// Device capabilities extracted from VIDIOC_QUERYCAP.
#[derive(Debug, Clone)]
pub struct Capabilities {
    pub driver: [u8; 16],
    pub card: [u8; 32],
    pub can_capture: bool,
    pub can_stream: bool,
}

/// A captured video frame — borrowed data from a memory-mapped kernel buffer.
///
/// Must be returned via [`Device::requeue`] to release the buffer back to the driver.
pub struct Frame<'a> {
    /// Raw pixel data.
    pub data: &'a [u8],
    /// Buffer index (for requeueing).
    pub(crate) index: u32,
    /// Bytes actually used by this frame.
    pub bytesused: u32,
    /// Frame sequence number from the driver.
    pub sequence: u32,
    /// Timestamp (seconds since boot).
    pub timestamp_sec: i64,
    /// Timestamp (microseconds part).
    pub timestamp_usec: i64,
    _marker: PhantomData<&'a ()>,
}

/// A V4L2 video capture device.
pub struct Device<S> {
    fd: OwnedFd,
    config: Config,
    buffers: BufferPool,
    _state: PhantomData<S>,
}

/// Mapped kernel buffers.
struct BufferPool {
    maps: [MappedBuffer; MAX_BUFFERS],
    count: usize,
}

struct MappedBuffer {
    ptr: *mut u8,
    len: usize,
}

const MAX_BUFFERS: usize = 8;

impl Default for BufferPool {
    fn default() -> Self {
        BufferPool {
            maps: [const {
                MappedBuffer {
                    ptr: core::ptr::null_mut(),
                    len: 0,
                }
            }; MAX_BUFFERS],
            count: 0,
        }
    }
}

impl Drop for BufferPool {
    fn drop(&mut self) {
        for i in 0..self.count {
            let m = &self.maps[i];
            if !m.ptr.is_null() {
                unsafe {
                    let _ = rustix::mm::munmap(m.ptr as *mut _, m.len);
                }
            }
        }
    }
}

impl<S> AsFd for Device<S> {
    fn as_fd(&self) -> rustix::fd::BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl<S> core::fmt::Debug for Device<S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Device")
            .field("config", &self.config)
            .finish()
    }
}

// -- Open --

impl Device<Open> {
    /// Open `/dev/video{index}` for capture.
    pub fn open(index: u32) -> Result<Self> {
        Self::open_inner(index, false)
    }

    /// Open `/dev/video{index}` for capture in nonblocking mode.
    ///
    /// When nonblocking, [`Device::dequeue`] returns [`Error::WouldBlock`]
    /// instead of blocking when no frame is ready. Use the [`AsFd`] impl
    /// to register with an async reactor for readiness notifications.
    pub fn open_nonblock(index: u32) -> Result<Self> {
        Self::open_inner(index, true)
    }

    fn open_inner(index: u32, nonblock: bool) -> Result<Self> {
        use rustix::fs::{Mode, OFlags, open};

        let mut buf = [0u8; 24];
        let path = video_path(&mut buf, index);
        let mut flags = OFlags::RDWR | OFlags::CLOEXEC;
        if nonblock {
            flags |= OFlags::NONBLOCK;
        }
        let fd = open(path, flags, Mode::empty()).map_err(Error::from)?;

        // Verify device supports video capture + streaming
        let mut cap = V4l2Capability::zeroed();
        unsafe { ioctl_update::<{ cmd::QUERYCAP }, _>(&fd, &mut cap) }?;

        let caps = cap.effective_caps();
        if caps & CAP_VIDEO_CAPTURE == 0 {
            return Err(Error::NotSupported);
        }
        if caps & CAP_STREAMING == 0 {
            return Err(Error::NotSupported);
        }

        Ok(Device {
            fd,
            config: Config::new(0, 0, PixelFormat::YUYV),
            buffers: BufferPool::default(),
            _state: PhantomData,
        })
    }

    /// Query device capabilities.
    pub fn capabilities(&self) -> Result<Capabilities> {
        let mut cap = V4l2Capability::zeroed();
        unsafe { ioctl_update::<{ cmd::QUERYCAP }, _>(&self.fd, &mut cap) }?;
        let caps = cap.effective_caps();
        Ok(Capabilities {
            driver: cap.driver,
            card: cap.card,
            can_capture: caps & CAP_VIDEO_CAPTURE != 0,
            can_stream: caps & CAP_STREAMING != 0,
        })
    }

    /// Negotiate format and prepare for streaming.
    ///
    /// The driver may adjust the requested width/height/format.
    /// Check the returned `config()` for the actual negotiated values.
    pub fn configure(mut self, cfg: Config) -> Result<Self> {
        let mut fmt = V4l2Format::capture(cfg.width, cfg.height, cfg.format);
        unsafe { ioctl_update::<{ cmd::S_FMT }, _>(&self.fd, &mut fmt) }?;

        self.config = Config {
            width: fmt.pix.width,
            height: fmt.pix.height,
            format: fmt.pix.pixelformat,
            bytesperline: fmt.pix.bytesperline,
            sizeimage: fmt.pix.sizeimage,
        };

        Ok(self)
    }

    /// Get the current negotiated format.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Request mmap buffers and start streaming.
    pub fn start(self) -> Result<Device<Streaming>> {
        self.start_inner(4)
    }

    /// Request mmap buffers with a specific count and start streaming.
    pub fn start_with_buffers(self, count: u32) -> Result<Device<Streaming>> {
        if count as usize > MAX_BUFFERS {
            return Err(Error::InvalidParam);
        }
        self.start_inner(count)
    }

    fn start_inner(self, buf_count: u32) -> Result<Device<Streaming>> {
        let Device {
            fd,
            config,
            mut buffers,
            _state,
        } = self;

        // Request buffers
        let mut req = V4l2RequestBuffers::mmap_capture(buf_count);
        unsafe { ioctl_update::<{ cmd::REQBUFS }, _>(&fd, &mut req) }?;

        let count = req.count as usize;
        if count == 0 {
            return Err(Error::NotSupported);
        }
        if count > MAX_BUFFERS {
            return Err(Error::InvalidParam);
        }

        // Map each buffer and enqueue it
        for i in 0..count {
            let mut vbuf = V4l2Buffer::mmap_capture(i as u32);
            unsafe { ioctl_update::<{ cmd::QUERYBUF }, _>(&fd, &mut vbuf) }?;

            let ptr = unsafe {
                rustix::mm::mmap(
                    core::ptr::null_mut(),
                    vbuf.length as usize,
                    rustix::mm::ProtFlags::READ | rustix::mm::ProtFlags::WRITE,
                    rustix::mm::MapFlags::SHARED,
                    &fd,
                    vbuf.m.offset as u64,
                )
                .map_err(Error::from)?
            } as *mut u8;

            buffers.maps[i] = MappedBuffer {
                ptr,
                len: vbuf.length as usize,
            };

            // Enqueue buffer for capture
            unsafe { ioctl_update::<{ cmd::QBUF }, _>(&fd, &mut vbuf) }?;
        }
        buffers.count = count;

        // Start streaming
        let mut type_ = BUF_TYPE_VIDEO_CAPTURE;
        unsafe { ioctl_update::<{ cmd::STREAMON }, _>(&fd, &mut type_) }?;

        Ok(Device {
            fd,
            config,
            buffers,
            _state: PhantomData,
        })
    }
}

// -- Streaming --

impl Device<Streaming> {
    /// Dequeue a captured frame from the driver.
    ///
    /// Blocks until a frame is available (use `wait()` or `AsFd` for
    /// non-blocking / async readiness).
    pub fn dequeue(&self) -> Result<Frame<'_>> {
        let mut vbuf = V4l2Buffer::mmap_capture(0);
        unsafe { ioctl_update::<{ cmd::DQBUF }, _>(&self.fd, &mut vbuf) }?;

        let idx = vbuf.index as usize;
        if idx >= self.buffers.count {
            return Err(Error::InvalidParam);
        }
        let m = &self.buffers.maps[idx];
        let used = (vbuf.bytesused as usize).min(m.len);

        Ok(Frame {
            data: unsafe { core::slice::from_raw_parts(m.ptr, used) },
            index: vbuf.index,
            bytesused: vbuf.bytesused,
            sequence: vbuf.sequence,
            timestamp_sec: vbuf.timestamp.tv_sec,
            timestamp_usec: vbuf.timestamp.tv_usec,
            _marker: PhantomData,
        })
    }

    /// Return a frame to the driver for reuse.
    pub fn requeue(&self, frame: Frame<'_>) -> Result<()> {
        let mut vbuf = V4l2Buffer::mmap_capture(frame.index);
        unsafe { ioctl_update::<{ cmd::QBUF }, _>(&self.fd, &mut vbuf) }?;
        Ok(())
    }

    /// Wait for a frame to be ready, up to `timeout_ms`.
    pub fn wait(&self, timeout_ms: u32) -> Result<bool> {
        use rustix::event::{PollFd, PollFlags, poll};
        let mut pfds = [PollFd::new(&self.fd, PollFlags::IN)];
        let ts = rustix::event::Timespec {
            tv_sec: (timeout_ms / 1000) as i64,
            tv_nsec: ((timeout_ms % 1000) as i64) * 1_000_000,
        };
        let n = poll(&mut pfds, Some(&ts)).map_err(Error::from)?;
        Ok(n > 0)
    }

    /// Get the negotiated format.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Stop streaming and return to Open state for reconfiguration.
    pub fn stop(self) -> Result<Device<Open>> {
        let Device {
            fd,
            config,
            buffers,
            _state,
        } = self;

        let mut type_ = BUF_TYPE_VIDEO_CAPTURE;
        unsafe { ioctl_update::<{ cmd::STREAMOFF }, _>(&fd, &mut type_) }?;

        // Unmap buffers then release them in the driver
        drop(buffers);
        let mut req = V4l2RequestBuffers::mmap_capture(0);
        let _ = unsafe { ioctl_update::<{ cmd::REQBUFS }, _>(&fd, &mut req) };

        Ok(Device {
            fd,
            config,
            buffers: BufferPool::default(),
            _state: PhantomData,
        })
    }
}

// -- Path helper --

fn video_path(buf: &mut [u8; 24], index: u32) -> &CStr {
    let mut i = 0;
    for &b in b"/dev/video" {
        buf[i] = b;
        i += 1;
    }
    i += sys::fmt_u32(&mut buf[i..], index);
    buf[i] = 0;
    CStr::from_bytes_with_nul(&buf[..i + 1]).unwrap()
}
