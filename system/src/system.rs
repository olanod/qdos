use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish};
use qdos_system_api::{Envelope, system as sys_msg};
use tokio::io;
use tracing::info;

use crate::container::ContainerManager;
use crate::hw::Devices;
use crate::ipc::IpcBridge;
use crate::network::NetworkManager;

#[derive(Actor)]
pub struct System {
    hw: ActorRef<Devices>,
    net: ActorRef<NetworkManager>,
    containers: ActorRef<ContainerManager>,
    broker: ActorRef<Broker<Envelope>>,
    ipc: ActorRef<IpcBridge>,
}

pub enum Cmd {
    Init,
    Stop,
}

impl Message<Cmd> for System {
    type Reply = io::Result<()>;
    async fn handle(&mut self, msg: Cmd, cx: &mut Context<Self, Self::Reply>) -> Self::Reply {
        match msg {
            Cmd::Init => self.boot().await?,
            Cmd::Stop => {
                info!("System shutting down");
                let _ = self
                    .broker
                    .tell(bus_publish("system/stopping", sys_msg::Event::Stopping))
                    .await;
                let _ = self.ipc.stop_gracefully().await;
                self.ipc.wait_for_shutdown().await;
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

impl System {
    pub fn new(
        broker: ActorRef<Broker<Envelope>>,
        hw: ActorRef<Devices>,
        net: ActorRef<NetworkManager>,
        containers: ActorRef<ContainerManager>,
        ipc: ActorRef<IpcBridge>,
    ) -> Self {
        System {
            hw,
            net,
            containers,
            broker,
            ipc,
        }
    }

    async fn boot(&mut self) -> io::Result<()> {
        self.hw.wait_for_startup().await;
        self.ipc.wait_for_startup().await;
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
