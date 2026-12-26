use std::collections::BTreeMap;
use std::fmt::Write;
use std::future::pending;
use std::net::Ipv4Addr;
use std::os::unix::fs::fchown;
use std::path::Path;
use std::time::Duration;

use qdos::network;

use crate::{
    bus::Bus,
    child::{Backoff, NETWORK_GROUP},
    read_sysfs,
};
use network::{Event, InterfaceInfo, InterfaceKind, LinkState};
use tokio::{
    fs,
    io::{self, AsyncWriteExt},
    sync::mpsc,
    task::{AbortHandle, JoinSet},
    time::{Instant, sleep},
};
use tracing::{debug, info, warn};

mod dhcp;
pub mod link;
pub mod packet;

/// What the device side reports about a network interface.
pub enum Iface {
    /// It appeared.
    Added(InterfaceInfo),
    /// Its link state changed.
    Changed(InterfaceInfo),
    Removed(String),
}

/// Whether an interface has a link: also if its driver can't tell, but for a radio, which is in
/// no network then.
pub fn has_link(info: &InterfaceInfo) -> bool {
    match info.link_state {
        LinkState::Up => true,
        LinkState::Unknown => info.kind != InterfaceKind::Wifi,
        LinkState::Down | LinkState::Dormant => false,
    }
}

/// The name servers of the leases, for the resolvers, which look for them in
/// `/etc/resolv.conf`: a link to it, as the initramfs is read-only. Only who is in our
/// network may read it, through its group, [`NETWORK_GROUP`].
pub const RESOLV_CONF: &str = "/run/resolv.conf";

/// An Ethernet or Wi-Fi interface that is configured, and stays so until it or its link is gone.
struct Configured {
    info: InterfaceInfo,
    /// Tells what it is configured with next, or fails; none if there is nothing to do. It
    /// changes no address, so it can be aborted at any time.
    step: Option<AbortHandle>,
    backoff: Backoff,
    /// Since when it is, and by which lease unless it was before we started.
    connected: Option<(Instant, Option<dhcp::Lease>)>,
}

/// Publishes what `inbox` reports about the interfaces, in the order reported, and
/// configures those of Ethernet and Wi-Fi by DHCP, each again and again until it is gone: after a
/// failure or a lease that ended it waits, up to 32 s. One that loses its link loses its
/// lease, as it may come back in another network, and is configured anew then. The last
/// state of each interface is retained until it is gone, and `Connected` while it is; the
/// name servers of those connected are in [`RESOLV_CONF`]. Does not end by itself, not even
/// once `inbox` is closed.
pub async fn run(mut inbox: mpsc::Receiver<Iface>, bus: Bus) {
    let mut configured: BTreeMap<String, Configured> = BTreeMap::new();
    let mut steps = JoinSet::new();
    let mut name_servers = vec![];
    loop {
        tokio::select! {
            Some(report) = inbox.recv() => {
                let (info, event) = match report {
                    Iface::Added(info) => (info.clone(), Event::InterfaceUp(info)),
                    Iface::Changed(info) => (info.clone(), Event::LinkChanged(info)),
                    Iface::Removed(name) => {
                        if let Some(mut iface) = configured.remove(&name) {
                            iface.stop();
                            if iface.connected.is_some() {
                                write_name_servers(&configured, &mut name_servers).await;
                                disconnected(&bus, &name);
                            }
                        }
                        bus.lock().forget(&format!("network/{name}"), Event::InterfaceDown(name));
                        continue;
                    }
                };
                {
                    // Whoever learns of the interface only now is told that it is there.
                    let mut bus = bus.lock();
                    bus.update(format!("network/{}", info.name), Event::InterfaceUp(info.clone()));
                    bus.publish(event);
                }
                if !matches!(info.kind, InterfaceKind::Ethernet | InterfaceKind::Wifi) {
                    continue;
                }
                let name = info.name.clone();
                let Some(iface) = configured.get_mut(&name) else {
                    let step = Some(steps.spawn(step(name.clone(), configure(info.clone()))));
                    configured.insert(name, Configured { info, step, backoff: Backoff::default(), connected: None });
                    continue;
                };
                let had_link = has_link(&std::mem::replace(&mut iface.info, info.clone()));
                if has_link(&info) {
                    if iface.connected.is_none() {
                        iface.stop();
                        iface.backoff = Backoff::default();
                        iface.step = Some(steps.spawn(step(name, configure(info))));
                    }
                } else if had_link && !matches!(iface.connected, Some((_, None))) {
                    info!("{name} has lost its link");
                    iface.stop();
                    let lease = iface.connected.take().and_then(|(_, lease)| lease);
                    if let Some(lease) = &lease {
                        remove_addr(&info, lease).await;
                        write_name_servers(&configured, &mut name_servers).await;
                    }
                    if let Err(e) = forget_ipv6(&name).await {
                        warn!("{name}: resetting its IPv6 failed: {e}");
                    }
                    // Who is told finds nothing of the network any more.
                    if lease.is_some() {
                        disconnected(&bus, &name);
                    }
                }
            }
            Some(done) = steps.join_next_with_id() => {
                // Aborted: its interface or its link is gone.
                let Ok((id, (name, result))) = done else { continue };
                // None if it finished just before that.
                let current = |iface: &&mut Configured| iface.step.as_ref().is_some_and(|step| step.id() == id);
                let Some(iface) = configured.get_mut(&name).filter(current) else { continue };
                iface.step = None;
                let info = iface.info.clone();
                let was = iface.connected.take();
                let result = match result {
                    Ok(Some(lease)) if was.is_none() => add_addr(&info, &lease).await.map(|()| Some(lease)),
                    result => result,
                };
                match result {
                    Ok(lease) => {
                        let since = was.as_ref().map_or_else(Instant::now, |(since, _)| *since);
                        iface.connected = Some((since, lease.clone()));
                        if let Some(lease) = lease {
                            iface.step = Some(steps.spawn(step(name.clone(), hold(info, lease))));
                        }
                        // Before `Connected`, which has an app look names up.
                        write_name_servers(&configured, &mut name_servers).await;
                        if was.is_none() {
                            bus.lock().retain(connected_key(&name), Event::Connected { interface: name });
                        }
                    }
                    Err(e) => {
                        if let Some((_, Some(lease))) = &was {
                            remove_addr(&info, lease).await;
                        }
                        let ran = was.as_ref().map_or(Duration::ZERO, |(since, _)| since.elapsed());
                        let wait = iface.backoff.next(ran, false);
                        warn!("{name} is not configured: {e}; tried again in {} s", wait.as_secs());
                        iface.step = Some(steps.spawn(step(name.clone(), async move {
                            sleep(wait).await;
                            configure(info).await
                        })));
                        if was.is_some() {
                            write_name_servers(&configured, &mut name_servers).await;
                            disconnected(&bus, &name);
                        }
                    }
                }
            }
            else => pending().await,
        }
    }
}

impl Configured {
    /// Ends what is being done to configure it.
    fn stop(&mut self) {
        if let Some(step) = self.step.take() {
            step.abort();
        }
    }
}

/// `result`, with the name of the interface it is of.
async fn step<T>(name: String, result: impl Future<Output = T>) -> (String, T) {
    (name, result.await)
}

/// Sorts right after the interface's own key.
fn connected_key(name: &str) -> String {
    format!("network/{name}/connected")
}

fn disconnected(bus: &Bus, name: &str) {
    bus.lock().forget(&connected_key(name), Event::Disconnected { interface: name.into() });
}

/// Writes the name servers of the leases of `configured` to [`RESOLV_CONF`], unless they are
/// those `written` last.
async fn write_name_servers(configured: &BTreeMap<String, Configured>, written: &mut Vec<Ipv4Addr>) {
    let leases = configured.values().filter_map(|iface| iface.connected.as_ref()?.1.as_ref());
    let servers: Vec<_> = leases.flat_map(|lease| lease.name_servers.iter().copied()).collect();
    if servers == *written {
        return;
    }
    let new = format!("{RESOLV_CONF}.new");
    let replaced = async {
        let mut file = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o640).open(&new).await?;
        fchown(&file, None, Some(NETWORK_GROUP))?;
        file.write_all(resolv_conf(&servers).as_bytes()).await?;
        file.flush().await?;
        fs::rename(&new, RESOLV_CONF).await
    };
    match replaced.await {
        Ok(()) => *written = servers,
        Err(e) => warn!("{RESOLV_CONF} not written: {e}"),
    }
}

/// A `resolv.conf` with `servers`, each once: resolvers read the first three.
fn resolv_conf(servers: &[Ipv4Addr]) -> String {
    let mut text = String::new();
    for (i, server) in servers.iter().enumerate() {
        if !servers[..i].contains(server) {
            _ = writeln!(text, "nameserver {server}");
        }
    }
    text
}

/// Reads the network interface `name` from sysfs.
pub async fn read_iface(name: &str) -> InterfaceInfo {
    let sys = Path::new("/sys/class/net").join(name);
    let info = InterfaceInfo {
        name: name.into(),
        mac: read_sysfs(sys.join("address")).await,
        kind: iface_kind(&sys).await,
        link_state: match read_sysfs(sys.join("operstate")).await.as_str() {
            "up" => LinkState::Up,
            "down" => LinkState::Down,
            "dormant" => LinkState::Dormant,
            _ => LinkState::Unknown,
        },
        index: read_sysfs(sys.join("ifindex")).await.parse().unwrap_or(0),
        mtu: read_sysfs(sys.join("mtu")).await.parse().unwrap_or(1500),
    };
    debug!(
        "Interface {name} ({:?}) link={:?} mac={}",
        info.kind, info.link_state, info.mac
    );
    info
}

async fn iface_kind(sys: &Path) -> InterfaceKind {
    let exists = async |path: &str| fs::try_exists(sys.join(path)).await.unwrap_or(false);
    // ARPHRD_* type
    match read_sysfs(sys.join("type")).await.parse::<u32>().unwrap_or(0) {
        772 => InterfaceKind::Loopback,
        1 if exists("wireless").await || exists("phy80211").await => InterfaceKind::Wifi,
        1 if fs::read_link(sys.join("device/subsystem"))
            .await
            .is_ok_and(|s| s.ends_with("bluetooth")) =>
        {
            InterfaceKind::Bluetooth
        }
        1 => InterfaceKind::Ethernet,
        _ if read_sysfs(sys.join("device/uevent"))
            .await
            .to_lowercase()
            .contains("lora") =>
        {
            InterfaceKind::Lora
        }
        n => InterfaceKind::Other(format!("type_{n}")),
    }
}

/// Gets an interface a lease by DHCP: none, if it has an IPv4 address already, as from a
/// container runtime. Without a link it never ends, as the link has it started anew. It brings
/// up an Ethernet one for that, but not a radio, which is to stay off until it is needed: a
/// Wi-Fi one has its link once a network is joined (`hw/wifi`).
async fn configure(info: InterfaceInfo) -> io::Result<Option<dhcp::Lease>> {
    if let Some((ip, prefix)) = link::get_addr(info.index).await? {
        info!("Interface {} already configured: {ip}/{prefix}", info.name);
        return Ok(None);
    }
    let is_wired = info.kind == InterfaceKind::Ethernet;
    if is_wired {
        link::set_link_up(info.index).await?;
    }
    if !has_link(&info) {
        if is_wired {
            info!("{} is up, and waits for its link", info.name);
        }
        return pending().await;
    }
    dhcp::request_lease(&info.name, &parse_mac(&info.mac)?, info.index).await.map(Some)
}

/// Gives an interface the address of `lease`, and the route.
async fn add_addr(info: &InterfaceInfo, lease: &dhcp::Lease) -> io::Result<()> {
    let prefix = mask_to_prefix(lease.subnet_mask);
    link::add_addr(info.index, lease.client_ip, prefix).await?;
    if let Some(gw) = lease.gateway
        && let Err(e) = link::add_default_route(gw, info.index).await
    {
        // As of a router outside the subnet. The subnet can still be reached.
        warn!("{}: no route through {gw}: {e}", info.name);
    }
    info!(
        "Configured {} via DHCP: {}/{prefix} gw={:?} name servers={:?}",
        info.name, lease.client_ip, lease.gateway, lease.name_servers
    );
    Ok(())
}

/// Waits until `lease` is renewed. Fails if it cannot be.
async fn hold(info: InterfaceInfo, lease: dhcp::Lease) -> io::Result<Option<dhcp::Lease>> {
    let mac = parse_mac(&info.mac)?;
    let renewed = dhcp::hold(&lease, || dhcp::renew_lease(&lease, &mac, info.index)).await?;
    debug!("{}: lease of {} renewed", info.name, lease.client_ip);
    Ok(Some(renewed))
}

/// Removes the address of `lease`, and with it the routes.
async fn remove_addr(info: &InterfaceInfo, lease: &dhcp::Lease) {
    if let Err(e) = link::remove_addr(info.index, lease.client_ip, mask_to_prefix(lease.subnet_mask)).await {
        warn!("{}: {} not removed: {e}", info.name, lease.client_ip);
    }
}

/// Removes the IPv6 addresses and routes that the kernel gave an interface, which it keeps
/// without a link. It asks for new ones once there is a link again. IPv6 is on afterwards, also
/// where it was off.
async fn forget_ipv6(name: &str) -> io::Result<()> {
    let disabled = format!("/proc/sys/net/ipv6/conf/{name}/disable_ipv6");
    for value in ["1", "0"] {
        match fs::write(&disabled, value).await {
            // The interface is gone, or the kernel has no IPv6.
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            result => result?,
        }
    }
    Ok(())
}

pub fn parse_mac(mac: &str) -> io::Result<[u8; 6]> {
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

    /// Of a kind that is not configured.
    fn iface(link_state: LinkState) -> InterfaceInfo {
        let (name, kind) = ("lora0".into(), InterfaceKind::Lora);
        InterfaceInfo { name, mac: String::new(), kind, link_state, index: 3, mtu: 1500 }
    }

    /// One task publishes everything about an interface, so a quick unplug and
    /// replug cannot reach an app as "up" then "down". The last state of each is
    /// retained, and the end of the reports is not the task's.
    #[tokio::test]
    async fn events_keep_the_order_reported() {
        let bus = Bus::new(16);
        let mut rx = bus.subscribe();
        let (tx, inbox) = mpsc::channel(8);
        let task = tokio::spawn(run(inbox, bus.clone()));
        let other = |link_state| InterfaceInfo { name: "lora1".into(), ..iface(link_state) };
        for report in [
            Iface::Added(iface(LinkState::Down)),
            Iface::Changed(iface(LinkState::Up)),
            Iface::Changed(iface(LinkState::Dormant)),
            Iface::Removed("lora0".into()),
            Iface::Added(iface(LinkState::Up)),
            Iface::Added(other(LinkState::Up)),
            Iface::Changed(other(LinkState::Dormant)),
        ] {
            tx.send(report).await.unwrap();
        }
        drop(tx);
        let text = |event| match event {
            qdos::Event::Network(Event::InterfaceUp(info)) => format!("{} up {:?}", info.name, info.link_state),
            qdos::Event::Network(Event::LinkChanged(info)) => format!("{} link {:?}", info.name, info.link_state),
            qdos::Event::Network(Event::InterfaceDown(name)) => format!("{name} down"),
            other => format!("{other:?}"),
        };
        for expected in [
            "lora0 up Down",
            "lora0 link Up",
            "lora0 link Dormant",
            "lora0 down",
            "lora0 up Up",
            "lora1 up Up",
            "lora1 link Dormant",
        ] {
            assert_eq!(text(rx.recv().await.unwrap().1), expected);
        }
        let retained: Vec<_> = bus.lock().snapshot().1.into_iter().map(text).collect();
        assert_eq!(retained, ["lora0 up Up", "lora1 up Dormant"]);
        tokio::task::yield_now().await;
        assert!(!task.is_finished());
    }

    #[test]
    fn resolv_conf_has_each_name_server_once() {
        let [a, b] = [Ipv4Addr::new(10, 0, 0, 3), Ipv4Addr::new(10, 0, 1, 3)];
        assert_eq!(resolv_conf(&[a, b, a]), "nameserver 10.0.0.3\nnameserver 10.0.1.3\n");
        assert_eq!(resolv_conf(&[]), "");
    }
}
