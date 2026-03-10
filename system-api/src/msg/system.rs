use rkyv::{Archive, Deserialize, Serialize};

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Event {
    Ready,
    Stopping,
    Status(Status),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct Status {
    pub device_count: u64,
    pub module_count: u64,
    pub uptime_secs: u64,
}
