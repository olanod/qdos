use kameo::{
    Actor,
    actor::{ActorRef, Spawn},
    prelude::{Context, Message},
};
use rustix::{
    mount::{MountFlags, mount},
    system::reboot,
};
use std::time::Duration;
use tokio::{fs, io, time::sleep};
use tracing::{debug, error, trace};

use crate::hw::LoadModules;

mod hw;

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

pub async fn boot() {
    let kernel_ver = linux::kernel_release().await;
    let sys = System::spawn(System::new(hw::manager(kernel_ver).await));
    sys.ask(()).await.expect("boot");
}

#[derive(Actor)]
pub struct System {
    pub target: Target,
    hw: ActorRef<hw::HwManager>,
}

#[derive(Default)]
pub enum Target {
    #[default]
    Init,
    Configure,
    User,
    Halt,
}

impl Message<()> for System {
    type Reply = ();
    async fn handle(&mut self, _msg: (), _ctx: &mut Context<Self, Self::Reply>) -> Self::Reply {
        if matches!(self.target, Target::Init)
            && let Err(err) = self.boot().await
        {
            error!("Couldn't boot: {err}");
        }
        let _ = self.hw.stop_gracefully().await;
        self.hw.wait_for_shutdown().await;
        if let Err(err) = reboot(rustix::system::RebootCommand::PowerOff) {
            error!("{err}");
        }
    }
}

impl System {
    fn new(hw: ActorRef<hw::HwManager>) -> Self {
        System {
            target: Target::Init,
            hw,
        }
    }

    async fn boot(&mut self) -> io::Result<()> {
        self.target = Target::Configure;
        self.hw.wait_for_startup().await;
        // self.hw.ask(LoadModules).await.map_err(io::Error::other)?;

        sleep(Duration::from_secs(2)).await;
        self.target = Target::User;
        Ok(())
    }
}
