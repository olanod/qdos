use rkyv::{Archive, Deserialize, Serialize};

use super::H3Cell;

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Msg {
    Request(Request),
    Response(Response),
    Event(Event),
}

// -- Requests (client → system) --

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Request {
    Create(CreateRegion),
    Get(H3Cell),
    List,
    Delete(H3Cell),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct CreateRegion {
    /// H3 res7 cell for this region.
    pub cell: H3Cell,
    /// Parent region this one links to (None = root region).
    pub parent: Option<H3Cell>,
}

// -- Responses (system → client) --

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Response {
    Info(RegionInfo),
    Listed(Vec<RegionInfo>),
    Deleted,
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct RegionInfo {
    /// H3 res7 cell.
    pub cell: H3Cell,
    /// Parent region (None = root).
    pub parent: Option<H3Cell>,
    /// Spaces publicly visible in this region.
    pub public_spaces: Vec<H3Cell>,
}

// -- Events (broadcast) --

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Event {
    Created(RegionInfo),
    Removed(H3Cell),
    Resized(RegionInfo),
}
