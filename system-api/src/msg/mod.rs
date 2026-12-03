pub mod device;
pub mod display;
pub mod input;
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
    Device(device::Event),
    System(system::Msg),
    Storage(storage::Event),
    Network(network::Msg),
    Display(display::Event),
    Input(input::Msg),
    #[cfg(feature = "log")]
    Log(log::Msg),
}

impl Msg {
    /// The event this is for the user process: none for a raw device event or a
    /// log message.
    pub fn event(&self) -> Option<crate::Event> {
        use crate::Event;
        Some(match self {
            Msg::System(system::Msg::Event(e)) => Event::System(e.clone()),
            Msg::Storage(e) => Event::Storage(e.clone()),
            Msg::Network(network::Msg::Event(e)) => Event::Network(e.clone()),
            Msg::Display(e) => Event::Display(e.clone()),
            Msg::Input(input::Msg::Event(e)) => Event::Input(e.clone()),
            Msg::Device(_) => return None,
            #[cfg(feature = "log")]
            Msg::Log(_) => return None,
        })
    }
}

/// Allow `system::Event` to convert directly to `Msg` for backwards compat.
impl From<system::Event> for Msg {
    fn from(e: system::Event) -> Self {
        Self::System(system::Msg::Event(e))
    }
}
