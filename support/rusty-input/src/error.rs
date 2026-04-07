/// Errors from rusty-input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Device file does not exist.
    DeviceNotFound,
    /// Insufficient permissions to open device.
    PermissionDenied,
    /// Device is in use by another process.
    DeviceBusy,
    /// Device was disconnected.
    Disconnected,
    /// Operation would block.
    WouldBlock,
    /// Read returned fewer bytes than `struct input_event`.
    ShortRead,
    /// The path did not resolve to a character device (e.g. was a symlink,
    /// regular file, or directory).
    NotACharacterDevice,
    /// Operation not supported by this device.
    NotSupported,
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
            11 => Error::WouldBlock,       // EAGAIN
            25 => Error::NotSupported,     // ENOTTY
            _ => Error::Os(e.raw_os_error()),
        }
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::DeviceNotFound => write!(f, "device not found"),
            Self::PermissionDenied => write!(f, "permission denied"),
            Self::DeviceBusy => write!(f, "device busy"),
            Self::Disconnected => write!(f, "device disconnected"),
            Self::WouldBlock => write!(f, "would block"),
            Self::ShortRead => write!(f, "short read"),
            Self::NotACharacterDevice => write!(f, "not a character device"),
            Self::NotSupported => write!(f, "not supported"),
            Self::Os(errno) => write!(f, "os error {errno}"),
        }
    }
}

impl core::error::Error for Error {}
