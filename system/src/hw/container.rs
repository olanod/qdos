use qdos_system_api::{Envelope, network};

use crate::{
    BrokerRef,
    network::{Iface, read_iface},
};
use tokio::{fs, io, sync::mpsc};

/// Lightweight hardware layer for container deployments: reports the
/// pre-configured network interfaces.
pub struct Devices {
    broker: BrokerRef,
    net: mpsc::Sender<Iface>,
}

pub async fn start(broker: BrokerRef, net: mpsc::Sender<Iface>) -> io::Result<Devices> {
    Ok(Devices { broker, net })
}

impl Devices {
    /// Reports the interfaces, then holds the network task's inbox open until aborted.
    pub async fn run(self) -> io::Result<()> {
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
            let _ = self
                .broker
                .tell(qdos_broker::Publish {
                    topic: topic.into(),
                    message,
                })
                .try_send();
            let _ = self.net.send(Iface::Updated(info)).await;
        }
        std::future::pending().await
    }
}
