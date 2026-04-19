use std::path::{Path, PathBuf};

use kameo::prelude::*;
use qdos_system_api::{Envelope, storage};

use crate::BrokerRef;
use rustix::mount::MountFlags;
use tokio::{fs, io};
use tracing::{debug, info, trace, warn};

const QDOS_LABEL: &str = "qdos";
const QDOS_MOUNT: &str = "/qdos";
const DATA_MOUNT_BASE: &str = "/data";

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

        let dev = this.dev_path();
        let probe_result = tokio::task::spawn_blocking(move || btrfs::probe(dev))
            .await
            .map_err(io::Error::other)?;
        match probe_result {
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

        let dev = dev_path.to_str().ok_or_else(|| io::Error::other("invalid device path"))?;
        let mnt = mount_point.to_str().ok_or_else(|| io::Error::other("invalid mount point"))?;
        // Try read-write first, fall back to read-only.
        if let Err(e) = btrfs::mount(dev, mnt, flags) {
            debug!("mount rw failed: {e}, trying read-only");
            btrfs::mount(dev, mnt, flags | MountFlags::RDONLY).inspect_err(|e| {
                warn!("mount {dev}: {e}");
            })?;
        }
        Ok(())
    })
    .await
    .map_err(io::Error::other)?
}
