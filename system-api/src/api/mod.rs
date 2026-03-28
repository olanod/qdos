use std::io;

use crate::msg::Envelope;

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

#[cfg(feature = "skill")]
mod skill;
#[cfg(feature = "skill")]
pub use skill::SkillRegistry;

#[cfg(feature = "storage")]
mod storage;
#[cfg(feature = "storage")]
pub use storage::StorageApi;

pub(crate) fn unexpected(envelope: &Envelope) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("unexpected response: {:?}", envelope.msg),
    )
}

pub(crate) fn no_response() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "no response")
}
