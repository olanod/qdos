
#[cfg(feature = "device")]
mod device;
#[cfg(feature = "device")]
pub use device::DeviceApi;

#[cfg(feature = "system")]
mod system;
#[cfg(feature = "system")]
pub use system::SystemApi;

#[cfg(feature = "input")]
mod input;
#[cfg(feature = "input")]
pub use input::InputApi;

#[cfg(feature = "storage")]
mod storage;
#[cfg(feature = "storage")]
pub use storage::StorageApi;

#[cfg(feature = "log")]
mod log;
#[cfg(feature = "log")]
pub use log::LogApi;

#[cfg(feature = "log")]
pub(crate) fn no_response() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "no response")
}
