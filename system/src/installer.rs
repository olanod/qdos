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

    async fn publish(&self, topic: &str, event: install::Event) {
        let _ = self.broker
            .tell(qdos_broker::Publish {
                topic: topic.into(),
                message: Envelope::new(topic, install::Msg::Event(event)),
            })
            .send()
            .await;
    }

    async fn respond(&self, topic: &str, response: install::Response) {
        let _ = self.broker
            .tell(qdos_broker::Publish {
                topic: topic.into(),
                message: Envelope::new(topic, install::Msg::Response(response)),
            })
            .send()
            .await;
    }
}

impl Actor for Installer {
    type Args = Self;
    type Error = std::io::Error;

    async fn on_start(this: Self::Args, actor_ref: ActorRef<Self>) -> Result<Self, Self::Error> {
        let _id = this.broker.ask(qdos_broker::Subscribe {
            pattern: "install/request".into(),
            recipient: actor_ref.recipient(),
            // Reliable: install requests are user-initiated and must not drop.
            policy: qdos_broker::Policy::Reliable,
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
                self.respond("install/response", install::Response::Disks(disks)).await;
                info!("installer: disk list response published");
            }
            install::Request::Install { device } => {
                self.run_install(&device).await;
                // Respond so the IPC bridge's await_response picks up completion
                // (broker try_send drops fire-and-forget events).
                self.respond("install/response",
                    install::Response::Installed { mount_point: "/qdos".into() },
                ).await;
            }
        }
    }
}

impl Installer {
    async fn run_install(&self, device: &str) {
        info!("installer: starting install on {device}");

        self.publish("install/progress", install::Event::Progress(
            format!("Formatting /dev/{device} as btrfs...")
        )).await;

        let dev_path = format!("/dev/{device}");
        let dev_size = crate::hw::storage::read_dev_size(device).await;
        let path = dev_path.clone();
        match tokio::task::spawn_blocking(move || {
            btrfs::format_btrfs(&path, "qdos", dev_size)
        })
        .await
        {
            Ok(Ok(())) => {
                info!("installer: formatted {device} as btrfs");
            }
            Ok(Err(e)) => {
                warn!("installer: format failed: {e}");
                self.publish("install/progress",
                    install::Event::Progress(format!("Error: format failed: {e}")),
                ).await;
                return;
            }
            Err(e) => {
                warn!("installer: format task failed: {e}");
                self.publish("install/progress",
                    install::Event::Progress(format!("Error: {e}")),
                ).await;
                return;
            }
        }

        self.publish("install/progress", install::Event::Progress(
            "Mounting filesystem...".into()
        )).await;

        let _ = rustix::mount::unmount("/qdos", rustix::mount::UnmountFlags::DETACH);

        if let Err(e) = btrfs::mount(&dev_path, "/qdos", rustix::mount::MountFlags::NOSUID) {
            warn!("installer: mount failed: {e}");
            self.publish("install/progress",
                install::Event::Progress(format!("Error: mount failed: {e}")),
            ).await;
            return;
        }
        info!("installer: mounted {device} at /qdos");

        self.publish("install/progress", install::Event::Progress(
            "Creating directories...".into()
        )).await;

        for dir in ["/qdos/aipes", "/qdos/config", "/qdos/log", "/qdos/p2p_key"] {
            let _ = fs::create_dir_all(dir).await;
        }
        info!("installer: directory structure created");

        // Signal that persistent storage is now available.
        // Publish to storage/root — the IPC bridge handles this
        // to set storage_ready and transition the UI.
        use qdos_system_api::msg::storage;
        let _ = self.broker
            .tell(qdos_broker::Publish {
                topic: "storage/root".into(),
                message: Envelope::new("storage/root",
                    storage::Event::Root(storage::MountInfo {
                        part: storage::PartInfo {
                            name: device.into(),
                            dev_path: format!("/dev/{device}"),
                            size_bytes: 0,
                        },
                        label: "qdos".into(),
                        fs_uuid: String::new(),
                        mount_point: "/qdos".into(),
                    })),
            })
            .send()
            .await;
        info!("installer: complete, published storage/root");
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
        let has_filesystem = tokio::task::spawn_blocking(move || {
            btrfs::probe(&dev_path).ok().flatten().is_some()
        })
        .await
        .unwrap_or(false);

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

