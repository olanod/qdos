use rkyv::{Archive, Deserialize, Serialize};

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Event {
    Added(Info),
    Removed(Info),
    Changed(Info),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct Info {
    pub path: String,
    pub modalias: Option<String>,
    pub subsystem: Option<String>,
    pub devname: Option<String>,
}
