use kameo::prelude::*;
use qdos_system_api::system as sys_msg;

use crate::bus::Bus;
use std::time::Duration;
use tokio::{task::JoinHandle, time::timeout};
use tracing::{info, warn};

#[derive(Actor)]
pub struct System {
    hw: JoinHandle<()>,
    net: JoinHandle<()>,
    bus: Bus,
    ipc: JoinHandle<()>,
}

pub enum Cmd {
    Init,
    Stop,
    /// Graceful shutdown then request a reboot from the supervisor.
    Reboot,
}

/// Set by the System actor when a reboot was requested. Read by
/// `run_system` after the tokio runtime exits to pick the right
/// exit code so the supervisor reboots instead of powering off.
pub(crate) static REBOOT_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

impl Message<Cmd> for System {
    type Reply = ();
    async fn handle(&mut self, msg: Cmd, cx: &mut Context<Self, Self::Reply>) -> Self::Reply {
        match msg {
            Cmd::Init => self.boot(),
            Cmd::Reboot => {
                REBOOT_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
                // Fall through to the same shutdown sequence as Stop; the
                // supervisor will see the REBOOT_REQUESTED flag via exit(42).
                let _ = cx.actor_ref().tell(Cmd::Stop).await;
            }
            Cmd::Stop => {
                info!("System shutting down");
                self.bus.lock().forget("system/ready", "system/stopping", sys_msg::Event::Stopping);
                // The IPC task gives its clients a moment to receive `stopping`.
                if timeout(Duration::from_secs(1), &mut self.ipc).await.is_err() {
                    warn!("IPC task did not stop");
                    self.ipc.abort();
                }
                self.hw.abort();
                let _ = (&mut self.hw).await;
                // Dropping the devices closed the network task's inbox.
                if timeout(Duration::from_millis(200), &mut self.net).await.is_err() {
                    warn!("Network task did not stop");
                }
                cx.stop();
            }
        }
    }
}

impl System {
    pub fn new(bus: Bus, hw: JoinHandle<()>, net: JoinHandle<()>, ipc: JoinHandle<()>) -> Self {
        System { hw, net, bus, ipc }
    }

    fn boot(&self) {
        self.bus.lock().retain("system/ready", "system/ready", sys_msg::Event::Ready);
        info!("System ready");

        // Container builds: /qdos is already a writable bind mount or tmpfs from
        // the host.
        #[cfg(not(feature = "distro-linux"))]
        {
            use qdos_system_api::msg::storage;
            let root = storage::MountInfo {
                part: storage::PartInfo { name: "host".into(), dev_path: "/qdos".into(), size_bytes: 0 },
                label: "qdos".into(),
                fs_uuid: String::new(),
                mount_point: "/qdos".into(),
            };
            self.bus.lock().retain("storage/root", "storage/root", storage::Event::Root(root));
            info!("system: container mode, /qdos is the persistent root");
        }
    }
}

