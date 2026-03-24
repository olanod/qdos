use std::path::{Path, PathBuf};

use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish};
use qdos_system_api::{Envelope, device, network};
use tokio::{fs, io};
use tracing::{debug, warn};

pub type Devices = ContainerHw;

/// Lightweight hardware layer for container deployments.
/// Scans sysfs for pre-configured network interfaces on startup.
pub struct ContainerHw {
    broker: ActorRef<Broker<Envelope>>,
}

#[messages]
impl ContainerHw {
    #[message]
    pub fn enumerate(&self) -> Vec<device::Info> {
        Vec::new()
    }

    #[message]
    pub fn list_modules(&self) -> Vec<PathBuf> {
        Vec::new()
    }
}

impl Actor for ContainerHw {
    type Args = Self;
    type Error = io::Error;

    async fn on_start(this: Self::Args, _actor_ref: ActorRef<Self>) -> Result<Self, Self::Error> {
        let mut entries = fs::read_dir("/sys/class/net").await?;
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "lo" {
                continue;
            }
            let sys = format!("/sys/class/net/{name}");
            let info = network::InterfaceInfo {
                name,
                mac: sysfs(&sys, "address").await,
                kind: iface_kind(&sys).await,
                link_state: operstate(&sys).await,
                index: sysfs(&sys, "ifindex").await.parse().unwrap_or(0),
                mtu: sysfs(&sys, "mtu").await.parse().unwrap_or(1500),
            };
            debug!(
                "{} ({:?}) link={:?} mac={}",
                info.name, info.kind, info.link_state, info.mac
            );
            let topic = "network/interface_up";
            let _ = this
                .broker
                .tell(Publish {
                    topic: topic.into(),
                    message: Envelope::new(
                        topic,
                        network::Msg::Event(network::Event::InterfaceUp(info)),
                    ),
                })
                .await
                .inspect_err(|e| warn!("broker publish: {e}"));
        }
        Ok(this)
    }
}

pub async fn device_manager(broker: ActorRef<Broker<Envelope>>) -> ActorRef<Devices> {
    Devices::spawn(ContainerHw { broker })
}

async fn sysfs(sys_path: &str, attr: &str) -> String {
    fs::read_to_string(format!("{sys_path}/{attr}"))
        .await
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

async fn iface_kind(sys: &str) -> network::InterfaceKind {
    match sysfs(sys, "type").await.parse::<u32>().unwrap_or(0) {
        772 => network::InterfaceKind::Loopback,
        1 if Path::new(&format!("{sys}/wireless")).exists() => network::InterfaceKind::Wifi,
        1 => network::InterfaceKind::Ethernet,
        n => network::InterfaceKind::Other(format!("type_{n}")),
    }
}

async fn operstate(sys: &str) -> network::LinkState {
    match sysfs(sys, "operstate").await.as_str() {
        "up" => network::LinkState::Up,
        "down" => network::LinkState::Down,
        "dormant" => network::LinkState::Dormant,
        _ => network::LinkState::Unknown,
    }
}
