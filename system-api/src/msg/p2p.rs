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
    PeerJoined { space: H3Cell, peer: String },
    PeerLeft { space: H3Cell, peer: String },
    Received { space: H3Cell, peer: String, payload: Vec<u8> },
    SpaceDiscovered { space: H3Cell, peer: String },
    SpaceLost { space: H3Cell, peer: String },
}
