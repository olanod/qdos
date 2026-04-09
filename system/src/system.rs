use std::sync::Arc;

use kameo::prelude::*;
use qdos_system_api::msg::log as log_msg;
use qdos_system_api::{Envelope, Msg as WireMsg, display, system as sys_msg};

use crate::broker::QdosBroker;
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
    broker: QdosBroker,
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
                    .publish("system/stopping", Envelope::new("system/stopping", sys_msg::Event::Stopping))
                    .await;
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
impl Message<Envelope> for System {
    type Reply = ();

    async fn handle(&mut self, envelope: Envelope, ctx: &mut Context<Self, Self::Reply>) {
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
                        .publish(
                            "log/response",
                            Envelope::new("log/response", log_msg::Msg::Response(log_msg::Response::Entries(entries))),
                        )
                        .await;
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
        broker: QdosBroker,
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
        let (tx, mut rx) = QdosBroker::channel(256);
        self.broker.subscribe_with_sender("display/*", tx.clone()).await;
        self.broker.subscribe_with_sender("system/shutdown", tx.clone()).await;
        self.broker.subscribe_with_sender("system/reboot", tx.clone()).await;
        self.broker.subscribe_with_sender("log/request", tx).await;
        let actor_ref_clone = actor_ref.clone();
        tokio::spawn(async move {
            while let Some(env) = rx.recv().await {
                let env = Arc::unwrap_or_clone(env);
                let _ = actor_ref_clone.tell(env).try_send();
            }
        });

        let _ = self
            .broker
            .publish("system/ready", Envelope::new("system/ready", sys_msg::Event::Ready))
            .await;

        // Periodic status broadcast — now safe with QdosBroker (no task
        // spawn per delivery, no Envelope clone, just Arc try_send).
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
                    .publish(
                        "system/status",
                        Envelope::new("system/status", sys_msg::Event::Status(status)),
                    )
                    .await;
            }
        });

        info!("System ready");
        Ok(())
    }
}

