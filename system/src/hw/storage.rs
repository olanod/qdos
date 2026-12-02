use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use kameo::prelude::*;
use qdos_system_api::{Envelope, storage};

use crate::BrokerRef;
use rustix::{io::Errno, mount::MountFlags};
use tokio::{fs, io};
use tracing::{debug, info, trace, warn};

/// The root filesystem's label (`ROOT_LABEL` in `qdboot/src/image/mod.rs`).
const ROOT_LABEL: &str = "qdos";
const ROOT_MOUNT: &str = "/qdos";

/// Taken by the first root filesystem to mount and kept once it has, so that a
/// disk plugged in later with the same label cannot shadow it.
static ROOT_CLAIMED: AtomicBool = AtomicBool::new(false);

/// Manages a single block device or partition: probes it for btrfs and mounts
/// it if it is the root filesystem.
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

    fn dev_path(&self) -> String {
        // name comes from uevent DEVNAME — must be a simple filename
        debug_assert!(!self.name.contains('/') && !self.name.contains(".."));
        format!("/dev/{}", self.name)
    }

    fn part_info(&self) -> storage::PartInfo {
        storage::PartInfo {
            name: self.name.clone(),
            dev_path: self.dev_path(),
            size_bytes: self.size_bytes,
        }
    }

    fn publish(&self, topic: &str, event: storage::Event) {
        let _ = self
            .broker
            .tell(qdos_broker::Publish { topic: topic.into(), message: Envelope::new(topic, event) })
            .try_send();
    }

    async fn mount_root(&mut self, fs: btrfs::Info) {
        if ROOT_CLAIMED.swap(true, Ordering::SeqCst) {
            warn!("{} also carries the root label, not mounted (uuid={})", self.name, fs.uuid);
            return;
        }
        let dev = self.dev_path();
        let mounted = tokio::task::spawn_blocking(move || {
            let flags = MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC;
            btrfs::mount(&dev, ROOT_MOUNT, flags).map(|()| true).or_else(|e| {
                warn!("Mounting {dev} read-write failed ({e}), trying read-only");
                btrfs::mount(&dev, ROOT_MOUNT, flags | MountFlags::RDONLY).map(|()| false)
            })
        });
        match mounted.await.map_err(io::Error::other) {
            Ok(Ok(writable)) => {
                let mode = if writable { "read-write" } else { "read-only" };
                info!("Mounted root {} at {ROOT_MOUNT} ({mode})", self.name);
                self.mount_point = Some(ROOT_MOUNT.into());
                let mount_info = storage::MountInfo {
                    part: self.part_info(),
                    label: fs.label,
                    fs_uuid: fs.uuid,
                    mount_point: ROOT_MOUNT.into(),
                };
                self.publish("storage/root", storage::Event::Root(mount_info));
            }
            Ok(Err(e)) | Err(e) => {
                ROOT_CLAIMED.store(false, Ordering::SeqCst);
                warn!("Failed to mount {}: {e}", self.name);
            }
        }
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
            Ok(Some(fs)) if fs.label == ROOT_LABEL => this.mount_root(fs).await,
            Ok(Some(fs)) => {
                debug!("btrfs on {} label={:?} uuid={}, not mounted", this.name, fs.label, fs.uuid)
            }
            Ok(None) => debug!("No btrfs on {}", this.name),
            Err(e) if e.raw_os_error() == Some(Errno::NOMEDIUM.raw_os_error()) => {
                debug!("No medium in {}", this.name)
            }
            Err(e) => warn!("Failed to probe {}: {e}", this.name),
        }

        Ok(this)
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
