/// V4L2 device error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Device file does not exist.
    DeviceNotFound,
    /// Device is in use by another process.
    DeviceBusy,
    /// Insufficient permissions to open device.
    PermissionDenied,
    /// Invalid parameter value (format, resolution, etc.).
    InvalidParam,
    /// Device does not support the requested capability.
    NotSupported,
    /// No buffers available for dequeue (non-blocking mode).
    WouldBlock,
    /// Device was disconnected.
    Disconnected,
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
            19 => Error::Disconnected,     // ENODEV
            22 => Error::InvalidParam,     // EINVAL
            11 => Error::WouldBlock,       // EAGAIN
            25 => Error::NotSupported,     // ENOTTY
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
            Error::NotSupported => write!(f, "not supported"),
            Error::WouldBlock => write!(f, "would block"),
            Error::Disconnected => write!(f, "device disconnected"),
            Error::Os(errno) => write!(f, "os error {errno}"),
        }
    }
}

impl core::error::Error for Error {}
