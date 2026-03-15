use std::net::Ipv4Addr;
use std::os::fd::OwnedFd;

use rustix::net::{
    self, AddressFamily, SendFlags, SocketFlags, SocketType,
    netlink::SocketAddrNetlink,
};
use tokio::io;
use tracing::debug;

// Netlink message types
const RTM_SETLINK: u16 = 19;
const RTM_NEWADDR: u16 = 20;
const RTM_NEWROUTE: u16 = 24;
const NLMSG_ERROR: u16 = 2;

// Netlink flags
const NLM_F_REQUEST: u16 = 1;
const NLM_F_ACK: u16 = 4;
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
            RTM_NEWADDR,
            NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE | NLM_F_EXCL,
            2,
            &ifaddr,
            &attrs,
        );
        nl_execute(&fd, &msg)?;
        debug!("Address {ip}/{prefix} added to ifindex={index}");
        Ok(())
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

        let attrs =
            [nla(RTA_GATEWAY, &gateway.octets()), nla(RTA_OIF, &index.to_ne_bytes())].concat();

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
