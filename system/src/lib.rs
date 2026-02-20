use std::time::Duration;

use kameo::{
    Actor,
    actor::{ActorRef, Spawn},
    prelude::{Context, Message},
};
use kameo_actors::{DeliveryStrategy, message_bus::MessageBus};
use tokio::{io, time::sleep};

use crate::hw::HwManager;

mod hw;

pub async fn boot() -> ActorRef<System> {
    let kernel_ver = linux::kernel_release().await;
    let bus = MessageBus::spawn(MessageBus::new(DeliveryStrategy::Guaranteed));
    let hw = hw::manager(kernel_ver, bus.clone()).await;

    let sys = System::spawn(System::new(bus, hw));
    sys.tell(Cmd::Init).await.expect("boot");
    sys
}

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
    fn new(bus: ActorRef<MessageBus>, hw: ActorRef<HwManager>) -> Self {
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

mod linux {
    use tokio::{fs, sync::OnceCell};

    static RELEASE: OnceCell<String> = OnceCell::const_new();
    pub async fn kernel_release() -> &'static str {
        RELEASE
            .get_or_init(async || read_release().await.expect("release file exists"))
            .await
            .as_str()
    }

    async fn read_release() -> std::io::Result<String> {
        let release = fs::read_dir("/usr/share/kernel")
            .await?
            .next_entry()
            .await?
            .expect("dir not empty");
        fs::read_to_string(release.path().join("kernel.release"))
            .await
            .map(|s| s.trim().into())
    }
}
