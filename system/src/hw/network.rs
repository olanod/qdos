use std::path::Path;

use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish};
use qdos_system_api::{Envelope, network};
use tokio::{fs, io};
use tracing::{debug, trace, warn};

/// Manages a single network interface. Reads sysfs on startup to determine
/// interface kind and link state, then publishes events to the broker.
pub struct NetIface {
    broker: ActorRef<Broker<Envelope>>,
    name: String,
    info: Option<network::InterfaceInfo>,
}

impl NetIface {
    pub fn new(broker: ActorRef<Broker<Envelope>>, name: String) -> Self {
        NetIface {
            broker,
            name,
            info: None,
        }
    }

    async fn publish(&self, topic: &str, event: network::Event) {
        let _ = self
            .broker
            .tell(Publish {
                topic: topic.into(),
                message: Envelope::new(topic, network::Msg::Event(event)),
            })
            .await
            .inspect_err(|e| warn!("broker publish: {e}"));
    }
}

#[messages]
impl NetIface {
    #[message]
    pub fn interface_info(&self) -> Option<network::InterfaceInfo> {
        self.info.clone()
    }

    /// Called when a uevent signals a link state change.
    #[message]
    pub async fn link_changed(&mut self) {
        let sys_path = format!("/sys/class/net/{}", self.name);
        let new_state = read_operstate(&sys_path).await;
        if let Some(info) = &mut self.info {
            if info.link_state == new_state {
                return;
            }
            info.link_state = new_state;
            let snapshot = info.clone();
            let topic = match snapshot.link_state {
                network::LinkState::Up => "network/link_up",
                _ => "network/link_down",
            };
            self.publish(topic, network::Event::InterfaceUp(snapshot))
                .await;
        }
    }
}

impl Actor for NetIface {
    type Args = Self;
    type Error = io::Error;

    async fn on_start(
        mut this: Self::Args,
        _actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        let sys_path = format!("/sys/class/net/{}", this.name);
        trace!("Probing interface {}", this.name);

        let kind = read_iface_kind(&sys_path).await;
        let mac = read_sysfs_trimmed(&format!("{sys_path}/address")).await;
        let link_state = read_operstate(&sys_path).await;
        let index = read_sysfs_trimmed(&format!("{sys_path}/ifindex"))
            .await
            .parse::<u32>()
            .unwrap_or(0);
        let mtu = read_sysfs_trimmed(&format!("{sys_path}/mtu"))
            .await
            .parse::<u32>()
            .unwrap_or(1500);

        let info = network::InterfaceInfo {
            name: this.name.clone(),
            mac,
            kind,
            link_state,
            index,
            mtu,
        };

        debug!(
            "Interface {} ({:?}) link={:?} mac={}",
            info.name, info.kind, info.link_state, info.mac
        );

        this.publish("network/interface_up", network::Event::InterfaceUp(info.clone()))
            .await;
        this.info = Some(info);
        Ok(this)
    }

    async fn on_stop(
        &mut self,
        _actor_ref: WeakActorRef<Self>,
        _reason: ActorStopReason,
    ) -> Result<(), Self::Error> {
        if self.info.is_some() && self.broker.is_alive() {
            self.publish(
                "network/interface_down",
                network::Event::InterfaceDown(self.name.clone()),
            )
            .await;
        }
        Ok(())
    }
}

/// Determine interface kind from sysfs type field and device properties.
async fn read_iface_kind(sys_path: &str) -> network::InterfaceKind {
    // /sys/class/net/<name>/type gives the ARPHRD_* type
    let type_val = read_sysfs_trimmed(&format!("{sys_path}/type"))
        .await
        .parse::<u32>()
        .unwrap_or(0);

    match type_val {
        772 => return network::InterfaceKind::Loopback,
        1 => {
            // ARPHRD_ETHER — could be ethernet or wifi. Check for wireless/ subdir.
            if Path::new(&format!("{sys_path}/wireless")).exists()
                || Path::new(&format!("{sys_path}/phy80211")).exists()
            {
                return network::InterfaceKind::Wifi;
            }
            // Check device/subsystem for bluetooth
            if let Ok(subsys) =
                fs::read_link(format!("{sys_path}/device/subsystem")).await
            {
                let subsys_name = subsys
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("");
                if subsys_name == "bluetooth" {
                    return network::InterfaceKind::Bluetooth;
                }
            }
            return network::InterfaceKind::Ethernet;
        }
        _ => {}
    }

    // Check driver/uevent for lora indicators
    if let Ok(uevent) = fs::read_to_string(format!("{sys_path}/device/uevent")).await {
        if uevent.to_lowercase().contains("lora") {
            return network::InterfaceKind::Lora;
        }
    }

    network::InterfaceKind::Other(format!("type_{type_val}"))
}

/// Read the operational state of an interface.
async fn read_operstate(sys_path: &str) -> network::LinkState {
    match read_sysfs_trimmed(&format!("{sys_path}/operstate")).await.as_str() {
        "up" => network::LinkState::Up,
        "down" => network::LinkState::Down,
        "dormant" => network::LinkState::Dormant,
        _ => network::LinkState::Unknown,
    }
}

/// Read a sysfs file and trim whitespace. Returns empty string on failure.
async fn read_sysfs_trimmed(path: &str) -> String {
    fs::read_to_string(path)
        .await
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}
