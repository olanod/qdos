use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Event {
    /// A GPU was probed and its connectors identified. An app is sent it as
    /// [`Update::Display`](crate::Update::Display), with a lease of the card: a
    /// descriptor of it that holds every CRTC and connector the card had then,
    /// through which the process sets modes and draws.
    Ready(DisplayInfo),
    /// A connector's status changed (hotplug).
    ConnectorChanged(ConnectorInfo),
    /// The DRM device was removed. Its lease ended before this was sent.
    Lost { card: String },
}

/// Information about a DRM GPU device and its connectors.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DisplayInfo {
    /// Card name (e.g. "card0")
    pub card: String,
    /// Known connectors on this card
    pub connectors: Vec<ConnectorInfo>,
}

/// A single display connector on a GPU card.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConnectorInfo {
    /// Connector name (e.g. "Virtual-1", "HDMI-A-1")
    pub name: String,
    /// Whether a display is physically connected
    pub connected: bool,
    /// Preferred display mode if connected (e.g. "1920x1080")
    pub preferred_mode: Option<String>,
}
