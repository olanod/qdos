use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish};
use qdos_system_api::{Envelope, system as sys_msg};
use std::time::Duration;
use tokio::{io, time::sleep};

use crate::hw::Devices;
use crate::ipc::IpcBridge;
use crate::network::NetworkManager;

#[derive(Actor)]
pub struct System {
    hw: ActorRef<Devices>,
    net: ActorRef<NetworkManager>,
    broker: ActorRef<Broker<Envelope>>,
    ipc: ActorRef<IpcBridge>,
}

pub enum Cmd {
    Init,
    Ui,
    Stop,
}

impl Message<Cmd> for System {
    type Reply = io::Result<()>;
    async fn handle(&mut self, msg: Cmd, cx: &mut Context<Self, Self::Reply>) -> Self::Reply {
        match msg {
            Cmd::Init => self.boot(cx).await?,
            Cmd::Ui => self.run_ui(cx).await?,
            Cmd::Stop => {
                let _ = self
                    .broker
                    .tell(bus_publish("system/stopping", sys_msg::Event::Stopping))
                    .await;
                let _ = self.ipc.stop_gracefully().await;
                self.ipc.wait_for_shutdown().await;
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
        ipc: ActorRef<IpcBridge>,
    ) -> Self {
        System { hw, net, broker, ipc }
    }

    async fn boot(&mut self, cx: &Context<Self, io::Result<()>>) -> io::Result<()> {
        self.hw.wait_for_startup().await;
        self.ipc.wait_for_startup().await;
        let _ = self
            .broker
            .tell(bus_publish("system/ready", sys_msg::Event::Ready))
            .await;
        let _ = cx.actor_ref().tell(Cmd::Ui).await;
        Ok(())
    }

    async fn run_ui(&mut self, cx: &Context<Self, io::Result<()>>) -> io::Result<()> {
        sleep(Duration::from_secs(3)).await;
        let _ = cx.actor_ref().tell(Cmd::Stop).await;
        Ok(())
    }
}

fn bus_publish(topic: &str, msg: impl Into<qdos_system_api::Msg>) -> Publish<Envelope> {
    Publish {
        topic: topic.into(),
        message: Envelope::new(topic, msg),
    }
}
