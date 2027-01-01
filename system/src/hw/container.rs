use crate::{
    app::{AboutSleep, AboutSound, AboutWifi, Essential, Writing},
    bus::Bus,
    network::{Iface, read_iface},
    system::Outcome,
};
use std::os::fd::OwnedFd;
use tokio::{
    fs, io,
    sync::{mpsc, watch},
};

/// Lightweight hardware layer for container deployments: reports the
/// pre-configured network interfaces.
pub struct Devices {
    net: mpsc::Sender<Iface>,
}

pub async fn start(
    _bus: Bus,
    net: mpsc::Sender<Iface>,
    _stop: mpsc::Sender<Outcome>,
    _writing: Writing,
) -> io::Result<(Devices, Option<companion::Companion>)> {
    Ok((Devices { net }, None))
}

/// A container has no companion MCU.
pub mod companion {
    pub enum Companion {}

    impl Companion {
        pub async fn stop(self) {
            match self {}
        }
    }
}

impl Devices {
    /// Reports the interfaces, then holds the network task's inbox open until aborted.
    /// A container has no slot to commit, so what the essential apps tell is not read. Nor has it a
    /// radio or a sound card of its own, nor sleeps: requests about them are `Refused`.
    pub async fn run(
        self,
        _essential: watch::Receiver<Essential>,
        about_wifi: mpsc::Receiver<AboutWifi>,
        about_sound: mpsc::Receiver<AboutSound>,
        about_sleep: mpsc::Receiver<AboutSleep>,
    ) -> io::Result<()> {
        drop((about_wifi, about_sound, about_sleep));
        let mut entries = fs::read_dir("/sys/class/net").await?;
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "lo" {
                continue;
            }
            let _ = self.net.send(Iface::Added(read_iface(&name).await)).await;
        }
        std::future::pending().await
    }
}

/// The host's cgroups are not the container's.
pub fn app_cgroup(_name: &str, _apps: u32) -> io::Result<Option<OwnedFd>> {
    Ok(None)
}

/// The host owns /qdos: there is nothing to unmount.
pub fn unmount_root() {}

/// `/proc/sysrq-trigger` is the host's: the container ends through `reboot(2)`.
pub fn emergency_restart() {}

/// The host keeps the container's logs.
pub fn keep_failure_log(_header: &str, _log: &[u8]) {}

/// The host's watchdog is not the container's.
pub mod watchdog {
    use std::time::Duration;

    pub enum Device {}

    pub fn open() -> Option<Device> {
        None
    }

    pub fn arm_for_restart() {}

    impl crate::system::Watchdog for Device {
        fn timeout(&self) -> Duration {
            match *self {}
        }

        fn feed(&self) {
            match *self {}
        }

        fn stop(self) {
            match self {}
        }
    }
}
