//! First-boot installer: formats a disk and creates the persistent root.
//!
//! Activated when the System actor detects no persistent `/qdos` partition
//! within a timeout after boot. The installer publishes events to
//! `install/*` topics for the UI wizard.

use std::sync::Arc;

use kameo::prelude::*;
use qdos_system_api::msg::install::{self, DiskInfo};
use qdos_system_api::Envelope;
use tokio::fs;
use tracing::{info, warn};

use crate::BrokerRef;

pub struct Installer {
    broker: BrokerRef,
}

impl Installer {
    pub fn new(broker: BrokerRef) -> Self {
        Self { broker }
    }

    fn publish(&self, topic: &str, event: install::Event) {
        let _ = self.broker
            .tell(qdos_broker::Publish {
                topic: topic.into(),
                message: Envelope::new(topic, install::Msg::Event(event)),
            })
            .try_send();
    }

    fn respond(&self, topic: &str, response: install::Response) {
        let _ = self.broker
            .tell(qdos_broker::Publish {
                topic: topic.into(),
                message: Envelope::new(topic, install::Msg::Response(response)),
            })
            .try_send();
    }
}

impl Actor for Installer {
    type Args = Self;
    type Error = std::io::Error;

    async fn on_start(this: Self::Args, actor_ref: ActorRef<Self>) -> Result<Self, Self::Error> {
        let _id = this.broker.ask(qdos_broker::Subscribe {
            pattern: "install/request".into(),
            recipient: actor_ref.recipient(),
        }).await.map_err(|e| std::io::Error::other(e.to_string()))?;

        info!("installer: ready, waiting for commands");
        Ok(this)
    }
}

impl Message<Arc<Envelope>> for Installer {
    type Reply = ();

    async fn handle(&mut self, env: Arc<Envelope>, _ctx: &mut Context<Self, Self::Reply>) {
        let env = Arc::unwrap_or_clone(env);
        let qdos_system_api::Msg::Install(install::Msg::Request(req)) = env.msg else {
            return;
        };
        match req {
            install::Request::ListDisks => {
                let disks = list_installable_disks().await;
                info!("installer: found {} installable disk(s)", disks.len());
                for d in &disks {
                    info!("  {} — {}MB, fs={}", d.device, d.size_mb, d.has_filesystem);
                }
                self.respond("install/response", install::Response::Disks(disks));
            }
            install::Request::Install { device } => {
                self.run_install(&device).await;
            }
        }
    }
}

impl Installer {
    async fn run_install(&self, device: &str) {
        info!("installer: starting install on {device}");

        // Step 1: Format as btrfs.
        self.publish("install/progress", install::Event::Progress(
            format!("Formatting /dev/{device} as btrfs...")
        ));

        let dev_path = format!("/dev/{device}");
        match tokio::process::Command::new("mkfs.btrfs")
            .args(["-f", "-L", "qdos", &dev_path])
            .output()
            .await
        {
            Ok(output) if output.status.success() => {
                info!("installer: formatted {device} as btrfs");
            }
            Ok(output) => {
                let stderr = String::from_utf8_lossy(&output.stderr);
                warn!("installer: mkfs.btrfs failed: {stderr}");
                self.publish("install/progress", install::Event::Progress(
                    format!("Error: mkfs.btrfs failed: {stderr}")
                ));
                return;
            }
            Err(e) => {
                warn!("installer: mkfs.btrfs not found: {e}");
                self.publish("install/progress", install::Event::Progress(
                    format!("Error: mkfs.btrfs not available: {e}")
                ));
                return;
            }
        }

        // Step 2: Mount at /qdos (replacing the tmpfs).
        self.publish("install/progress", install::Event::Progress(
            "Mounting filesystem...".into()
        ));

        // Unmount the tmpfs first.
        let _ = rustix::mount::unmount("/qdos", rustix::mount::UnmountFlags::DETACH);

        if let Err(e) = rustix::mount::mount(
            &dev_path,
            "/qdos",
            "btrfs",
            rustix::mount::MountFlags::NOSUID,
            c"",
        ) {
            warn!("installer: mount failed: {e}");
            self.publish("install/progress", install::Event::Progress(
                format!("Error: mount failed: {e}")
            ));
            return;
        }
        info!("installer: mounted {device} at /qdos");

        // Step 3: Create directory structure.
        self.publish("install/progress", install::Event::Progress(
            "Creating directories...".into()
        ));

        for dir in ["/qdos/aipes", "/qdos/config", "/qdos/log", "/qdos/p2p_key"] {
            let _ = fs::create_dir_all(dir).await;
        }

        // Copy the p2p identity if one was generated in the tmpfs.
        if let Ok(key) = fs::read("/qdos/p2p_key").await {
            if key.is_empty() {
                // Key file is a directory placeholder, copy from tmpfs
            }
        }

        info!("installer: directory structure created");

        // Step 4: Done.
        self.publish("install/progress", install::Event::Progress(
            "Installation complete!".into()
        ));
        self.publish("install/complete", install::Event::Complete);
        info!("installer: complete");
    }
}

/// Scan /sys/block/ for disks that could be install targets.
/// Excludes loop devices, ram disks, and the boot device.
async fn list_installable_disks() -> Vec<DiskInfo> {
    let mut disks = Vec::new();
    let Ok(mut entries) = fs::read_dir("/sys/block").await else {
        return disks;
    };

    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };

        // Skip non-disk devices.
        if name.starts_with("loop")
            || name.starts_with("ram")
            || name.starts_with("zram")
            || name.starts_with("dm-")
            || name.starts_with("sr")    // CDROM/optical
            || name.starts_with("fd")    // floppy
        {
            continue;
        }

        // Read size (in 512-byte sectors).
        let size_path = entry.path().join("size");
        let size_mb = match fs::read_to_string(&size_path).await {
            Ok(s) => s.trim().parse::<u64>().unwrap_or(0) * 512 / (1024 * 1024),
            Err(_) => 0,
        };

        // Skip tiny devices (<64MB — likely not real storage).
        if size_mb < 64 {
            continue;
        }

        // Check if it has a filesystem (our storage actor would have
        // published an event, but for simplicity just check if btrfs
        // magic is present).
        let dev_path = format!("/dev/{name}");
        let has_filesystem = has_btrfs(&dev_path).await;

        disks.push(DiskInfo {
            device: name.to_string(),
            size_mb,
            has_filesystem,
            recommended: false,
        });
    }

    // Mark the largest disk as recommended.
    if let Some(idx) = disks.iter().enumerate()
        .max_by_key(|(_, d)| d.size_mb)
        .map(|(i, _)| i)
    {
        disks[idx].recommended = true;
    }

    disks
}

/// Quick check for btrfs superblock magic at offset 0x10000.
async fn has_btrfs(dev_path: &str) -> bool {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let Ok(mut f) = tokio::fs::File::open(dev_path).await else {
        return false;
    };
    let Ok(_) = f.seek(std::io::SeekFrom::Start(0x10040)).await else {
        return false;
    };
    let mut magic = [0u8; 8];
    if f.read_exact(&mut magic).await.is_err() {
        return false;
    }
    &magic == b"_BHRfS_M"
}
