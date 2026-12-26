//! Links that come and go, as a cable is plugged in or pulled: the kernel sends no uevent for
//! them, but tells every change of an interface over netlink.

use rustix::net::{
    self, AddressFamily, Protocol, SocketFlags, SocketType, netlink::SocketAddrNetlink,
};
use std::{io, os::fd::OwnedFd};

use crate::{netlink::attr, network::link::set_link};

const RTM_NEWLINK: u16 = 16;

/// The interface is up and has a link, as far as its driver can tell.
const IFF_RUNNING: u32 = 0x40;

/// Attributes of an interface, and what they can be.
const IFLA_OPERSTATE: u16 = 16;
const IF_OPER_UP: u8 = 6;
const IFLA_LINKMODE: u16 = 17;
const IF_LINK_MODE_DORMANT: u8 = 1;

/// The group that is told of every change of an interface, `RTNLGRP_LINK`.
pub const GROUP: u32 = 1;

/// A socket that receives what the kernel tells `group` of `protocol`, or of links and routes.
pub fn listen(protocol: Option<Protocol>, group: u32) -> io::Result<OwnedFd> {
    // They are asked for by a bit each, of which there are 32.
    let groups = group.checked_sub(1).and_then(|n| 1u32.checked_shl(n));
    let groups = groups.ok_or_else(|| io::Error::other(format!("netlink's group {group} is not in 1..=32")))?;
    let flags = SocketFlags::NONBLOCK | SocketFlags::CLOEXEC;
    let socket = net::socket_with(AddressFamily::NETLINK, SocketType::RAW, flags, protocol)?;
    net::bind(&socket, &SocketAddrNetlink::new(0, groups))?;
    Ok(socket)
}

/// The index of the interface that `message` tells of, and whether that has a link; none if
/// the message is another.
pub fn parse(message: &[u8]) -> Option<(u32, bool)> {
    // nlmsghdr: len(4) + type(2) + flags(2) + seq(4) + pid(4) = 16 bytes, then
    // ifinfomsg: family(1) + pad(1) + type(2) + index(4) + flags(4) + change(4)
    let word = |at: usize| Some(u32::from_ne_bytes(*message.get(at..)?.first_chunk()?));
    let kind = u16::from_ne_bytes(*message.get(4..)?.first_chunk()?);
    (kind == RTM_NEWLINK).then_some((word(20)?, word(24)? & IFF_RUNNING != 0))
}

/// From now on a link of the interface, once it has one, counts as dormant until
/// [`set_operational`]: as while who is there hasn't been proven.
pub async fn set_dormant(index: u32) -> io::Result<()> {
    set_link(index, 0, &attr(IFLA_LINKMODE, &[IF_LINK_MODE_DORMANT])).await
}

/// Ends that for the link that the interface has. No failure if it has none, or none that the
/// kernel has marked as dormant yet: nothing changes then.
pub async fn set_operational(index: u32) -> io::Result<()> {
    set_link(index, 0, &attr(IFLA_OPERSTATE, &[IF_OPER_UP])).await
}

#[cfg(test)]
mod tests {
    use super::{IFF_RUNNING, RTM_NEWLINK, parse};

    #[test]
    fn a_link_is_read_from_the_kernels_message() {
        let message = |kind: u16, flags: u32| {
            let mut message = [0; 32];
            message[4..6].copy_from_slice(&kind.to_ne_bytes());
            message[20..24].copy_from_slice(&7u32.to_ne_bytes());
            message[24..28].copy_from_slice(&flags.to_ne_bytes());
            message
        };
        assert_eq!(parse(&message(RTM_NEWLINK, IFF_RUNNING | 1)), Some((7, true)));
        assert_eq!(parse(&message(RTM_NEWLINK, 1)), Some((7, false)));
        assert_eq!(parse(&message(RTM_NEWLINK + 1, IFF_RUNNING)), None);
        assert_eq!(parse(&message(RTM_NEWLINK, IFF_RUNNING)[..27]), None);
    }
}
