//! Error types for rusty-alsa.

/// Audio device error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Device file does not exist.
    DeviceNotFound,
    /// Device is in use by another process.
    DeviceBusy,
    /// Insufficient permissions to open device.
    PermissionDenied,
    /// Invalid parameter value.
    InvalidParam,
    /// Buffer underrun (playback) or overrun (capture).
    Xrun,
    /// Device is suspended (power management).
    Suspended,
    /// Operation would block (non-blocking mode).
    WouldBlock,
    /// Wrong element type for the requested operation.
    WrongType,
    /// Raw errno for unmapped errors.
    Os(i32),
}

pub type Result<T> = core::result::Result<T, Error>;

impl From<rustix::io::Errno> for Error {
    fn from(e: rustix::io::Errno) -> Self {
        match e.raw_os_error() {
            2 => Error::DeviceNotFound,    // ENOENT
            13 => Error::PermissionDenied, // EACCES
            16 => Error::DeviceBusy,       // EBUSY
            22 => Error::InvalidParam,     // EINVAL
            32 => Error::Xrun,             // EPIPE
            86 => Error::Suspended,        // ESTRPIPE
            11 => Error::WouldBlock,       // EAGAIN
            _ => Error::Os(e.raw_os_error()),
        }
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::DeviceNotFound => write!(f, "device not found"),
            Error::DeviceBusy => write!(f, "device busy"),
            Error::PermissionDenied => write!(f, "permission denied"),
            Error::InvalidParam => write!(f, "invalid parameter"),
            Error::Xrun => write!(f, "buffer xrun"),
            Error::Suspended => write!(f, "device suspended"),
            Error::WouldBlock => write!(f, "would block"),
            Error::WrongType => write!(f, "wrong control type"),
            Error::Os(errno) => write!(f, "os error {errno}"),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for Error {}
