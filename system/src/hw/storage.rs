use std::path::{Path, PathBuf};

use kameo::prelude::*;
use qdos_system_api::{Envelope, storage};

use crate::BrokerRef;
use rustix::mount::{MountFlags, mount};
use tokio::{
    fs,
    io::{self, AsyncReadExt, AsyncSeekExt},
};
use tracing::{debug, info, trace, warn};

// Btrfs superblock layout (superblock at disk offset 0x10000)
const BTRFS_SUPER_OFFSET: u64 = 0x10000;
const BTRFS_MAGIC_OFFSET: u64 = 0x40;
const BTRFS_MAGIC: &[u8; 8] = b"_BHRfS_M";
const BTRFS_FSID_OFFSET: u64 = 0x20;
const BTRFS_LABEL_OFFSET: u64 = 0x12B;
const BTRFS_LABEL_SIZE: usize = 256;

const QDOS_LABEL: &str = "qdos";
const QDOS_MOUNT: &str = "/qdos";
const DATA_MOUNT_BASE: &str = "/data";

struct BtrfsInfo {
    uuid: String,
    label: String,
}

/// Manages a single block device or partition. Probes for btrfs on startup
/// and mounts it based on its label.
pub struct Storage {
    broker: BrokerRef,
    name: String,
    size_bytes: u64,
    mount_point: Option<PathBuf>,
}

impl Storage {
    pub fn new(broker: BrokerRef, name: String, size_bytes: u64) -> Self {
        Storage {
            broker,
            name,
            size_bytes,
            mount_point: None,
        }
    }

    fn dev_path(&self) -> PathBuf {
        // name comes from uevent DEVNAME — must be a simple filename
        debug_assert!(!self.name.contains('/') && !self.name.contains(".."));
        Path::new("/dev").join(&self.name)
    }

    fn part_info(&self) -> storage::PartInfo {
        storage::PartInfo {
            name: self.name.clone(),
            dev_path: self.dev_path().to_string_lossy().into(),
            size_bytes: self.size_bytes,
        }
    }

    fn publish(&self, topic: &str, event: storage::Event) {
        let _ = self
            .broker
            .tell(qdos_broker::Publish { topic: topic.into(), message: Envelope::new(topic, event) })
            .try_send();
    }
}

#[messages]
impl Storage {
    #[message]
    pub fn mount_point(&self) -> Option<PathBuf> {
        self.mount_point.clone()
    }
}

impl Actor for Storage {
    type Args = Self;
    type Error = io::Error;

    async fn on_start(
        mut this: Self::Args,
        _actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        debug!("Storage actor started for {}", this.name);
        let mb = this.size_bytes / (1024 * 1024);
        trace!("Probing {} ({}MB)", this.name, mb);

        match probe_btrfs(&this.dev_path()).await {
            Ok(Some(btrfs)) => {
                let is_root = btrfs.label == QDOS_LABEL;
                let mount_point = if is_root {
                    Path::new(QDOS_MOUNT).into()
                } else if btrfs.label.is_empty() {
                    Path::new(DATA_MOUNT_BASE).join(&this.name)
                } else if is_safe_label(&btrfs.label) {
                    Path::new(DATA_MOUNT_BASE).join(&btrfs.label)
                } else {
                    warn!("Unsafe btrfs label {:?} on {}, using device name", btrfs.label, this.name);
                    Path::new(DATA_MOUNT_BASE).join(&this.name)
                };

                debug!(
                    "btrfs on {} label={:?} uuid={}",
                    &this.name, &btrfs.label, &btrfs.uuid
                );
                match do_mount(&this.dev_path(), &mount_point, is_root).await {
                    Ok(()) => {
                        let mount = mount_point.to_string_lossy().into_owned();
                        if is_root {
                            info!("Mounted root {} at {}", this.name, mount);
                        } else {
                            debug!("Mounted {} at {}", this.name, mount);
                        }
                        this.mount_point = Some(mount_point);
                        let mount_info = storage::MountInfo {
                            part: this.part_info(),
                            label: btrfs.label,
                            fs_uuid: btrfs.uuid,
                            mount_point: mount,
                        };
                        let (topic, event) = if is_root {
                            ("storage/root", storage::Event::Root(mount_info))
                        } else {
                            ("storage/data", storage::Event::Data(mount_info))
                        };
                        this.publish(topic, event);
                    }
                    Err(e) => warn!("Failed to mount {}: {e}", this.name),
                }
            }
            Ok(None) => {
                info!("No filesystem on {}", this.name);
                let event = storage::Event::Unformatted(this.part_info());
                this.publish("storage/unformatted", event);
            }
            Err(e) => warn!("Failed to probe {}: {e}", this.name),
        }

        Ok(this)
    }
}

/// Read the size of a block device from sysfs.
/// `devname` is the kernel name like "vda", "vda1", "sda2".
pub async fn read_dev_size(devname: &str) -> u64 {
    // For whole disks: /sys/block/vda/size
    // For partitions: /sys/block/vda/vda1/size
    // Try partition path first (parent disk is the prefix without trailing digits)
    let disk = devname.trim_end_matches(|c: char| c.is_ascii_digit());
    let path = if disk != devname {
        format!("/sys/block/{disk}/{devname}/size")
    } else {
        format!("/sys/block/{devname}/size")
    };

    fs::read_to_string(&path)
        .await
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(|sectors| sectors * 512)
        .unwrap_or(0)
}

/// Read btrfs superblock: magic, UUID, and label.
async fn probe_btrfs(dev_path: &Path) -> io::Result<Option<BtrfsInfo>> {
    let mut file = fs::File::open(dev_path).await?;

    // Check magic
    file.seek(io::SeekFrom::Start(BTRFS_SUPER_OFFSET + BTRFS_MAGIC_OFFSET))
        .await?;
    let mut magic = [0u8; 8];
    file.read_exact(&mut magic).await?;
    if &magic != BTRFS_MAGIC {
        return Ok(None);
    }

    // Read fsid (UUID)
    file.seek(io::SeekFrom::Start(BTRFS_SUPER_OFFSET + BTRFS_FSID_OFFSET))
        .await?;
    let mut u = [0u8; 16];
    file.read_exact(&mut u).await?;
    #[rustfmt::skip]
    let uuid = format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        u[0], u[1], u[2], u[3], u[4], u[5], u[6], u[7], u[8], u[9], u[10], u[11], u[12], u[13], u[14], u[15],
    );

    // Read label
    file.seek(io::SeekFrom::Start(BTRFS_SUPER_OFFSET + BTRFS_LABEL_OFFSET))
        .await?;
    let mut label_buf = [0u8; BTRFS_LABEL_SIZE];
    file.read_exact(&mut label_buf).await?;
    let label = std::str::from_utf8(&label_buf)
        .unwrap_or("")
        .trim_end_matches('\0')
        .to_owned();

    Ok(Some(BtrfsInfo { uuid, label }))
}

/// Reject labels that could cause path traversal or mount confusion.
fn is_safe_label(label: &str) -> bool {
    !label.contains('/')
        && !label.contains('\\')
        && !label.contains('\0')
        && label != "."
        && label != ".."
        && !label.starts_with('.')
}

async fn do_mount(dev_path: &Path, mount_point: &Path, is_root: bool) -> io::Result<()> {
    fs::create_dir_all(mount_point).await?;
    // Debug: check /proc/filesystems from async context (before spawn_blocking).
    if let Ok(fs_list) = tokio::fs::read_to_string("/proc/filesystems").await {
        let has_btrfs = fs_list.lines().any(|l| l.contains("btrfs"));
        let count = fs_list.lines().count();
        let names: Vec<&str> = fs_list.lines()
            .filter_map(|l| l.split_whitespace().last())
            .collect();
        info!("mount check: /proc/filesystems ({count}): {names:?}, btrfs={has_btrfs}");
    } else {
        warn!("mount check: can't read /proc/filesystems");
    }

    let dev_path = dev_path.to_owned();
    let mount_point = mount_point.to_owned();
    tokio::task::spawn_blocking(move || {
        // Data volumes get nosuid+nodev to prevent privilege escalation
        // via setuid binaries or device nodes on untrusted media.
        // The root volume needs device nodes for /dev bind-mounts.
        let flags = if is_root {
            MountFlags::NOSUID
        } else {
            MountFlags::NOSUID | MountFlags::NODEV
        };
        // Unmount any existing tmpfs at the mount point first.
        let _ = rustix::mount::unmount(&mount_point, rustix::mount::UnmountFlags::DETACH);

        // Use &str like mount_essential does (PathBuf caused ENODEV).
        let dev = dev_path.to_str().ok_or_else(|| io::Error::other("invalid device path"))?;
        let mnt = mount_point.to_str().ok_or_else(|| io::Error::other("invalid mount point"))?;
        // Debug: check if btrfs is registered in the kernel.
        // Read OUTSIDE spawn_blocking to ensure we see the real /proc.
        let fs_list_result = std::fs::read_to_string("/proc/filesystems");
        if let Ok(fs_list) = fs_list_result {
            let has_btrfs = fs_list.lines().any(|l| l.contains("btrfs"));
            info!("mount: /proc/filesystems has btrfs: {has_btrfs}");
            if !has_btrfs {
                warn!("mount: btrfs not in /proc/filesystems! Available: {fs_list}");
            }
        }
        // Debug: check if device exists
        info!("mount: /dev/vda exists: {}", std::path::Path::new("/dev/vda").exists());
        info!("mount: {dev} → {mnt} (btrfs, flags={:?})", flags);
        // Try read-write first, fall back to read-only if ENODEV.
        match mount(dev, mnt, "btrfs", flags, c"") {
            Ok(()) => return Ok(()),
            Err(e) => {
                warn!("mount rw failed: {e}, trying read-only");
            }
        }
        mount(dev, mnt, "btrfs", flags | MountFlags::RDONLY, c"").map_err(|e| {
            warn!("mount: {e}");
            io::Error::from(e)
        })
    })
    .await
    .map_err(io::Error::other)?
}
