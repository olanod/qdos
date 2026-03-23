use rkyv::{Archive, Deserialize, Serialize};

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Msg {
    Event(Event),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Event {
    /// A GPU was probed and its connectors identified.
    Ready(DisplayInfo),
    /// A connector's status changed (hotplug).
    ConnectorChanged(ConnectorInfo),
    /// The compositor has taken over the DRM device and set a mode.
    Modesetting {
        card: String,
        connector: String,
        mode: String,
    },
    /// The Wayland compositor is ready and listening on a socket.
    CompositorReady { socket: String },
    /// The DRM device was removed.
    Lost { card: String },
}

/// Information about a DRM GPU device and its connectors.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct DisplayInfo {
    /// Card name (e.g. "card0")
    pub card: String,
    /// Device path (e.g. "/dev/dri/card0")
    pub dev_path: String,
    /// Known connectors on this card
    pub connectors: Vec<ConnectorInfo>,
}

/// A single display connector on a GPU card.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct ConnectorInfo {
    /// Connector name (e.g. "Virtual-1", "HDMI-A-1")
    pub name: String,
    /// Whether a display is physically connected
    pub connected: bool,
    /// Preferred display mode if connected (e.g. "1920x1080")
    pub preferred_mode: Option<String>,
}
