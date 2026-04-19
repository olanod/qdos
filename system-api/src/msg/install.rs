//! Installer wire types for the first-boot wizard.

use rkyv::{Archive, Deserialize, Serialize};

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Request {
    /// List available disks for installation.
    ListDisks,
    /// Format and install to the given device (e.g. "vda", "mmcblk1").
    Install { device: String },
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Response {
    Disks(Vec<DiskInfo>),
    /// Installation completed, filesystem mounted at the given path.
    Installed { mount_point: String },
    Error(String),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Event {
    /// No persistent root found — installer should be shown.
    Needed,
    /// Installation progress update.
    Progress(String),
    /// Installation completed successfully.
    Complete,
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Msg {
    Request(Request),
    Response(Response),
    Event(Event),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct DiskInfo {
    /// Device name without /dev/ prefix (e.g. "vda", "sda", "mmcblk1").
    pub device: String,
    /// Total size in megabytes.
    pub size_mb: u64,
    /// True if a filesystem was detected (will be overwritten on install).
    pub has_filesystem: bool,
    /// True if this is the recommended install target (largest non-removable).
    pub recommended: bool,
}
