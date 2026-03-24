use std::collections::BTreeMap;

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
    Create(CreateSpace),
    Update(UpdateSpace),
    Get(H3Cell),
    /// List spaces in a region. None = list all.
    List(Option<H3Cell>),
    Delete(H3Cell),
    /// Join a remote space discovered via gossipsub.
    /// Creates a local SpaceHandle so we can participate in the space.
    Join(H3Cell),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct CreateSpace {
    /// H3 res12 cell for this space.
    pub cell: H3Cell,
    /// Parent region (res7).
    pub region: H3Cell,
    /// Adjacent parent space within the region (None = direct root of region).
    pub parent: Option<H3Cell>,
    pub kind: SpaceKind,
}

/// Partial update — only provided fields are applied.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct UpdateSpace {
    /// Which space to update.
    pub cell: H3Cell,
    /// Replace the space kind.
    pub kind: Option<SpaceKind>,
    /// Merge into existing layers (add/replace named groups).
    pub layers: BTreeMap<String, Vec<u8>>,
    /// Merge into existing metadata (add/replace keys).
    pub meta: BTreeMap<String, String>,
    /// Keys to remove from metadata.
    pub remove_meta: Vec<String>,
    /// Layer names to remove.
    pub remove_layers: Vec<String>,
}

// -- Responses (system → client) --

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Response {
    Info(SpaceInfo),
    Listed(Vec<SpaceInfo>),
    Deleted,
    Joined(SpaceInfo),
    Error(String),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct SpaceInfo {
    /// H3 res12 cell.
    pub cell: H3Cell,
    /// Parent region (res7).
    pub region: H3Cell,
    /// Adjacent parent space (None = root of region).
    pub parent: Option<H3Cell>,
    pub kind: SpaceKind,
    /// Named groups of res14 cells within this space.
    /// Each `u8` encodes a local res14 child index:
    /// bits `[5:3]` = res13 offset (0–6), bits `[2:0]` = res14 offset (0–6).
    pub layers: BTreeMap<String, Vec<u8>>,
    /// Arbitrary key-value metadata.
    /// UI keys: `ui.space.color` (hex RGB e.g. "#D4B896").
    pub meta: BTreeMap<String, String>,
}

/// What a space specializes in.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum SpaceKind {
    Home,
    Library,
    ArtGallery,
    Store,
    Workshop,
    Garden,
    /// Multi-device shared space.
    Shared,
    /// Catch-all for unlisted kinds.
    Other(String),
}

// -- Events (broadcast) --

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Event {
    Created(SpaceInfo),
    Updated(SpaceInfo),
    Removed(H3Cell),
    Resized(SpaceInfo),
    /// Peer announced presence in a space.
    Announced(H3Cell),
}
