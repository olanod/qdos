use serde::{Deserialize, Serialize};

/// Glasses: a USB device of a model the crate `glasses` knows by its ids.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GlassesInfo {
    /// The device's name in sysfs, such as `1-1`: unique while it is plugged.
    pub name: String,
    pub vendor: u16,
    pub product: u16,
}

/// The glasses themselves reach an app only as descriptors.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Event {
    /// An app is sent it as [`Update::Glasses`](crate::Update::Glasses), with the
    /// device's descriptor.
    Added(GlassesInfo),
    /// Their interfaces were taken back from the descriptor, and every copy of it,
    /// before this was sent.
    Removed { name: String },
}
