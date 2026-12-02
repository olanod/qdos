pub mod audio;
pub mod device;
pub mod display;
pub mod input;
pub mod install;
#[cfg(feature = "log")]
pub mod log;
pub mod network;
pub mod storage;
pub mod system;

use derive_more::From;
use rkyv::{Archive, Deserialize, Serialize};

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum ClientMsg {
    Subscribe {
        pattern: String,
    },
    Unsubscribe {
        pattern: String,
    },
    Publish(Envelope),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum ServerMsg {
    Delivery(Envelope),
    Ack,
    Error(String),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct Envelope {
    pub topic: String,
    pub msg: Msg,
}

impl Envelope {
    pub fn new(topic: impl Into<String>, msg: impl Into<Msg>) -> Self {
        Self {
            topic: topic.into(),
            msg: msg.into(),
        }
    }
}

#[derive(Clone, Debug, From, Archive, Serialize, Deserialize)]
pub enum Msg {
    Audio(audio::Msg),
    Device(device::Event),
    System(system::Msg),
    Storage(storage::Event),
    Network(network::Msg),
    Display(display::Event),
    Input(input::Msg),
    Install(install::Msg),
    #[cfg(feature = "log")]
    Log(log::Msg),
}

/// Allow `system::Event` to convert directly to `Msg` for backwards compat.
impl From<system::Event> for Msg {
    fn from(e: system::Event) -> Self {
        Self::System(system::Msg::Event(e))
    }
}
