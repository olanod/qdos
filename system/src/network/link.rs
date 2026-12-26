use std::net::Ipv4Addr;

use tokio::io;
use tracing::debug;

use crate::netlink::{DUMP, attr, attrs, request};

// Kinds of messages
const RTM_SETLINK: u16 = 19;
const RTM_NEWADDR: u16 = 20;
const RTM_DELADDR: u16 = 21;
const RTM_GETADDR: u16 = 22;
const RTM_NEWROUTE: u16 = 24;

// Flags of requests
const NLM_F_CREATE: u16 = 0x400;
const NLM_F_EXCL: u16 = 0x200;

// Interface flags
pub const IFF_UP: u32 = 1;

// Address families
const AF_INET: u8 = 2;

// Route constants
const RT_TABLE_MAIN: u8 = 254;
const RTPROT_DHCP: u8 = 16;
const RTN_UNICAST: u8 = 1;

// Kinds of attributes
const IFA_ADDRESS: u16 = 1;
const IFA_LOCAL: u16 = 2;
const IFA_RT_PRIORITY: u16 = 9;
const RTA_OIF: u16 = 4;
const RTA_GATEWAY: u16 = 5;
const RTA_PRIORITY: u16 = 6;

/// Bring a network interface up by ifindex.
pub async fn set_link_up(index: u32) -> io::Result<()> {
    set_link(index, Some(true), &[]).await?;
    debug!("Link ifindex={index} set UP");
    Ok(())
}

/// Sets whether the interface is up, if that is given, and its `attrs`.
pub async fn set_link(index: u32, up: Option<bool>, attrs: &[u8]) -> io::Result<()> {
    // ifinfomsg: family(1) + pad(1) + type(2) + index(4) + flags(4) + change(4)
    let flags = if up == Some(true) { IFF_UP } else { 0 };
    let change = if up.is_some() { IFF_UP } else { 0 };
    let body = [&[0; 4][..], &index.to_ne_bytes(), &flags.to_ne_bytes(), &change.to_ne_bytes(), attrs].concat();
    request(None, RTM_SETLINK, 0, body).await.map(drop)
}

/// Add an IPv4 address with prefix length to an interface. The route to its subnet has the
/// `priority`: the lowest goes first.
pub async fn add_addr(index: u32, ip: Ipv4Addr, prefix: u8, priority: u32) -> io::Result<()> {
    let priority = attr(IFA_RT_PRIORITY, &priority.to_ne_bytes());
    change_addr(RTM_NEWADDR, NLM_F_CREATE | NLM_F_EXCL, index, ip, prefix, &priority).await?;
    debug!("Address {ip}/{prefix} of ifindex={index} added");
    Ok(())
}

/// Remove it again. With an interface's last address go its routes.
pub async fn remove_addr(index: u32, ip: Ipv4Addr, prefix: u8) -> io::Result<()> {
    change_addr(RTM_DELADDR, 0, index, ip, prefix, &[]).await?;
    debug!("Address {ip}/{prefix} of ifindex={index} removed");
    Ok(())
}

async fn change_addr(kind: u16, flags: u16, index: u32, ip: Ipv4Addr, prefix: u8, attrs: &[u8]) -> io::Result<()> {
    let ip = ip.octets();
    let body = [&ifaddrmsg(prefix, index)[..], &attr(IFA_LOCAL, &ip), &attr(IFA_ADDRESS, &ip), attrs].concat();
    request(None, kind, flags, body).await.map(drop)
}

/// Query the first IPv4 address assigned to an interface, if any.
pub async fn get_addr(index: u32) -> io::Result<Option<(Ipv4Addr, u8)>> {
    let addrs = request(None, RTM_GETADDR, DUMP, ifaddrmsg(0, index)).await?;
    Ok(addrs.iter().find_map(|addr| {
        let (header, rest) = addr.split_at_checked(8)?;
        let ip = attrs(rest).find_map(|(kind, ip)| (kind == IFA_LOCAL).then_some(ip))?;
        let ip = Ipv4Addr::from(<[u8; 4]>::try_from(ip).ok()?);
        (header[4..] == index.to_ne_bytes()).then_some((ip, header[1]))
    }))
}

/// family(1) + prefixlen(1) + flags(1) + scope(1) + index(4)
fn ifaddrmsg(prefix: u8, index: u32) -> Vec<u8> {
    [[AF_INET, prefix, 0, 0], index.to_ne_bytes()].concat()
}

/// Add a default route via the given gateway on the given interface: that with the lowest `priority`
/// is taken.
pub async fn add_default_route(gateway: Ipv4Addr, index: u32, priority: u32) -> io::Result<()> {
    // rtmsg: family(1) + dst_len(1) + src_len(1) + tos(1) +
    //        table(1) + protocol(1) + scope(1), 0 for everywhere + type(1) + flags(4)
    let rtmsg = [AF_INET, 0, 0, 0, RT_TABLE_MAIN, RTPROT_DHCP, 0, RTN_UNICAST, 0, 0, 0, 0];
    let (index_bytes, priority) = (index.to_ne_bytes(), priority.to_ne_bytes());
    let route = [(RTA_GATEWAY, gateway.octets()), (RTA_OIF, index_bytes), (RTA_PRIORITY, priority)];
    let body = [&rtmsg[..], &route.map(|(kind, value)| attr(kind, &value)).concat()].concat();
    request(None, RTM_NEWROUTE, NLM_F_CREATE, body).await?;
    debug!("Default route via {gateway} on ifindex={index}");
    Ok(())
}
