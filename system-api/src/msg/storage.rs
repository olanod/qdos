use rkyv::Archive;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Archive, rkyv::Serialize, rkyv::Deserialize, Serialize, Deserialize)]
pub enum Event {
    /// The root filesystem, on the partition `qd.root` names, was mounted at /qdos.
    Root(MountInfo),
}

/// A block device or partition.
#[derive(Clone, Debug, Archive, rkyv::Serialize, rkyv::Deserialize, Serialize, Deserialize)]
pub struct PartInfo {
    /// Device/partition name (e.g. "vda1", "sda")
    pub name: String,
    /// Device path under /dev
    pub dev_path: String,
    /// Size in bytes (0 if unknown)
    pub size_bytes: u64,
}

#[derive(Clone, Debug, Archive, rkyv::Serialize, rkyv::Deserialize, Serialize, Deserialize)]
pub struct MountInfo {
    pub part: PartInfo,
    /// Btrfs filesystem label (empty if none)
    pub label: String,
    /// Btrfs filesystem UUID
    pub fs_uuid: String,
    /// Where it was mounted
    pub mount_point: String,
}
