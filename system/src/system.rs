use std::time::Duration;

use kameo::prelude::*;
use kameo_actors::message_bus::MessageBus;
use tokio::{io, time::sleep};

use crate::hw::HwManager;

#[derive(Actor)]
pub struct System {
    hw: ActorRef<HwManager>,
    bus: ActorRef<MessageBus>,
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
                let _ = self.hw.stop_gracefully().await;
                self.hw.wait_for_shutdown().await;
                let _ = self.bus.stop_gracefully().await;
                self.bus.wait_for_shutdown().await;
                cx.stop();
            }
        };
        Ok(())
    }
}

impl System {
    pub fn new(bus: ActorRef<MessageBus>, hw: ActorRef<HwManager>) -> Self {
        System { hw, bus }
    }

    async fn boot(&mut self, cx: &Context<Self, io::Result<()>>) -> io::Result<()> {
        self.hw.wait_for_startup().await;
        let _ = cx.actor_ref().tell(Cmd::Ui).await;

        Ok(())
    }

    async fn run_ui(&mut self, cx: &Context<Self, io::Result<()>>) -> io::Result<()> {
        sleep(Duration::from_secs(2)).await;
        let _ = cx.actor_ref().tell(Cmd::Stop).await;
        Ok(())
    }
}
