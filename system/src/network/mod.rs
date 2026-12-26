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
    /// It was taken down, after `Changed` if it had a link.
    TakenDown(String),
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

/// Which way out is taken of several, that with the lowest number: a cable before Wi-Fi.
fn priority(info: &InterfaceInfo) -> u32 {
    if info.kind == InterfaceKind::Wifi { 600 } else { 100 }
}

/// The name servers of the leases, for the resolvers, which look for them in
/// `/etc/resolv.conf`: a link to it, as the initramfs is read-only. Only who is in our
/// network may read it, through its group, [`NETWORK_GROUP`].
pub const RESOLV_CONF: &str = "/run/resolv.conf";

/// How long an interface of Wi-Fi keeps its lease without a link, unless it is taken down: one that
/// has its link again meanwhile is in the same network, as `hw/wifi` sees to.
const GRACE: Duration = Duration::from_secs(3);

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
/// lease, as it may come back in another network, and is configured anew then; one of Wi-Fi only
/// after [`GRACE`], and if it is back before, a server is asked whether the lease still counts. The last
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
                    Iface::TakenDown(name) => {
                        if let Some(iface) = configured.get_mut(&name).filter(|iface| iface.in_grace()) {
                            iface.stop();
                            leave(&mut configured, &name, &mut name_servers, &bus).await;
                        }
                        continue;
                    }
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
                let next = iface.changed(info.clone());
                if next != Next::Nothing {
                    iface.stop();
                }
                match next {
                    Next::Nothing => {}
                    Next::Configure => {
                        iface.backoff = Backoff::default();
                        iface.step = Some(steps.spawn(step(name, configure(info))));
                    }
                    Next::Confirm(lease) => iface.step = Some(steps.spawn(step(name, confirm(info, lease)))),
                    Next::Wait => {
                        iface.step = Some(steps.spawn(step(name, async {
                            sleep(GRACE).await;
                            Ok(None)
                        })));
                    }
                    Next::Leave => leave(&mut configured, &name, &mut name_servers, &bus).await,
                }
            }
            Some(done) = steps.join_next_with_id() => {
                // Aborted: its interface or its link is gone.
                let Ok((id, (name, result))) = done else { continue };
                // None if it finished just before that.
                let current = |iface: &&mut Configured| iface.step.as_ref().is_some_and(|step| step.id() == id);
                let Some(iface) = configured.get_mut(&name).filter(current) else { continue };
                iface.step = None;
                if iface.in_grace() {
                    leave(&mut configured, &name, &mut name_servers, &bus).await;
                    continue;
                }
                let info = iface.info.clone();
                let was = iface.connected.as_ref().map(|(since, _)| *since);
                let result = match result {
                    Ok(Some(lease)) if was.is_none() => add_addr(&info, &lease).await.map(|()| Some(lease)),
                    result => result,
                };
                match result {
                    Ok(lease) => {
                        iface.connected = Some((was.unwrap_or_else(Instant::now), lease.clone()));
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
                        let ran = was.map_or(Duration::ZERO, |since| since.elapsed());
                        let wait = iface.backoff.next(ran, false);
                        warn!("{name} is not configured: {e}; tried again in {} s", wait.as_secs());
                        iface.step = Some(steps.spawn(step(name.clone(), async move {
                            sleep(wait).await;
                            configure(info).await
                        })));
                        if was.is_some() {
                            // It may be in another network by now.
                            leave(&mut configured, &name, &mut name_servers, &bus).await;
                        }
                    }
                }
            }
            else => pending().await,
        }
    }
}

/// What a change of its link leads to.
#[derive(Debug, PartialEq)]
enum Next {
    Nothing,
    /// It gets a lease.
    Configure,
    /// Back in the network, it asks whether the lease still counts.
    Confirm(dhcp::Lease),
    /// It keeps its lease for [`GRACE`].
    Wait,
    /// It loses what it has of the network.
    Leave,
}

impl Configured {
    /// Its state is `info` now.
    fn changed(&mut self, info: InterfaceInfo) -> Next {
        let had_link = has_link(&std::mem::replace(&mut self.info, info));
        match (&self.connected, had_link, has_link(&self.info)) {
            (None, _, true) => Next::Configure,
            (Some((_, Some(lease))), false, true) => Next::Confirm(lease.clone()),
            (Some((_, Some(_))), true, false) if self.info.kind == InterfaceKind::Wifi => Next::Wait,
            (None | Some((_, Some(_))), true, false) => Next::Leave,
            _ => Next::Nothing,
        }
    }

    /// Ends what is being done to configure it.
    fn stop(&mut self) {
        if let Some(step) = self.step.take() {
            step.abort();
        }
    }

    /// Whether it still has a lease, but no link.
    fn in_grace(&self) -> bool {
        matches!(self.connected, Some((_, Some(_)))) && !has_link(&self.info)
    }
}

/// Takes from the interface `name` what it has of the network that it is out of, or may be, and tells
/// the apps then, so that they find nothing of it any more.
async fn leave(configured: &mut BTreeMap<String, Configured>, name: &str, name_servers: &mut Vec<Ipv4Addr>, bus: &Bus) {
    let Some(iface) = configured.get_mut(name) else { return };
    if !has_link(&iface.info) {
        info!("{name} has lost its link");
    }
    let lease = iface.connected.take().and_then(|(_, lease)| lease);
    if let Some(lease) = &lease {
        remove_addr(&iface.info, lease).await;
        write_name_servers(configured, name_servers).await;
    }
    if let Err(e) = forget_ipv6(name).await {
        warn!("{name}: resetting its IPv6 failed: {e}");
    }
    if lease.is_some() {
        disconnected(bus, name);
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
    let servers = name_servers(configured.values());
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

/// The name servers of the leases, a cable's before those of Wi-Fi.
fn name_servers<'a>(configured: impl Iterator<Item = &'a Configured>) -> Vec<Ipv4Addr> {
    let leased = configured.filter_map(|iface| Some((&iface.info, iface.connected.as_ref()?.1.as_ref()?)));
    let mut leased: Vec<_> = leased.collect();
    leased.sort_by_key(|(info, _)| priority(info));
    leased.into_iter().flat_map(|(_, lease)| lease.name_servers.iter().copied()).collect()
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
    } else {
        // The kernel's own way out by IPv6, which has 1024 without this.
        let metric = format!("/proc/sys/net/ipv6/conf/{}/ra_defrtr_metric", info.name);
        if let Err(e) = fs::write(metric, "2048").await
            // The kernel has no IPv6.
            && e.kind() != io::ErrorKind::NotFound
        {
            warn!("{}: by IPv6 it may go before a cable: {e}", info.name);
        }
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
    link::add_addr(info.index, lease.client_ip, prefix, priority(info)).await?;
    if let Some(gw) = lease.gateway
        && let Err(e) = link::add_default_route(gw, info.index, priority(info)).await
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

/// The same, but asks at once whether the lease still counts.
async fn confirm(info: InterfaceInfo, lease: dhcp::Lease) -> io::Result<Option<dhcp::Lease>> {
    let mac = parse_mac(&info.mac)?;
    match dhcp::confirm(&lease, dhcp::check_lease(&lease, &mac, info.index)).await? {
        Some(renewed) => Ok(Some(renewed)),
        None => hold(info, lease).await,
    }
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

    fn lease(name_servers: &[Ipv4Addr]) -> dhcp::Lease {
        dhcp::Lease {
            client_ip: Ipv4Addr::new(10, 0, 0, 50),
            subnet_mask: Ipv4Addr::new(255, 255, 255, 0),
            gateway: None,
            name_servers: name_servers.into(),
            server_id: None,
            ends: None,
        }
    }

    /// Wi-Fi keeps its lease for a moment without a link, a cable doesn't.
    #[test]
    fn a_link_that_comes_back_in_time_keeps_the_lease() {
        let lease = lease(&[]);
        for (kind, lost, back) in [
            (InterfaceKind::Wifi, Next::Wait, Next::Confirm(lease.clone())),
            (InterfaceKind::Ethernet, Next::Leave, Next::Configure),
        ] {
            let of = |link_state| InterfaceInfo { kind: kind.clone(), ..iface(link_state) };
            let (info, backoff) = (of(LinkState::Dormant), Backoff::default());
            let mut iface = Configured { info, step: None, backoff, connected: None };
            assert_eq!(iface.changed(of(LinkState::Down)), Next::Nothing);
            assert_eq!(iface.changed(of(LinkState::Up)), Next::Configure);
            iface.connected = Some((Instant::now(), Some(lease.clone())));
            assert_eq!(iface.changed(of(LinkState::Up)), Next::Nothing);
            assert_eq!(iface.changed(of(LinkState::Down)), lost);
            // As it is once the time is over, or the interface taken down.
            assert!(iface.in_grace());
            if lost == Next::Leave {
                iface.connected = None;
            }
            assert_eq!(iface.changed(of(LinkState::Up)), back);
            assert!(!iface.in_grace());
        }
    }

    #[test]
    fn a_cables_name_servers_come_first() {
        let with = |kind, server| {
            let info = InterfaceInfo { kind, ..iface(LinkState::Up) };
            let connected = Some((Instant::now(), Some(lease(&[server]))));
            Configured { info, step: None, backoff: Backoff::default(), connected }
        };
        let [cables, other] = [Ipv4Addr::new(10, 0, 0, 3), Ipv4Addr::new(10, 0, 1, 3)];
        let both = [with(InterfaceKind::Wifi, other), with(InterfaceKind::Ethernet, cables)];
        assert_eq!(name_servers(both.iter()), [cables, other]);
    }

    #[test]
    fn resolv_conf_has_each_name_server_once() {
        let [a, b] = [Ipv4Addr::new(10, 0, 0, 3), Ipv4Addr::new(10, 0, 1, 3)];
        assert_eq!(resolv_conf(&[a, b, a]), "nameserver 10.0.0.3\nnameserver 10.0.1.3\n");
        assert_eq!(resolv_conf(&[]), "");
    }
}
