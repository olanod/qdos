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
        // display/* is high-frequency (hotplug events) and safe to drop under load.
        // Power/log are user-initiated requests — must not drop.
        let recipient = actor_ref.clone().recipient();
        let subs: &[(&str, qdos_broker::Policy)] = &[
            ("display/*", qdos_broker::Policy::BestEffort),
            ("system/shutdown", qdos_broker::Policy::Reliable),
            ("system/reboot", qdos_broker::Policy::Reliable),
            ("log/request", qdos_broker::Policy::Reliable),
        ];
        for &(pattern, policy) in subs {
            let _ = self.broker.ask(qdos_broker::Subscribe {
                pattern: pattern.into(),
                recipient: recipient.clone(),
                policy,
            }).await.map_err(|e| io::Error::other(e.to_string()))?;
        }

        let _ = self
            .broker
            .tell(qdos_broker::Publish {
                topic: "system/ready".into(),
                message: Envelope::new("system/ready", sys_msg::Event::Ready),
            })
            .try_send();

        info!("System ready");

        // Container / non-distro builds: /qdos is already a writable
        // bind-mount or tmpfs from the host; there's no disk to format.
        // Publish storage/root after a short delay so any IPC client
        // (ui-system) that connects on startup has time to subscribe to
        // storage/* before the event is broadcast — broker subscriptions
        // only receive future events, not retained state.
        #[cfg(not(feature = "distro-linux"))]
        {
            let broker_storage = self.broker.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                use qdos_system_api::msg::storage;
                let _ = broker_storage
                    .tell(qdos_broker::Publish {
                        topic: "storage/root".into(),
                        message: Envelope::new("storage/root",
                            storage::Event::Root(storage::MountInfo {
                                part: storage::PartInfo {
                                    name: "host".into(),
                                    dev_path: "/qdos".into(),
                                    size_bytes: 0,
                                },
                                label: "qdos".into(),
                                fs_uuid: String::new(),
                                mount_point: "/qdos".into(),
                            })),
                    })
                    .try_send();
                info!("system: container mode, /qdos is the persistent root");
            });
        }

        // Wait for storage/root (persistent partition found) or timeout.
        // Subscribe to storage/* to detect when the root partition mounts.
        let (root_tx, mut root_rx) = tokio::sync::oneshot::channel::<()>();
        let root_tx = std::sync::Arc::new(std::sync::Mutex::new(Some(root_tx)));
        let broker_sub = self.broker.clone();
        let root_tx_clone = root_tx.clone();
        // Subscribe to storage events via a small drain task.
        let mut storage_sub = broker_sub.ask(qdos_broker::Subscribe {
            pattern: "storage/*".into(),
            policy: qdos_broker::Policy::BestEffort,
            recipient: {
                // Inline actor that watches for Root event.
                #[derive(kameo::Actor)]
                struct RootWatcher(std::sync::Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>>);
                impl kameo::message::Message<std::sync::Arc<Envelope>> for RootWatcher {
                    type Reply = ();
                    async fn handle(&mut self, env: std::sync::Arc<Envelope>, _ctx: &mut kameo::message::Context<Self, Self::Reply>) {
                        if env.topic == "storage/root" {
                            if let Some(tx) = self.0.lock().unwrap().take() {
                                let _ = tx.send(());
                            }
                        }
                    }
                }
                let watcher = RootWatcher::spawn(RootWatcher(root_tx_clone));
                watcher.recipient()
            },
        }).await.map_err(|e| io::Error::other(e.to_string()))?;

        let broker_install = self.broker.clone();
        tokio::spawn(async move {
            // Wait up to 15s for the root partition or timeout. On
            // distro-linux builds, the timeout triggers the installer;
            // on container builds we already published storage/root above
            // so this resolves immediately and the installer path is
            // never reached.
            let found = tokio::time::timeout(
                std::time::Duration::from_secs(15),
                root_rx,
            ).await;
            #[cfg(feature = "distro-linux")]
            if found.is_err() || found.unwrap().is_err() {
                info!("system: no persistent root found, triggering installer");
                let _ = broker_install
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
            #[cfg(not(feature = "distro-linux"))]
            let _ = (found, broker_install);
        });

        Ok(())
    }
}

