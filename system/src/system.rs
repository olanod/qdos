use glob::Pattern;
use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish, Subscribe};
use qdos_system_api::{Envelope, Msg as WireMsg, display, system as sys_msg};
use tokio::io;
use tracing::{info, warn};

use crate::aipe::AipeManager;
use crate::compositor::{Compositor, GpuReady, LaunchCompositor};
use crate::container::ContainerManager;
use crate::hw::Devices;
use crate::ipc::IpcBridge;
use crate::network::NetworkManager;
use crate::space::SpaceManager;

#[derive(Actor)]
pub struct System {
    hw: ActorRef<Devices>,
    net: ActorRef<NetworkManager>,
    containers: ActorRef<ContainerManager>,
    aipes: ActorRef<AipeManager>,
    spaces: ActorRef<SpaceManager>,
    broker: ActorRef<Broker<Envelope>>,
    ipc: ActorRef<IpcBridge>,
    compositor: ActorRef<Compositor>,
}

pub enum Cmd {
    Init,
    LaunchUi,
    Stop,
}

impl Message<Cmd> for System {
    type Reply = io::Result<()>;
    async fn handle(&mut self, msg: Cmd, cx: &mut Context<Self, Self::Reply>) -> Self::Reply {
        match msg {
            Cmd::Init => self.boot(cx.actor_ref().clone()).await?,
            Cmd::LaunchUi => {
                let _ = self.compositor.tell(LaunchCompositor).await;
            }
            Cmd::Stop => {
                info!("System shutting down");
                let _ = self
                    .broker
                    .tell(bus_publish("system/stopping", sys_msg::Event::Stopping))
                    .await;
                let _ = self.compositor.stop_gracefully().await;
                self.compositor.wait_for_shutdown().await;
                let _ = self.ipc.stop_gracefully().await;
                self.ipc.wait_for_shutdown().await;
                let _ = self.aipes.stop_gracefully().await;
                self.aipes.wait_for_shutdown().await;
                let _ = self.spaces.stop_gracefully().await;
                self.spaces.wait_for_shutdown().await;
                let _ = self.containers.stop_gracefully().await;
                self.containers.wait_for_shutdown().await;
                let _ = self.net.stop_gracefully().await;
                self.net.wait_for_shutdown().await;
                let _ = self.hw.stop_gracefully().await;
                self.hw.wait_for_shutdown().await;
                let _ = self.broker.stop_gracefully().await;
                self.broker.wait_for_shutdown().await;
                cx.stop();
            }
        };
        Ok(())
    }
}

/// Handle display events delivered by the broker.
impl Message<Envelope> for System {
    type Reply = ();

    async fn handle(&mut self, envelope: Envelope, _ctx: &mut Context<Self, Self::Reply>) {
        let WireMsg::Display(display::Msg::Event(event)) = envelope.msg else {
            return;
        };
        match event {
            display::Event::Ready(info) => {
                if info.connectors.iter().any(|c| c.connected) {
                    let _ = self
                        .compositor
                        .tell(GpuReady { card: info.card })
                        .await;
                }
            }
            display::Event::CompositorReady { socket } => {
                info!("Compositor ready, launching planet-aipe");
                match std::process::Command::new("/bin/planet-aipe")
                    .env("WAYLAND_DISPLAY", &socket)
                    .env("XDG_RUNTIME_DIR", "/run/qdos")
                    .spawn()
                {
                    Ok(child) => info!("Launched planet-aipe (pid {})", child.id()),
                    Err(e) => warn!("Failed to launch planet-aipe: {e}"),
                }
            }
            display::Event::ConnectorChanged(_)
            | display::Event::Modesetting { .. }
            | display::Event::Lost { .. } => {}
        }
    }
}

impl System {
    pub fn new(
        broker: ActorRef<Broker<Envelope>>,
        hw: ActorRef<Devices>,
        net: ActorRef<NetworkManager>,
        containers: ActorRef<ContainerManager>,
        aipes: ActorRef<AipeManager>,
        ipc: ActorRef<IpcBridge>,
        compositor: ActorRef<Compositor>,
        spaces: ActorRef<SpaceManager>,
    ) -> Self {
        System {
            hw,
            net,
            containers,
            aipes,
            spaces,
            broker,
            ipc,
            compositor,
        }
    }

    async fn boot(&mut self, actor_ref: ActorRef<Self>) -> io::Result<()> {
        self.hw.wait_for_startup().await;
        // IPC may fail (e.g. /run/qdos not yet available), don't block boot on it
        let _ = self.ipc.wait_for_startup().await;

        // Subscribe to display events so we can start the compositor when a GPU appears.
        let _ = self
            .broker
            .tell(Subscribe {
                topic: Pattern::new("display/*").expect("valid pattern"),
                recipient: actor_ref.recipient(),
            })
            .await;

        let _ = self
            .broker
            .tell(bus_publish("system/ready", sys_msg::Event::Ready))
            .await;
        info!("System ready");
        Ok(())
    }
}

fn bus_publish(topic: &str, msg: impl Into<qdos_system_api::Msg>) -> Publish<Envelope> {
    Publish {
        topic: topic.into(),
        message: Envelope::new(topic, msg),
    }
}
