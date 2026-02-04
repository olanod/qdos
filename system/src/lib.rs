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
use tracing::{debug, error};

use crate::hw::Enumerate;

mod hw;

pub async fn boot() {
    let sys = System::spawn(System::new(hw::manager().await));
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
            error!("boot: {}", err);
        }
        let _ = self.hw.stop_gracefully().await;
        self.hw.wait_for_shutdown().await;
        sleep(Duration::from_secs(2)).await;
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
        self.mount_essential().await?;
        self.hw.wait_for_startup().await;
        let devices = self.hw.ask(Enumerate).await.map_err(io::Error::other)?;

        debug!(
            "{:?} {:#?}",
            devices.len(),
            devices.iter().map(|d| d.path.to_str()).collect::<Vec<_>>()
        );
        debug!(
            "{:#?}",
            devices
                .iter()
                .filter_map(|d| d.modalias.as_ref().map(|m| (d.path.to_str(), m)))
                .collect::<Vec<_>>()
        );
        self.target = Target::User;
        Ok(())
    }

    async fn mount_essential(&self) -> io::Result<()> {
        fs::create_dir("/proc").await?;
        fs::create_dir("/sys").await?;
        mount("devtmpfs", "/dev", "devtmpfs", MountFlags::empty(), c"")?;
        mount("proc", "/proc", "proc", MountFlags::empty(), c"")?;
        mount("sysfs", "/sys", "sysfs", MountFlags::empty(), c"")?;
        debug!("mounted /dev /proc /sys");
        Ok(())
    }
}
