//! Sockets for the packets of one interface, below IP.

use std::{io, mem::MaybeUninit, num::NonZeroU32, os::fd::OwnedFd};

use rustix::net::{
    self, AddressFamily, Protocol, SocketAddrAny, SocketFlags, SocketType, addr::SocketAddrStorage,
};

/// A socket for the packets of `kind`, an ethertype, on the interface `index`: with their Ethernet header if it
/// is `RAW`, or without, if it is `DGRAM`.
pub fn bind(socket: SocketType, kind: u16, index: u32) -> io::Result<OwnedFd> {
    let protocol = NonZeroU32::new(kind.to_be().into()).map(Protocol::from_raw);
    let fd = net::socket_with(AddressFamily::PACKET, socket, SocketFlags::CLOEXEC | SocketFlags::NONBLOCK, protocol)?;
    net::bind(&fd, &address(kind, index, &[0; 6]))?;
    Ok(fd)
}

/// The address `mac` on the interface `index`, for packets of `kind`: a `sockaddr_ll`.
pub fn address(kind: u16, index: u32, mac: &[u8; 6]) -> SocketAddrAny {
    // family(2) + protocol(2) + ifindex(4) + hatype(2) + pkttype(1) + halen(1) + addr(8)
    let mut buf = [0u8; 20];
    buf[0..2].copy_from_slice(&17u16.to_ne_bytes()); // AF_PACKET
    buf[2..4].copy_from_slice(&kind.to_be_bytes());
    buf[4..8].copy_from_slice(&(index as i32).to_ne_bytes());
    buf[8..10].copy_from_slice(&1u16.to_ne_bytes()); // ARPHRD_ETHER
    buf[11] = 6; // sll_halen
    buf[12..18].copy_from_slice(mac);

    let mut storage = MaybeUninit::<SocketAddrStorage>::uninit();
    // SAFETY: the storage is longer than `buf`, whose bytes are those of an address.
    unsafe {
        core::ptr::copy_nonoverlapping(buf.as_ptr(), storage.as_mut_ptr().cast::<u8>(), buf.len());
        SocketAddrAny::new(storage, buf.len() as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_laid_out_as_the_kernel_reads_it() {
        const MAC: [u8; 6] = [2, 0, 0, 0, 0, 1];
        let addr = address(0x888e, 42, &MAC);
        assert_eq!((addr.address_family(), addr.addr_len()), (AddressFamily::PACKET, 20));
        // SAFETY: it is as long as it says.
        let bytes: &[u8] = unsafe { core::slice::from_raw_parts(addr.as_ptr().cast::<u8>(), 20) };
        let (family, index, ether) = (17u16.to_ne_bytes(), 42i32.to_ne_bytes(), 1u16.to_ne_bytes());
        let expected = [&family[..], &[0x88, 0x8e], &index, &ether, &[0, 6], &MAC].concat();
        assert_eq!(bytes[..18], expected);
    }
}
