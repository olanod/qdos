//! V4L2 kernel ABI structs matching `linux/videodev2.h`.

// -- Pixel formats (fourcc) --

/// Pixel format as a V4L2 fourcc code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct PixelFormat(pub u32);

impl PixelFormat {
    pub const YUYV: Self = Self(fourcc(b"YUYV"));
    pub const MJPEG: Self = Self(fourcc(b"MJPG"));
    pub const NV12: Self = Self(fourcc(b"NV12"));
    pub const NV21: Self = Self(fourcc(b"NV21"));
    pub const RGB24: Self = Self(fourcc(b"RGB3"));
    pub const BGR24: Self = Self(fourcc(b"BGR3"));
    pub const GREY: Self = Self(fourcc(b"GREY"));
    pub const H264: Self = Self(fourcc(b"H264"));

    /// Bytes per pixel for uncompressed formats. Returns 0 for compressed.
    pub const fn bytes_per_pixel(self) -> usize {
        match self.0 {
            x if x == Self::YUYV.0 => 2,
            x if x == Self::NV12.0 || x == Self::NV21.0 => 1, // per plane avg
            x if x == Self::RGB24.0 || x == Self::BGR24.0 => 3,
            x if x == Self::GREY.0 => 1,
            _ => 0,
        }
    }
}

impl core::fmt::Display for PixelFormat {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let b = self.0.to_le_bytes();
        for &byte in &b {
            if byte.is_ascii_graphic() {
                write!(f, "{}", byte as char)?;
            } else {
                write!(f, "?")?;
            }
        }
        Ok(())
    }
}

const fn fourcc(b: &[u8; 4]) -> u32 {
    (b[0] as u32) | (b[1] as u32) << 8 | (b[2] as u32) << 16 | (b[3] as u32) << 24
}

// -- Capability flags --

pub const CAP_VIDEO_CAPTURE: u32 = 0x0000_0001;
pub const CAP_STREAMING: u32 = 0x0400_0000;
pub const CAP_DEVICE_CAPS: u32 = 0x8000_0000;

// -- Buffer types --

pub const BUF_TYPE_VIDEO_CAPTURE: u32 = 1;

// -- Memory types --

pub const MEMORY_MMAP: u32 = 1;

// -- Field types --

pub const FIELD_NONE: u32 = 1;
pub const FIELD_ANY: u32 = 0;

// -- Ioctl structs --

/// VIDIOC_QUERYCAP result.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct V4l2Capability {
    pub driver: [u8; 16],
    pub card: [u8; 32],
    pub bus_info: [u8; 32],
    pub version: u32,
    pub capabilities: u32,
    pub device_caps: u32,
    pub reserved: [u32; 3],
}

impl V4l2Capability {
    pub fn zeroed() -> Self {
        unsafe { core::mem::zeroed() }
    }

    /// Get the driver name as a string slice.
    pub fn driver_name(&self) -> &str {
        cstr_to_str(&self.driver)
    }

    /// Get the card name as a string slice.
    pub fn card_name(&self) -> &str {
        cstr_to_str(&self.card)
    }

    /// Effective capability flags (device_caps if available, else capabilities).
    pub fn effective_caps(&self) -> u32 {
        if self.capabilities & CAP_DEVICE_CAPS != 0 {
            self.device_caps
        } else {
            self.capabilities
        }
    }
}

/// VIDIOC_S_FMT / VIDIOC_G_FMT — format negotiation.
///
/// We only support the pix (single-plane) variant.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct V4l2Format {
    pub type_: u32,
    pub pix: V4l2PixFormat,
    // The kernel union is 200 bytes for fmt; pix is the largest single-plane variant.
    // Pad to match the full union size.
    _padding: [u8; 200 - core::mem::size_of::<V4l2PixFormat>()],
}

impl V4l2Format {
    pub fn capture(width: u32, height: u32, pixelformat: PixelFormat) -> Self {
        let mut fmt: Self = unsafe { core::mem::zeroed() };
        fmt.type_ = BUF_TYPE_VIDEO_CAPTURE;
        fmt.pix.width = width;
        fmt.pix.height = height;
        fmt.pix.pixelformat = pixelformat;
        fmt.pix.field = FIELD_ANY;
        fmt
    }
}

/// Single-plane pixel format.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct V4l2PixFormat {
    pub width: u32,
    pub height: u32,
    pub pixelformat: PixelFormat,
    pub field: u32,
    pub bytesperline: u32,
    pub sizeimage: u32,
    pub colorspace: u32,
    pub priv_: u32,
    pub flags: u32,
    pub enc: u32, // ycbcr_enc or hsv_enc union
    pub quantization: u32,
    pub xfer_func: u32,
}

/// VIDIOC_REQBUFS — request mmap buffers.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct V4l2RequestBuffers {
    pub count: u32,
    pub type_: u32,
    pub memory: u32,
    pub capabilities: u32,
    pub flags: u8,
    pub reserved: [u8; 3],
}

impl V4l2RequestBuffers {
    pub fn mmap_capture(count: u32) -> Self {
        let mut rb: Self = unsafe { core::mem::zeroed() };
        rb.count = count;
        rb.type_ = BUF_TYPE_VIDEO_CAPTURE;
        rb.memory = MEMORY_MMAP;
        rb
    }
}

/// VIDIOC_QUERYBUF / VIDIOC_QBUF / VIDIOC_DQBUF — buffer metadata.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct V4l2Buffer {
    pub index: u32,
    pub type_: u32,
    pub bytesused: u32,
    pub flags: u32,
    pub field: u32,
    pub timestamp: Timeval,
    pub timecode: V4l2Timecode,
    pub sequence: u32,
    pub memory: u32,
    pub m: V4l2BufferUnion,
    pub length: u32,
    pub reserved2: u32,
    pub request_fd: u32, // union with reserved
}

impl V4l2Buffer {
    pub fn mmap_capture(index: u32) -> Self {
        let mut buf: Self = unsafe { core::mem::zeroed() };
        buf.index = index;
        buf.type_ = BUF_TYPE_VIDEO_CAPTURE;
        buf.memory = MEMORY_MMAP;
        buf
    }
}

/// Union for buffer offset/userptr/fd.
#[derive(Clone, Copy)]
#[repr(C)]
pub union V4l2BufferUnion {
    pub offset: u32,
    pub userptr: usize,
    pub planes: usize, // pointer
    pub fd: i32,
}

impl core::fmt::Debug for V4l2BufferUnion {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "V4l2BufferUnion(..)")
    }
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct Timeval {
    pub tv_sec: i64,
    pub tv_usec: i64,
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct V4l2Timecode {
    pub type_: u32,
    pub flags: u32,
    pub frames: u8,
    pub seconds: u8,
    pub minutes: u8,
    pub hours: u8,
    pub userbits: [u8; 4],
}

/// VIDIOC_STREAMON / VIDIOC_STREAMOFF argument (just the buffer type).
pub type StreamType = u32;

/// Extract a &str from a null-terminated C string in a fixed buffer.
fn cstr_to_str(buf: &[u8]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    core::str::from_utf8(&buf[..end]).unwrap_or("")
}
