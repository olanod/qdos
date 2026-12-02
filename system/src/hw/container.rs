use std::path::PathBuf;

use kameo::prelude::*;
use qdos_system_api::{Envelope, device, network};

use crate::{
    BrokerRef,
    network::{Iface, read_iface},
};
use tokio::{fs, io, sync::mpsc};

pub type Devices = ContainerHw;

/// Lightweight hardware layer for container deployments.
/// Scans sysfs for pre-configured network interfaces on startup.
pub struct ContainerHw {
    broker: BrokerRef,
    net: mpsc::Sender<Iface>,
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
            let info = read_iface(&name).await;
            let topic = "network/interface_up";
            let event = network::Msg::Event(network::Event::InterfaceUp(info.clone()));
            let message = Envelope::new(topic, event);
            let _ = this
                .broker
                .tell(qdos_broker::Publish {
                    topic: topic.into(),
                    message,
                })
                .try_send();
            let _ = this.net.send(Iface::Updated(info)).await;
        }
        Ok(this)
    }
}

pub async fn device_manager(broker: BrokerRef, net: mpsc::Sender<Iface>) -> ActorRef<Devices> {
    Devices::spawn(ContainerHw { broker, net })
}
