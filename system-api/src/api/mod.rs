use std::io;

#[cfg(feature = "device")]
mod device;
#[cfg(feature = "device")]
pub use device::DeviceApi;

#[cfg(feature = "system")]
mod system;
#[cfg(feature = "system")]
pub use system::SystemApi;

#[cfg(feature = "region")]
mod region;
#[cfg(feature = "region")]
pub use region::RegionApi;

#[cfg(feature = "space")]
mod space;
#[cfg(feature = "space")]
pub use space::SpaceApi;

#[cfg(feature = "aipe")]
mod aipe;
#[cfg(feature = "aipe")]
pub use aipe::AipeApi;

#[cfg(feature = "machine")]
mod machine;
#[cfg(feature = "machine")]
pub use machine::MachineApi;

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

#[cfg(feature = "skill")]
mod skill;
#[cfg(feature = "skill")]
pub use skill::SkillRegistry;

#[cfg(feature = "storage")]
mod storage;
#[cfg(feature = "storage")]
pub use storage::StorageApi;

#[cfg(feature = "log")]
mod log;
#[cfg(feature = "log")]
pub use log::LogApi;

#[cfg(feature = "surface")]
mod surface;
#[cfg(feature = "surface")]
pub use surface::SurfaceApi;

#[cfg(all(feature = "surface", feature = "transport-unix"))]
mod surface_scm;
#[cfg(all(feature = "surface", feature = "transport-unix"))]
pub use surface_scm::SurfaceScmApi;

pub mod speech;

pub(crate) fn no_response() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "no response")
}
