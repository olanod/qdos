use rkyv::{Archive, Deserialize, Serialize};

use super::H3Cell;

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Msg {
    Request(Request),
    Response(Response),
    Event(Event),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Request {
    JoinSpace(H3Cell),
    LeaveSpace(H3Cell),
    ListPeers(H3Cell),
    Broadcast { space: H3Cell, payload: Vec<u8> },
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Response {
    Joined(H3Cell),
    Left(H3Cell),
    Peers { space: H3Cell, count: u32 },
    Error(String),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Event {
    /// A peer was discovered on the LAN (mDNS).
    PeerDiscovered { peer: String },
    /// A previously discovered peer expired.
    PeerExpired { peer: String },
    /// Data received on a space's gossipsub topic.
    Received {
        space: H3Cell,
        peer: String,
        payload: Vec<u8>,
    },
    /// A remote peer subscribed to a space topic.
    SpaceDiscovered { space: H3Cell, peer: String },
    /// A remote peer unsubscribed from a space topic.
    SpaceLost { space: H3Cell, peer: String },
    /// Identify protocol received peer info.
    PeerIdentified {
        peer: String,
        agent_version: String,
        observed_addr: String,
    },
}
