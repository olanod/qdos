pub mod aipe;
#[cfg(feature = "aipex")]
pub mod aipex;
pub mod device;
pub mod display;
pub mod machine;
pub mod network;
pub mod p2p;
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

impl H3Cell {
    /// Extract the H3 resolution (0–15) encoded in bits 52–55.
    pub fn resolution(self) -> u8 {
        ((self.0 >> 52) & 0xF) as u8
    }

    /// True when the stored value looks like a valid H3 cell index:
    /// high nibble is 0x8 (cell mode) and the reserved bit (bit 56) is set.
    pub fn is_valid(self) -> bool {
        // Mode bits [59:56] == 0b0001 (cell) with leading 1-bit at bit 63..59 = 0b1000
        // Combined: top byte should be 0x8x where x encodes mode=1
        // Canonical check: high bit set, mode = 1
        let mode = (self.0 >> 59) & 0xF;
        let high = (self.0 >> 63) & 1;
        high == 1 && mode == 1
    }

    /// True when this is a valid H3 cell at the given resolution.
    pub fn is_resolution(self, res: u8) -> bool {
        self.is_valid() && self.resolution() == res
    }
}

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
    Subscribe {
        pattern: String,
    },
    Unsubscribe {
        pattern: String,
    },
    Publish(Envelope),
    /// Set the space context for this IPC session.
    /// Subsequent Subscribe/Publish are routed to the space's local broker.
    SetContext {
        space: H3Cell,
    },
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum ServerMsg {
    Delivery(Envelope),
    Ack,
    Error(String),
    /// Confirms context was set, returns the resolved cell.
    ContextSet(H3Cell),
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
    Storage(storage::Event),
    Region(region::Msg),
    Space(space::Msg),
    Aipe(aipe::Msg),
    Machine(machine::Msg),
    Network(network::Msg),
    Display(display::Event),
    Skill(skill::Msg),
    P2p(p2p::Msg),
}
