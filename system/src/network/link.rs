use std::net::Ipv4Addr;
use std::os::fd::OwnedFd;

use rustix::net::{
    self, AddressFamily, SendFlags, SocketFlags, SocketType, netlink::SocketAddrNetlink,
};
use tokio::io;
use tracing::debug;

// Netlink message types
const RTM_SETLINK: u16 = 19;
const RTM_NEWADDR: u16 = 20;
const RTM_DELADDR: u16 = 21;
const RTM_GETADDR: u16 = 22;
const RTM_NEWROUTE: u16 = 24;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;

// Netlink flags
const NLM_F_REQUEST: u16 = 1;
const NLM_F_ACK: u16 = 4;
const NLM_F_DUMP: u16 = 0x300;
const NLM_F_CREATE: u16 = 0x400;
const NLM_F_EXCL: u16 = 0x200;

// Interface flags
const IFF_UP: u32 = 1;

// Address families
const AF_INET: u8 = 2;

// Route constants
const RT_TABLE_MAIN: u8 = 254;
const RTPROT_DHCP: u8 = 16;
const RTN_UNICAST: u8 = 1;

// Netlink attribute types
const IFA_ADDRESS: u16 = 1;
const IFA_LOCAL: u16 = 2;
const RTA_OIF: u16 = 4;
const RTA_GATEWAY: u16 = 5;

/// Bring a network interface up by ifindex.
pub async fn set_link_up(index: u32) -> io::Result<()> {
    tokio::task::spawn_blocking(move || {
        let fd = open_netlink()?;

        // ifinfomsg: family(1) + pad(1) + type(2) + index(4) + flags(4) + change(4) = 16 bytes
        let mut ifinfo = [0u8; 16];
        ifinfo[4..8].copy_from_slice(&(index as i32).to_ne_bytes());
        ifinfo[8..12].copy_from_slice(&IFF_UP.to_ne_bytes());
        ifinfo[12..16].copy_from_slice(&IFF_UP.to_ne_bytes());

        let msg = nl_msg(RTM_SETLINK, NLM_F_REQUEST | NLM_F_ACK, 1, &ifinfo, &[]);
        nl_execute(&fd, &msg)?;
        debug!("Link ifindex={index} set UP");
        Ok(())
    })
    .await
    .map_err(io::Error::other)?
}

/// Add an IPv4 address with prefix length to an interface.
pub async fn add_addr(index: u32, ip: Ipv4Addr, prefix: u8) -> io::Result<()> {
    change_addr(RTM_NEWADDR, NLM_F_CREATE | NLM_F_EXCL, index, ip, prefix).await
}

/// Remove it again. With an interface's last address go its routes.
pub async fn remove_addr(index: u32, ip: Ipv4Addr, prefix: u8) -> io::Result<()> {
    change_addr(RTM_DELADDR, 0, index, ip, prefix).await
}

async fn change_addr(msg_type: u16, flags: u16, index: u32, ip: Ipv4Addr, prefix: u8) -> io::Result<()> {
    tokio::task::spawn_blocking(move || {
        let fd = open_netlink()?;

        // ifaddrmsg: family(1) + prefixlen(1) + flags(1) + scope(1) + index(4) = 8 bytes
        let mut ifaddr = [0u8; 8];
        ifaddr[0] = AF_INET;
        ifaddr[1] = prefix;
        ifaddr[4..8].copy_from_slice(&index.to_ne_bytes());

        let ip_bytes = ip.octets();
        let attrs = [nla(IFA_LOCAL, &ip_bytes), nla(IFA_ADDRESS, &ip_bytes)].concat();

        let msg = nl_msg(
            msg_type,
            NLM_F_REQUEST | NLM_F_ACK | flags,
            2,
            &ifaddr,
            &attrs,
        );
        nl_execute(&fd, &msg)?;
        let done = if msg_type == RTM_NEWADDR { "added" } else { "removed" };
        debug!("Address {ip}/{prefix} of ifindex={index} {done}");
        Ok(())
    })
    .await
    .map_err(io::Error::other)?
}

/// Query the first IPv4 address assigned to an interface, if any.
pub async fn get_addr(index: u32) -> io::Result<Option<(Ipv4Addr, u8)>> {
    tokio::task::spawn_blocking(move || {
        let fd = open_netlink()?;

        // ifaddrmsg: family(1) + prefixlen(1) + flags(1) + scope(1) + index(4) = 8 bytes
        let mut ifaddr = [0u8; 8];
        ifaddr[0] = AF_INET;
        ifaddr[4..8].copy_from_slice(&index.to_ne_bytes());

        let msg = nl_msg(RTM_GETADDR, NLM_F_REQUEST | NLM_F_DUMP, 10, &ifaddr, &[]);
        let addr = SocketAddrNetlink::new(0, 0);
        net::sendto(&fd, &msg, SendFlags::empty(), &addr)?;

        let mut buf = [0u8; 4096];
        loop {
            let (_, n) = net::recv(&fd, &mut buf[..], net::RecvFlags::empty())?;
            let mut offset = 0;
            while offset + 16 <= n {
                let msg_len = u32::from_ne_bytes([
                    buf[offset],
                    buf[offset + 1],
                    buf[offset + 2],
                    buf[offset + 3],
                ]) as usize;
                let msg_type = u16::from_ne_bytes([buf[offset + 4], buf[offset + 5]]);

                if msg_type == NLMSG_DONE {
                    return Ok(None);
                }
                if msg_type == NLMSG_ERROR {
                    let error = i32::from_ne_bytes([
                        buf[offset + 16],
                        buf[offset + 17],
                        buf[offset + 18],
                        buf[offset + 19],
                    ]);
                    if error < 0 {
                        return Err(io::Error::from_raw_os_error(-error));
                    }
                    return Ok(None);
                }

                if msg_type == RTM_NEWADDR && msg_len >= 24 && offset + msg_len <= n {
                    let hdr = offset + 16; // start of ifaddrmsg
                    let prefix = buf[hdr + 1];
                    let ifidx = u32::from_ne_bytes([
                        buf[hdr + 4],
                        buf[hdr + 5],
                        buf[hdr + 6],
                        buf[hdr + 7],
                    ]);
                    if ifidx == index {
                        // Parse NLAs for IFA_LOCAL
                        if let Some(ip) = parse_nla_ipv4(&buf[hdr + 8..offset + msg_len], IFA_LOCAL)
                        {
                            return Ok(Some((ip, prefix)));
                        }
                    }
                }

                offset += (msg_len + 3) & !3; // align to 4 bytes
            }
        }
    })
    .await
    .map_err(io::Error::other)?
}

/// Add a default route via the given gateway on the given interface.
pub async fn add_default_route(gateway: Ipv4Addr, index: u32) -> io::Result<()> {
    tokio::task::spawn_blocking(move || {
        let fd = open_netlink()?;

        // rtmsg: family(1) + dst_len(1) + src_len(1) + tos(1) +
        //        table(1) + protocol(1) + scope(1) + type(1) + flags(4) = 12 bytes
        let mut rtm = [0u8; 12];
        rtm[0] = AF_INET;
        rtm[4] = RT_TABLE_MAIN;
        rtm[5] = RTPROT_DHCP;
        // scope = 0 (RT_SCOPE_UNIVERSE)
        rtm[7] = RTN_UNICAST;

        let attrs = [
            nla(RTA_GATEWAY, &gateway.octets()),
            nla(RTA_OIF, &index.to_ne_bytes()),
        ]
        .concat();

        let msg = nl_msg(
            RTM_NEWROUTE,
            NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE,
            3,
            &rtm,
            &attrs,
        );
        nl_execute(&fd, &msg)?;
        debug!("Default route via {gateway} on ifindex={index}");
        Ok(())
    })
    .await
    .map_err(io::Error::other)?
}

// --- netlink helpers ---

fn open_netlink() -> io::Result<OwnedFd> {
    let fd = net::socket_with(
        AddressFamily::NETLINK,
        SocketType::DGRAM,
        SocketFlags::CLOEXEC,
        None,
    )?;
    net::bind(&fd, &SocketAddrNetlink::new(0, 0))?;
    Ok(fd)
}

fn nl_msg(msg_type: u16, flags: u16, seq: u32, payload: &[u8], attrs: &[u8]) -> Vec<u8> {
    let total_len = 16 + payload.len() + attrs.len();
    let mut msg = Vec::with_capacity(total_len);

    // nlmsghdr: len(4) + type(2) + flags(2) + seq(4) + pid(4) = 16 bytes
    msg.extend_from_slice(&(total_len as u32).to_ne_bytes());
    msg.extend_from_slice(&msg_type.to_ne_bytes());
    msg.extend_from_slice(&flags.to_ne_bytes());
    msg.extend_from_slice(&seq.to_ne_bytes());
    msg.extend_from_slice(&0u32.to_ne_bytes()); // pid = 0 (kernel assigns)

    msg.extend_from_slice(payload);
    msg.extend_from_slice(attrs);
    msg
}

fn nla(nla_type: u16, data: &[u8]) -> Vec<u8> {
    let len = 4 + data.len();
    let padded = (len + 3) & !3;
    let mut attr = vec![0u8; padded];
    attr[0..2].copy_from_slice(&(len as u16).to_ne_bytes());
    attr[2..4].copy_from_slice(&nla_type.to_ne_bytes());
    attr[4..4 + data.len()].copy_from_slice(data);
    attr
}

/// Walk netlink attributes looking for one of `target_type` that holds an IPv4 address.
fn parse_nla_ipv4(mut data: &[u8], target_type: u16) -> Option<Ipv4Addr> {
    while data.len() >= 4 {
        let nla_len = u16::from_ne_bytes([data[0], data[1]]) as usize;
        let nla_type = u16::from_ne_bytes([data[2], data[3]]);
        if nla_len < 4 || nla_len > data.len() {
            break;
        }
        if nla_type == target_type && nla_len >= 8 {
            return Some(Ipv4Addr::new(data[4], data[5], data[6], data[7]));
        }
        let padded = (nla_len + 3) & !3;
        data = &data[padded.min(data.len())..];
    }
    None
}

fn nl_execute(fd: &OwnedFd, msg: &[u8]) -> io::Result<()> {
    let addr = SocketAddrNetlink::new(0, 0);
    net::sendto(fd, msg, SendFlags::empty(), &addr)?;

    let mut buf = [0u8; 256];
    let (_, n) = net::recv(fd, &mut buf[..], net::RecvFlags::empty())?;
    if n < 20 {
        return Err(io::Error::other("short netlink response"));
    }

    let msg_type = u16::from_ne_bytes([buf[4], buf[5]]);
    if msg_type != NLMSG_ERROR {
        return Err(io::Error::other("unexpected netlink response type"));
    }

    let error = i32::from_ne_bytes([buf[16], buf[17], buf[18], buf[19]]);
    if error < 0 {
        return Err(io::Error::from_raw_os_error(-error));
    }

    Ok(())
}
