#[cfg(feature = "device")]
mod device;
#[cfg(feature = "device")]
pub use device::DeviceApi;

#[cfg(feature = "system")]
mod system;
#[cfg(feature = "system")]
pub use system::SystemApi;
