//! Links that come and go, as a cable is plugged in or pulled: the kernel sends no uevent for
//! them, but tells every change of an interface over netlink.

use rustix::net::{
    self, AddressFamily, Protocol, SocketFlags, SocketType, netlink::SocketAddrNetlink,
};
use std::{io, os::fd::OwnedFd};

use qdos::network::LinkState;

use crate::{
    netlink::{attr, attrs, messages},
    network::link::set_link,
};

const RTM_NEWLINK: u16 = 16;

/// Attributes of an interface, and what they can be.
const IFLA_OPERSTATE: u16 = 16;
const IF_OPER_UNKNOWN: u8 = 0;
const IF_OPER_DORMANT: u8 = 5;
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

/// The index of the interface that `message` tells of, and its state; none if the message is
/// another, such as of a radio that heard something.
pub fn parse(message: &[u8]) -> Option<(u32, LinkState)> {
    let (kind, message) = messages(message).next()?;
    // ifinfomsg: family(1) + pad(1) + type(2) + index(4) + flags(4) + change(4)
    let (about, rest) = message.split_first_chunk::<16>()?;
    let [_, _, _, _, a, b, c, d, ..] = *about;
    let (_, state) = attrs(rest).find(|(attr, _)| kind == RTM_NEWLINK && *attr == IFLA_OPERSTATE)?;
    let state = match *state.first()? {
        IF_OPER_UNKNOWN => LinkState::Unknown,
        IF_OPER_DORMANT => LinkState::Dormant,
        IF_OPER_UP => LinkState::Up,
        _ => LinkState::Down,
    };
    Some((u32::from_ne_bytes([a, b, c, d]), state))
}

/// From now on a link of the interface, once it has one, counts as dormant until
/// [`set_operational`]: as while who is there hasn't been proven.
pub async fn set_dormant(index: u32) -> io::Result<()> {
    set_link(index, None, &attr(IFLA_LINKMODE, &[IF_LINK_MODE_DORMANT])).await
}

/// Ends that for the link that the interface has. No failure if it has none, or none that the
/// kernel has marked as dormant yet: nothing changes then.
pub async fn set_operational(index: u32) -> io::Result<()> {
    set_link(index, None, &attr(IFLA_OPERSTATE, &[IF_OPER_UP])).await
}

/// Takes the interface down. With that go its connection, if it is a radio, and the IPv6
/// addresses that the kernel gave it, which would be another network's in the next one.
pub async fn set_down(index: u32) -> io::Result<()> {
    set_link(index, Some(false), &[]).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_is_read_from_the_kernels_message() {
        let message = |kind: u16, attrs: &[u8]| {
            let about = [&[0; 4][..], &7u32.to_ne_bytes(), &[0; 8]].concat();
            let len = 32 + attrs.len() as u32;
            [&len.to_ne_bytes()[..], &kind.to_ne_bytes(), &[0; 10], &about, attrs].concat()
        };
        let state = |state: u8| [attr(3, b"wlan0\0"), attr(IFLA_OPERSTATE, &[state])].concat();
        assert_eq!(parse(&message(RTM_NEWLINK, &state(6))), Some((7, LinkState::Up)));
        assert_eq!(parse(&message(RTM_NEWLINK, &state(5))), Some((7, LinkState::Dormant)));
        assert_eq!(parse(&message(RTM_NEWLINK, &state(3))), Some((7, LinkState::Down)));
        assert_eq!(parse(&message(RTM_NEWLINK, &state(0))), Some((7, LinkState::Unknown)));
        assert_eq!(parse(&message(RTM_NEWLINK + 1, &state(6))), None);
        assert_eq!(parse(&message(RTM_NEWLINK, &attr(3, b"wlan0\0"))), None);
        assert_eq!(parse(&message(RTM_NEWLINK, &state(6))[..20]), None);
    }
}
