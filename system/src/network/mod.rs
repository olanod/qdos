use std::collections::{HashMap, hash_map::Entry};
use std::net::Ipv4Addr;

use qdos_system_api::network;

use crate::bus::Bus;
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
    /// It appeared.
    Added(InterfaceInfo),
    /// Its link state changed.
    Changed(InterfaceInfo),
    Removed(String),
}

/// Publishes what `inbox` reports about the interfaces, in the order reported,
/// and configures the Ethernet ones via DHCP, one configuration per interface at a
/// time. `network/connected` is retained for each one done until
/// `network/interface_down` says it is gone. Returns when `inbox` closes, dropping
/// the configurations in flight.
pub async fn run(mut inbox: mpsc::Receiver<Iface>, bus: Bus) {
    // Ethernet interfaces being configured or connected, with their configuration.
    let mut wired: HashMap<String, AbortHandle> = HashMap::new();
    let mut configs = JoinSet::new();
    loop {
        tokio::select! {
            msg = inbox.recv() => {
                let (topic, info) = match msg {
                    None => return,
                    Some(Iface::Added(info)) => ("network/interface_up", info),
                    Some(Iface::Changed(info)) if info.link_state == LinkState::Up => ("network/link_up", info),
                    Some(Iface::Changed(info)) => ("network/link_down", info),
                    Some(Iface::Removed(name)) => {
                        if let Some(config) = wired.remove(&name) {
                            config.abort();
                        }
                        let event = network::Msg::Event(network::Event::InterfaceDown(name.clone()));
                        bus.lock().forget(&format!("network/{name}"), "network/interface_down", event);
                        continue;
                    }
                };
                let event = network::Msg::Event(network::Event::InterfaceUp(info.clone()));
                bus.lock().publish(topic, event);
                if info.kind == InterfaceKind::Ethernet
                    && let Entry::Vacant(slot) = wired.entry(info.name.clone())
                {
                    slot.insert(configs.spawn(async move {
                        let result = auto_configure(&info).await;
                        (info.name, result)
                    }));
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
                        let event = network::Msg::Event(network::Event::Connected(conn));
                        bus.lock().retain(format!("network/{name}"), "network/connected", event);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn wifi(link_state: LinkState) -> InterfaceInfo {
        InterfaceInfo {
            name: "wlan0".into(),
            mac: String::new(),
            kind: InterfaceKind::Wifi,
            link_state,
            index: 3,
            mtu: 1500,
        }
    }

    /// One task publishes everything about an interface, so a quick unplug and
    /// replug cannot reach clients as "up" then "down".
    #[tokio::test]
    async fn events_keep_the_order_reported() {
        let bus = Bus::new(16);
        let mut rx = bus.subscribe();
        let (tx, inbox) = mpsc::channel(8);
        let task = tokio::spawn(run(inbox, bus));
        for report in [
            Iface::Added(wifi(LinkState::Down)),
            Iface::Changed(wifi(LinkState::Up)),
            Iface::Changed(wifi(LinkState::Dormant)),
            Iface::Removed("wlan0".into()),
            Iface::Added(wifi(LinkState::Up)),
        ] {
            tx.send(report).await.unwrap();
        }
        drop(tx);
        task.await.unwrap();
        let topics: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).map(|(_, e)| e.topic.clone()).collect();
        assert_eq!(
            topics,
            ["interface_up", "link_up", "link_down", "interface_down", "interface_up"].map(|t| format!("network/{t}")),
        );
    }
}
