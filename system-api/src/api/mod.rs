use std::io;

#[cfg(feature = "device")]
mod device;
#[cfg(feature = "device")]
pub use device::DeviceApi;

#[cfg(feature = "system")]
mod system;
#[cfg(feature = "system")]
pub use system::SystemApi;

#[cfg(feature = "audio")]
mod audio;
#[cfg(feature = "audio")]
pub use audio::AudioApi;

#[cfg(feature = "network")]
mod network;
#[cfg(feature = "network")]
pub use network::NetworkApi;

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

pub(crate) fn no_response() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "no response")
}
