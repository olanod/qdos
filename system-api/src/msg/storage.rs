use rkyv::{Archive, Deserialize, Serialize};

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Msg {
    Event(Event),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Event {
    /// The primary qdos system partition (label "qdos") was found and mounted at /qdos.
    Root(MountInfo),
    /// A data btrfs partition was found and mounted under /data/.
    Data(MountInfo),
    /// A partition was found but has no recognized filesystem.
    Unformatted(PartInfo),
    /// No suitable block devices or partitions were found.
    NoneFound,
}

/// A block device or partition.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct PartInfo {
    /// Device/partition name (e.g. "vda1", "sda")
    pub name: String,
    /// Device path under /dev
    pub dev_path: String,
    /// Size in bytes (0 if unknown)
    pub size_bytes: u64,
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct MountInfo {
    pub part: PartInfo,
    /// Btrfs filesystem label (empty if none)
    pub label: String,
    /// Btrfs filesystem UUID
    pub fs_uuid: String,
    /// Where it was mounted
    pub mount_point: String,
}
