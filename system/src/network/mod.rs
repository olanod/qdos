use std::collections::{HashMap, hash_map::Entry};
use std::net::Ipv4Addr;

use qdos_system_api::{Envelope, network};

use crate::BrokerRef;
use network::{InterfaceInfo, InterfaceKind, LinkState};
use tokio::{
    fs, io,
    sync::mpsc,
    task::{AbortHandle, JoinSet},
};
use tracing::{debug, info, warn};

mod dhcp;
mod link;

/// What the device side reports about a network interface.
pub enum Iface {
    /// It appeared, or its link state changed.
    Updated(InterfaceInfo),
    Removed(String),
}

/// Configures Ethernet interfaces reported by `inbox` via DHCP, one configuration
/// per interface at a time, and publishes `network/connected` for each one done.
/// Returns when `inbox` closes, dropping the configurations in flight.
pub async fn run(mut inbox: mpsc::Receiver<Iface>, broker: BrokerRef) {
    // Ethernet interfaces being configured or connected, with their configuration.
    let mut wired: HashMap<String, AbortHandle> = HashMap::new();
    let mut configs = JoinSet::new();
    loop {
        tokio::select! {
            msg = inbox.recv() => match msg {
                None => return,
                Some(Iface::Updated(info)) => {
                    if info.kind == InterfaceKind::Ethernet
                        && let Entry::Vacant(slot) = wired.entry(info.name.clone())
                    {
                        slot.insert(configs.spawn(async move {
                            let result = auto_configure(&info).await;
                            (info.name, result)
                        }));
                    }
                }
                Some(Iface::Removed(name)) => {
                    if let Some(config) = wired.remove(&name) {
                        config.abort();
                    }
                }
            },
            Some(done) = configs.join_next_with_id() => {
                // Aborted: its interface was removed.
                let Ok((id, (name, result))) = done else { continue };
                // Finished just before its interface was removed.
                if wired.get(&name).is_none_or(|config| config.id() != id) {
                    continue;
                }
                match result {
                    Ok(conn) => {
                        let topic = "network/connected";
                        let event = network::Msg::Event(network::Event::Connected(conn));
                        let message = Envelope::new(topic, event);
                        let _ = broker.tell(qdos_broker::Publish { topic: topic.into(), message }).try_send();
                    }
                    Err(e) => {
                        warn!("auto-configure {name} failed: {e}");
                        wired.remove(&name);
                    }
                }
            }
        }
    }
}

/// Reads the network interface `name` from sysfs.
pub async fn read_iface(name: &str) -> InterfaceInfo {
    let sys = format!("/sys/class/net/{name}");
    let info = InterfaceInfo {
        name: name.into(),
        mac: sysfs(&sys, "address").await,
        kind: iface_kind(&sys).await,
        link_state: match sysfs(&sys, "operstate").await.as_str() {
            "up" => LinkState::Up,
            "down" => LinkState::Down,
            "dormant" => LinkState::Dormant,
            _ => LinkState::Unknown,
        },
        index: sysfs(&sys, "ifindex").await.parse().unwrap_or(0),
        mtu: sysfs(&sys, "mtu").await.parse().unwrap_or(1500),
    };
    debug!(
        "Interface {name} ({:?}) link={:?} mac={}",
        info.kind, info.link_state, info.mac
    );
    info
}

async fn sysfs(sys: &str, attr: &str) -> String {
    fs::read_to_string(format!("{sys}/{attr}"))
        .await
        .map(|s| s.trim().to_owned())
        .unwrap_or_default()
}

async fn iface_kind(sys: &str) -> InterfaceKind {
    let exists = async |path: &str| {
        fs::try_exists(format!("{sys}/{path}"))
            .await
            .unwrap_or(false)
    };
    // ARPHRD_* type
    match sysfs(sys, "type").await.parse::<u32>().unwrap_or(0) {
        772 => InterfaceKind::Loopback,
        1 if exists("wireless").await || exists("phy80211").await => InterfaceKind::Wifi,
        1 if fs::read_link(format!("{sys}/device/subsystem"))
            .await
            .is_ok_and(|s| s.ends_with("bluetooth")) =>
        {
            InterfaceKind::Bluetooth
        }
        1 => InterfaceKind::Ethernet,
        _ if sysfs(sys, "device/uevent")
            .await
            .to_lowercase()
            .contains("lora") =>
        {
            InterfaceKind::Lora
        }
        n => InterfaceKind::Other(format!("type_{n}")),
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
        bytes[i] = u8::from_str_radix(part, 16).map_err(|_| io::Error::other("invalid MAC hex"))?;
    }
    Ok(bytes)
}

fn mask_to_prefix(mask: Ipv4Addr) -> u8 {
    u32::from(mask).leading_ones() as u8
}
