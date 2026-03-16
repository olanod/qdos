use rkyv::{Archive, Deserialize, Serialize};

use super::AipeId;

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Msg {
    Request(Request),
    Response(Response),
    Event(Event),
}

// -- Requests (client → system) --

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Request {
    /// Allocate a linux container for an aipe.
    /// `bundle` selects the OCI bundle name under `/qdos/bundles/`.
    /// None defaults to "aipe".
    Allocate {
        aipe: AipeId,
        bundle: Option<String>,
    },
    /// Release an aipe's machine.
    Release { aipe: AipeId },
    /// Query machine status.
    Status { aipe: AipeId },
}

// -- Responses (system → client) --

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Response {
    Info(MachineInfo),
    Released,
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct MachineInfo {
    pub aipe: AipeId,
    pub status: MachineStatus,
    /// Whether a terminal session is attached.
    pub terminal: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Archive, Serialize, Deserialize)]
pub enum MachineStatus {
    Running,
    Stopped,
    Starting,
    Stopping,
}

// -- Events (broadcast) --

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Event {
    Allocated(MachineInfo),
    Released { aipe: AipeId },
    StatusChanged { aipe: AipeId, status: MachineStatus },
    AllocationFailed { aipe: AipeId, reason: String },
}
