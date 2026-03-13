use std::collections::HashMap;

use glob::Pattern;
use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish, Subscribe};
use qdos_system_api::{Envelope, Msg, network};
use tokio::io;
use tracing::{debug, info, trace, warn};

/// System-level network manager. Coordinates higher-level networking concerns
/// across all interface types: wired, wifi, bluetooth, lora.
///
/// Subscribes to `network/*` broker events from `hw::NetIface` actors to
/// track known interfaces. Handles connection-level logic:
/// - DHCP / static IP assignment
/// - Wifi scanning and association
/// - Bluetooth pairing
/// - LoRa channel configuration
/// - DNS and routing
pub struct NetworkManager {
    broker: ActorRef<Broker<Envelope>>,
    interfaces: HashMap<String, network::InterfaceInfo>,
    connections: HashMap<String, network::ConnectionInfo>,
}

pub fn network_manager(broker: ActorRef<Broker<Envelope>>) -> ActorRef<NetworkManager> {
    NetworkManager::spawn(NetworkManager {
        broker,
        interfaces: HashMap::new(),
        connections: HashMap::new(),
    })
}

#[messages]
impl NetworkManager {
    /// List all known network interfaces.
    #[message]
    pub fn list_interfaces(&self) -> Vec<network::InterfaceInfo> {
        self.interfaces.values().cloned().collect()
    }

    /// Get info for a specific interface.
    #[message]
    pub fn interface(&self, name: String) -> Option<network::InterfaceInfo> {
        self.interfaces.get(&name).cloned()
    }

    /// List all active connections.
    #[message]
    pub fn list_connections(&self) -> Vec<network::ConnectionInfo> {
        self.connections.values().cloned().collect()
    }

    /// Get connection info for a specific interface.
    #[message]
    pub fn connection(&self, interface: String) -> Option<network::ConnectionInfo> {
        self.connections.get(&interface).cloned()
    }

    /// Request a wired connection (DHCP) on the given interface.
    #[message]
    pub async fn connect_wired(&mut self, interface: String) -> io::Result<()> {
        info!("Connecting wired on {interface}");
        // TODO: run DHCP client, configure IP, routes, DNS
        let conn = network::ConnectionInfo {
            interface: interface.clone(),
            details: network::ConnectionDetails::Wired,
        };
        self.connections.insert(interface.clone(), conn.clone());
        self.publish("network/connected", network::Event::Connected(conn))
            .await;
        Ok(())
    }

    /// Request a wifi connection.
    #[message]
    pub async fn connect_wifi(
        &mut self,
        interface: String,
        ssid: String,
        _passphrase: String,
    ) -> io::Result<()> {
        info!("Connecting wifi on {interface} to {ssid}");
        // TODO: wpa_supplicant or iwd integration, then DHCP
        let conn = network::ConnectionInfo {
            interface: interface.clone(),
            details: network::ConnectionDetails::Wifi {
                ssid,
                signal_dbm: 0,
            },
        };
        self.connections.insert(interface.clone(), conn.clone());
        self.publish("network/connected", network::Event::Connected(conn))
            .await;
        Ok(())
    }

    /// Request a bluetooth network connection.
    #[message]
    pub async fn connect_bluetooth(
        &mut self,
        interface: String,
        peer_mac: String,
    ) -> io::Result<()> {
        info!("Connecting bluetooth on {interface} to {peer_mac}");
        // TODO: bluetoothctl / BlueZ integration
        let conn = network::ConnectionInfo {
            interface: interface.clone(),
            details: network::ConnectionDetails::Bluetooth {
                peer_name: String::new(),
                peer_mac,
            },
        };
        self.connections.insert(interface.clone(), conn.clone());
        self.publish("network/connected", network::Event::Connected(conn))
            .await;
        Ok(())
    }

    /// Request a LoRa connection.
    #[message]
    pub async fn connect_lora(
        &mut self,
        interface: String,
        frequency_hz: u32,
        spreading_factor: u8,
    ) -> io::Result<()> {
        info!("Connecting LoRa on {interface} freq={frequency_hz}Hz sf={spreading_factor}");
        // TODO: LoRa radio configuration
        let conn = network::ConnectionInfo {
            interface: interface.clone(),
            details: network::ConnectionDetails::Lora {
                frequency_hz,
                spreading_factor,
            },
        };
        self.connections.insert(interface.clone(), conn.clone());
        self.publish("network/connected", network::Event::Connected(conn))
            .await;
        Ok(())
    }

    /// Disconnect an interface.
    #[message]
    pub async fn disconnect(&mut self, interface: String) -> io::Result<()> {
        if self.connections.remove(&interface).is_some() {
            debug!("Disconnecting {interface}");
            self.publish(
                "network/disconnected",
                network::Event::Disconnected {
                    interface,
                    reason: "requested".into(),
                },
            )
            .await;
        }
        Ok(())
    }
}

/// Receive network events delivered by the broker.
impl Message<Envelope> for NetworkManager {
    type Reply = ();

    async fn handle(&mut self, envelope: Envelope, _ctx: &mut Context<Self, Self::Reply>) {
        let Msg::Network(network::Msg::Event(event)) = envelope.msg else {
            return;
        };
        trace!("network event: {event:?}");
        match event {
            network::Event::InterfaceUp(info) => {
                self.interfaces.insert(info.name.clone(), info);
            }
            network::Event::InterfaceDown(name) => {
                self.interfaces.remove(&name);
                self.connections.remove(&name);
            }
            _ => {}
        }
    }
}

impl Actor for NetworkManager {
    type Args = Self;
    type Error = io::Error;

    async fn on_start(
        this: Self::Args,
        actor_ref: ActorRef<Self>,
    ) -> Result<Self, Self::Error> {
        let _ = this
            .broker
            .tell(Subscribe {
                topic: Pattern::new("network/*").expect("valid pattern"),
                recipient: actor_ref.recipient(),
            })
            .await;
        debug!("Network manager started");
        Ok(this)
    }

    async fn on_stop(
        &mut self,
        _actor_ref: WeakActorRef<Self>,
        _reason: ActorStopReason,
    ) -> Result<(), Self::Error> {
        debug!(
            "Network manager stopping, {} active connections",
            self.connections.len()
        );
        self.connections.clear();
        Ok(())
    }
}

impl NetworkManager {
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
