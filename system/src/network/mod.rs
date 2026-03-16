use std::collections::HashMap;
use std::net::Ipv4Addr;

use glob::Pattern;
use kameo::prelude::*;
use kameo_actors::broker::{Broker, Publish, Subscribe};
use qdos_system_api::{Envelope, Msg, network};
use tokio::io;
use tracing::{debug, info, trace, warn};

mod dhcp;
mod link;

/// System-level network manager. Coordinates higher-level networking concerns
/// across all interface types: wired, wifi, bluetooth, lora.
///
/// Subscribes to `network/*` broker events from `hw::NetIface` actors to
/// track known interfaces. Auto-configures Ethernet interfaces via DHCP.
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

    /// Called when auto-configure completes for an interface.
    #[message]
    async fn configured(&mut self, interface: String, conn: network::ConnectionInfo) {
        self.connections.insert(interface, conn.clone());
        self.publish("network/connected", network::Event::Connected(conn))
            .await;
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

    async fn handle(&mut self, envelope: Envelope, ctx: &mut Context<Self, Self::Reply>) {
        let Msg::Network(network::Msg::Event(event)) = envelope.msg else {
            return;
        };
        trace!("network event: {event:?}");
        match event {
            network::Event::InterfaceUp(info) => {
                let should_configure = matches!(info.kind, network::InterfaceKind::Ethernet)
                    && !self.connections.contains_key(&info.name);
                self.interfaces.insert(info.name.clone(), info.clone());
                if should_configure {
                    let actor_ref = ctx.actor_ref().clone();
                    tokio::spawn(async move {
                        match auto_configure(&info).await {
                            Ok(conn) => {
                                let _ = actor_ref
                                    .tell(Configured {
                                        interface: info.name,
                                        conn,
                                    })
                                    .await;
                            }
                            Err(e) => warn!("auto-configure {} failed: {e}", info.name),
                        }
                    });
                }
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

/// Bring up an Ethernet interface and configure it via DHCP.
/// If the interface already has an IPv4 address (e.g. container runtime), skip DHCP.
async fn auto_configure(info: &network::InterfaceInfo) -> io::Result<network::ConnectionInfo> {
    // Already configured (e.g. by a container runtime)? Skip link-up and DHCP.
    if let Some((ip, prefix)) = link::get_addr(info.index).await? {
        info!("Interface {} already configured: {ip}/{prefix}", info.name);
        return Ok(network::ConnectionInfo {
            interface: info.name.clone(),
            details: network::ConnectionDetails::Wired,
        });
    }

    link::set_link_up(info.index).await?;
    let mac = parse_mac(&info.mac)?;
    let lease = dhcp::request_lease(&info.name, &mac, info.index).await?;

    let prefix = mask_to_prefix(lease.subnet_mask);
    link::add_addr(info.index, lease.client_ip, prefix).await?;

    if let Some(gw) = lease.gateway {
        link::add_default_route(gw, info.index).await?;
    }
    info!(
        "Configured {} via DHCP: {}/{} gw={:?}",
        info.name, lease.client_ip, prefix, lease.gateway
    );

    Ok(network::ConnectionInfo {
        interface: info.name.clone(),
        details: network::ConnectionDetails::Wired,
    })
}

fn parse_mac(mac: &str) -> io::Result<[u8; 6]> {
    let parts: Vec<&str> = mac.split(':').collect();
    if parts.len() != 6 {
        return Err(io::Error::other("invalid MAC address"));
    }
    let mut bytes = [0u8; 6];
    for (i, part) in parts.iter().enumerate() {
        bytes[i] =
            u8::from_str_radix(part, 16).map_err(|_| io::Error::other("invalid MAC hex"))?;
    }
    Ok(bytes)
}

fn mask_to_prefix(mask: Ipv4Addr) -> u8 {
    u32::from(mask).leading_ones() as u8
}
