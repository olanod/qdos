pub mod aipe;
pub mod device;
pub mod display;
pub mod machine;
pub mod network;
pub mod region;
pub mod skill;
pub mod space;
pub mod storage;
pub mod system;

use derive_more::From;
use rkyv::{Archive, Deserialize, Serialize};

/// H3 cell index stored as a raw u64 for wire compatibility.
/// Consumers convert to/from `h3o::CellIndex` as needed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Archive, Serialize, Deserialize)]
pub struct H3Cell(pub u64);

impl From<u64> for H3Cell {
    fn from(v: u64) -> Self {
        Self(v)
    }
}

/// Lightweight aipe identifier assigned by the system on creation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Archive, Serialize, Deserialize)]
pub struct AipeId(pub u32);

impl From<u32> for AipeId {
    fn from(v: u32) -> Self {
        Self(v)
    }
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum ClientMsg {
    Subscribe { pattern: String },
    Unsubscribe { pattern: String },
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
    System(system::Event),
    Storage(storage::Msg),
    Region(region::Msg),
    Space(space::Msg),
    Aipe(aipe::Msg),
    Machine(machine::Msg),
    Network(network::Msg),
    Display(display::Msg),
    Skill(skill::Msg),
}
