//! Links that come and go, as a cable is plugged in or pulled: the kernel sends no uevent for
//! them, but tells every change of an interface over netlink.

use rustix::net::{self, AddressFamily, SocketFlags, SocketType, netlink::SocketAddrNetlink};
use std::{io, os::fd::OwnedFd};

const RTM_NEWLINK: u16 = 16;

/// The interface is up and has a link, as far as its driver can tell.
const IFF_RUNNING: u32 = 0x40;

/// The group that is told of every change of an interface, `RTMGRP_LINK`.
const LINK_GROUP: u32 = 1;

/// A socket that receives every change of an interface, for [`parse`] to read.
pub fn listen() -> io::Result<OwnedFd> {
    let flags = SocketFlags::NONBLOCK | SocketFlags::CLOEXEC;
    let socket = net::socket_with(AddressFamily::NETLINK, SocketType::RAW, flags, None)?;
    net::bind(&socket, &SocketAddrNetlink::new(0, LINK_GROUP))?;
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
