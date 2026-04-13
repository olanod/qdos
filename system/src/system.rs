use std::sync::Arc;

use kameo::prelude::*;
use qdos_system_api::msg::log as log_msg;
use qdos_system_api::{Envelope, Msg as WireMsg, display, system as sys_msg};

use crate::BrokerRef;
use tokio::io;
use tracing::info;

use crate::container::ContainerManager;
use crate::hw::Devices;
use crate::ipc::IpcBridge;
use crate::network::NetworkManager;
use crate::space::SpaceRegistry;

#[derive(Actor)]
pub struct System {
    hw: ActorRef<Devices>,
    net: ActorRef<NetworkManager>,
    containers: ActorRef<ContainerManager>,
    spaces: ActorRef<SpaceRegistry>,
    broker: BrokerRef,
    ipc: ActorRef<IpcBridge>,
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
    type Reply = io::Result<()>;
    async fn handle(&mut self, msg: Cmd, cx: &mut Context<Self, Self::Reply>) -> Self::Reply {
        match msg {
            Cmd::Init => self.boot(cx.actor_ref().clone()).await?,
            Cmd::Reboot => {
                REBOOT_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
                // Fall through to the same shutdown sequence as Stop; the
                // supervisor will see the REBOOT_REQUESTED flag via exit(42).
                let _ = cx.actor_ref().tell(Cmd::Stop).await;
            }
            Cmd::Stop => {
                info!("System shutting down");
                let _ = self
                    .broker
                    .tell(qdos_broker::Publish { topic: "system/stopping".into(), message: Envelope::new("system/stopping", sys_msg::Event::Stopping) })
                    .try_send();

                let _ = self.ipc.stop_gracefully().await;
                self.ipc.wait_for_shutdown().await;
                let _ = self.spaces.stop_gracefully().await;
                self.spaces.wait_for_shutdown().await;
                // Containers after spaces: spaces release machines during their shutdown.
                let _ = self.containers.stop_gracefully().await;
                self.containers.wait_for_shutdown().await;
                let _ = self.net.stop_gracefully().await;
                self.net.wait_for_shutdown().await;
                let _ = self.hw.stop_gracefully().await;
                self.hw.wait_for_shutdown().await;
                cx.stop();
            }
        };
        Ok(())
    }
}

/// Handle display events delivered by the broker.
impl Message<Arc<Envelope>> for System {
    type Reply = ();

    async fn handle(&mut self, msg: Arc<Envelope>, ctx: &mut Context<Self, Self::Reply>) {
        let envelope = Arc::unwrap_or_clone(msg);
        match envelope.topic.as_str() {
            "system/shutdown" => {
                let _ = ctx.actor_ref().tell(Cmd::Stop).await;
                return;
            }
            "system/reboot" => {
                let _ = ctx.actor_ref().tell(Cmd::Reboot).await;
                return;
            }
            "log/request" => {
                if let WireMsg::Log(log_msg::Msg::Request(log_msg::Request::Query(filter))) =
                    &envelope.msg
                {
                    let entries = crate::logs::query(filter);
                    let _ = self
                        .broker
                        .tell(qdos_broker::Publish {
                            topic: "log/response".into(),
                            message: Envelope::new("log/response", log_msg::Msg::Response(log_msg::Response::Entries(entries))),
                        })
                        .try_send();

                }
                return;
            }
            _ => {}
        }
        let WireMsg::Display(event) = envelope.msg else {
            return;
        };
        match event {
            display::Event::Ready(_)
            | display::Event::ConnectorChanged(_)
            | display::Event::CompositorReady { .. }
            | display::Event::Modesetting { .. }
            | display::Event::Lost { .. } => {}
        }
    }
}

impl System {
    pub fn new(
        broker: BrokerRef,
        hw: ActorRef<Devices>,
        net: ActorRef<NetworkManager>,
        containers: ActorRef<ContainerManager>,
        ipc: ActorRef<IpcBridge>,
        spaces: ActorRef<SpaceRegistry>,
    ) -> Self {
        System {
            hw,
            net,
            containers,
            spaces,
            broker,
            ipc,
        }
    }

    async fn boot(&mut self, actor_ref: ActorRef<Self>) -> io::Result<()> {
        // Subscribe to display events, power control, and log queries.
        let recipient = actor_ref.clone().recipient();
        for pattern in &["display/*", "system/shutdown", "system/reboot", "log/request"] {
            let _ = self.broker.ask(qdos_broker::Subscribe {
                pattern: (*pattern).into(),
                recipient: recipient.clone(),
            }).await.map_err(|e| io::Error::other(e.to_string()))?;
        }

        let _ = self
            .broker
            .tell(qdos_broker::Publish {
                topic: "system/ready".into(),
                message: Envelope::new("system/ready", sys_msg::Event::Ready),
            })
            .try_send();

        // Periodic status broadcast.
        let broker = self.broker.clone();
        let hw = self.hw.clone();
        let start = std::time::Instant::now();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
            loop {
                interval.tick().await;
                let device_count = hw
                    .ask(crate::hw::Enumerate)
                    .await
                    .map(|v| v.len() as u64)
                    .unwrap_or(0);
                let module_count = hw
                    .ask(crate::hw::ListModules)
                    .await
                    .map(|v| v.len() as u64)
                    .unwrap_or(0);
                let status = sys_msg::Status {
                    device_count,
                    module_count,
                    uptime_secs: start.elapsed().as_secs(),
                };
                let _ = broker
                    .tell(qdos_broker::Publish {
                        topic: "system/status".into(),
                        message: Envelope::new("system/status", sys_msg::Event::Status(status)),
                    })
                    .try_send();
            }
        });

        info!("System ready");

        // Check if a persistent root partition exists. If not after 10s,
        // publish install/needed so the UI shows the installer wizard.
        let broker_check = self.broker.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            // Check if /qdos is a real filesystem (not the boot tmpfs).
            // btrfs magic = 0x9123683E, tmpfs magic = 0x01021994.
            let is_persistent = rustix::fs::statfs("/qdos")
                .map(|s| {
                    // TMPFS_MAGIC = 0x01021994. statfs f_type is a FsWord.
                    let ftype: i64 = unsafe { std::mem::transmute(s.f_type) };
                    ftype != 0x01021994
                })
                .unwrap_or(false);
            if !is_persistent {
                info!("system: no persistent root found, triggering installer");
                let _ = broker_check
                    .tell(qdos_broker::Publish {
                        topic: "install/needed".into(),
                        message: Envelope::new(
                            "install/needed",
                            qdos_system_api::msg::install::Msg::Event(
                                qdos_system_api::msg::install::Event::Needed,
                            ),
                        ),
                    })
                    .try_send();
            }
        });

        Ok(())
    }
}

