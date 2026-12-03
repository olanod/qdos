use qdos_system_api::storage::{MountInfo, PartInfo};
use rustix::{
    io::Errno,
    mount::{MountFlags, UnmountFlags, unmount},
};
use tokio::{fs, io, task::spawn_blocking};
use tracing::{debug, info, warn};

/// The root filesystem's label (`ROOT_LABEL` in `qdboot/src/image/mod.rs`).
const ROOT_LABEL: &str = "qdos";
const ROOT_MOUNT: &str = "/qdos";

fn dev_path(name: &str) -> String {
    // name comes from uevent DEVNAME — must be a simple filename
    debug_assert!(!name.contains('/') && !name.contains(".."));
    format!("/dev/{name}")
}

/// Probes the disk or partition `name` for btrfs. Returns the filesystem if it
/// carries the root label.
pub async fn probe_root(name: &str) -> Option<btrfs::Info> {
    let dev = dev_path(name);
    let probed = spawn_blocking(move || btrfs::probe(dev)).await.map_err(io::Error::other);
    match probed.flatten() {
        Ok(Some(fs)) if fs.label == ROOT_LABEL => return Some(fs),
        Ok(Some(fs)) => debug!("btrfs on {name} label={:?} uuid={}, not mounted", fs.label, fs.uuid),
        Ok(None) => debug!("No btrfs on {name}"),
        Err(e) if e.raw_os_error() == Some(Errno::NOMEDIUM.raw_os_error()) => {
            debug!("No medium in {name}")
        }
        Err(e) => warn!("Failed to probe {name}: {e}"),
    }
    None
}

/// Mounts `fs`, found on `name`, at the root mount point: read-write if it can,
/// read-only otherwise.
pub async fn mount_root(name: &str, size_bytes: u64, fs: btrfs::Info) -> io::Result<MountInfo> {
    let dev = dev_path(name);
    let writable = spawn_blocking(move || {
        let flags = MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC;
        btrfs::mount(&dev, ROOT_MOUNT, flags).map(|()| true).or_else(|e| {
            warn!("Mounting {dev} read-write failed ({e}), trying read-only");
            btrfs::mount(&dev, ROOT_MOUNT, flags | MountFlags::RDONLY).map(|()| false)
        })
    })
    .await
    .map_err(io::Error::other)??;
    let mode = if writable { "read-write" } else { "read-only" };
    info!("Mounted root {name} at {ROOT_MOUNT} ({mode})");
    Ok(MountInfo {
        part: PartInfo { name: name.into(), dev_path: dev_path(name), size_bytes },
        label: fs.label,
        fs_uuid: fs.uuid,
        mount_point: ROOT_MOUNT.into(),
    })
}

/// Unmounts the root filesystem. One that was never mounted is no failure.
pub fn unmount_root() {
    match unmount(ROOT_MOUNT, UnmountFlags::empty()) {
        Ok(()) => info!("Unmounted {ROOT_MOUNT}"),
        Err(Errno::INVAL | Errno::NOENT) => {}
        Err(e) => warn!("Failed to unmount {ROOT_MOUNT}: {e}"),
    }
}

/// Size in bytes of the disk or partition `name`, 0 if unknown.
pub async fn read_dev_size(name: &str) -> u64 {
    fs::read_to_string(format!("/sys/class/block/{name}/size"))
        .await
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map_or(0, |sectors| sectors * 512)
}

/// Whether `name` is a whole disk with partitions.
pub async fn has_partitions(name: &str) -> bool {
    let Ok(mut entries) = fs::read_dir(format!("/sys/class/block/{name}")).await else {
        return false;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if fs::try_exists(entry.path().join("partition")).await.unwrap_or(false) {
            return true;
        }
    }
    false
}
