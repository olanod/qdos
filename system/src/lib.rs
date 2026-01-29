use kameo::{
    Actor,
    actor::Spawn,
    prelude::{Context, Message},
};
use rustix::{
    mount::{MountFlags, mount},
    system::reboot,
};
use tokio::{fs, io};
use tracing::{debug, error, info, warn};

pub async fn boot() {
    let sys = System::spawn_default();
    sys.ask(()).await.expect("boot");
}

#[derive(Actor, Default)]
pub struct System {
    pub target: Target,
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
        if let Err(err) = reboot(rustix::system::RebootCommand::PowerOff) {
            error!("{err}");
        }
    }
}

impl System {
    async fn boot(&mut self) -> io::Result<()> {
        self.target = Target::Configure;
        self.mount_essential().await?;
        self.target = Target::User;
        Ok(())
    }

    async fn mount_essential(&self) -> io::Result<()> {
        fs::create_dir("/proc").await?;
        fs::create_dir("/sys").await?;
        mount("proc", "/proc", "proc", MountFlags::empty(), c"")?;
        mount("sysfs", "/sys", "sysfs", MountFlags::empty(), c"")?;
        debug!("mounted /proc and /sys");
        Ok(())
    }
}
