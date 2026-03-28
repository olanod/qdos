/// Conduit error.
#[derive(Debug)]
pub enum Error {
    /// Device not found.
    DeviceNotFound,
    /// Device is busy.
    DeviceBusy,
    /// Permission denied.
    PermissionDenied,
    /// Invalid configuration or parameter.
    InvalidConfig(String),
    /// Stream overrun (capture) or underrun (playback).
    Xrun,
    /// Device was disconnected mid-stream.
    Disconnected,
    /// OS-level error.
    Os(rustix::io::Errno),
    /// Audio backend error.
    #[cfg(feature = "audio")]
    Audio(rusty_alsa::Error),
}

pub type Result<T> = core::result::Result<T, Error>;

#[cfg(feature = "audio")]
impl From<rusty_alsa::Error> for Error {
    fn from(e: rusty_alsa::Error) -> Self {
        match e {
            rusty_alsa::Error::DeviceNotFound => Error::DeviceNotFound,
            rusty_alsa::Error::DeviceBusy => Error::DeviceBusy,
            rusty_alsa::Error::PermissionDenied => Error::PermissionDenied,
            rusty_alsa::Error::Xrun => Error::Xrun,
            other => Error::Audio(other),
        }
    }
}

impl From<rustix::io::Errno> for Error {
    fn from(e: rustix::io::Errno) -> Self {
        Error::Os(e)
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::DeviceNotFound => write!(f, "device not found"),
            Error::DeviceBusy => write!(f, "device busy"),
            Error::PermissionDenied => write!(f, "permission denied"),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Xrun => write!(f, "stream xrun"),
            Error::Disconnected => write!(f, "device disconnected"),
            Error::Os(e) => write!(f, "os error: {e}"),
            #[cfg(feature = "audio")]
            Error::Audio(e) => write!(f, "audio: {e}"),
        }
    }
}

impl std::error::Error for Error {}
