use std::mem::MaybeUninit;
use std::net::Ipv4Addr;
use std::os::fd::OwnedFd;
use std::time::Duration;

use dhcparse::dhcpv4::{Addr, DhcpOption, Encode, Encoder, Flags, Message, MessageType, OpCode};
use etherparse::{PacketBuilder, SlicedPacket, TransportSlice};
use rustix::net::addr::SocketAddrStorage;
use rustix::net::{
    self, AddressFamily, RecvFlags, SendFlags, SocketAddrAny, SocketFlags, SocketType,
    sockopt::Timeout,
};
use tokio::io;
use tracing::{debug, trace};

const PARAM_REQUEST_LIST: &[u8] = &[1, 3, 51]; // subnet, router, lease time

// ETH_P_IP (0x0800) in network byte order — used for AF_PACKET socket protocol
const ETH_P_IP_BE: u16 = 0x0800u16.to_be();

pub struct Lease {
    pub client_ip: Ipv4Addr,
    pub subnet_mask: Ipv4Addr,
    pub gateway: Option<Ipv4Addr>,
    pub lease_secs: u32,
}

/// Run a full DHCP handshake on the given interface, returns a lease.
pub async fn request_lease(iface: &str, mac: &[u8; 6], ifindex: u32) -> io::Result<Lease> {
    let iface = iface.to_owned();
    let mac = *mac;

    tokio::task::spawn_blocking(move || {
        let fd = bind_packet_socket(ifindex)?;
        let dest = sockaddr_ll_broadcast(ifindex);
        let xid = random_xid()?;

        // DISCOVER → OFFER
        let discover = build_dhcp(xid, &mac, &[DhcpOption::MessageType(MessageType::DISCOVER)])?;
        let offer = exchange(&fd, &wrap_udp(&discover), &dest, xid, MessageType::OFFER)?;
        let offered_ip = Ipv4Addr::from(*offer.yiaddr());
        let server_id = find_option(&offer, |o| match o {
            DhcpOption::ServerIdentifier(a) => Some(Ipv4Addr::from(*a)),
            _ => None,
        });
        debug!("DHCP offer on {iface}: {offered_ip} from {server_id:?}");

        // REQUEST → ACK
        let req_addr = Addr::from(offered_ip);
        let srv_addr = server_id.map(Addr::from);
        let mut opts: Vec<DhcpOption<'_>> = vec![
            DhcpOption::MessageType(MessageType::REQUEST),
            DhcpOption::RequestedIpAddress(&req_addr),
        ];
        if let Some(ref a) = srv_addr {
            opts.push(DhcpOption::ServerIdentifier(a));
        }
        let request = build_dhcp(xid, &mac, &opts)?;
        let ack = exchange(&fd, &wrap_udp(&request), &dest, xid, MessageType::ACK)?;
        let lease = parse_lease(&ack);
        debug!(
            "DHCP ack on {iface}: {} lease={}s",
            lease.client_ip, lease.lease_secs
        );

        Ok(lease)
    })
    .await
    .map_err(io::Error::other)?
}

fn build_dhcp(xid: u32, mac: &[u8; 6], options: &[DhcpOption<'_>]) -> io::Result<Vec<u8>> {
    let all_options = options
        .iter()
        .cloned()
        .chain([DhcpOption::ParameterRequestList(PARAM_REQUEST_LIST)]);
    let mut msg = Encoder
        .append_options(all_options)
        .encode_to_owned(&Message::default())
        .map_err(io::Error::other)?;
    msg.set_op(OpCode::BootRequest);
    msg.set_xid(xid);
    msg.set_flags(Flags::BROADCAST);
    msg.set_chaddr(mac).map_err(io::Error::other)?;
    Ok(msg.into_inner())
}

/// Wrap a DHCP payload in IP + UDP headers (0.0.0.0:68 → 255.255.255.255:67).
fn wrap_udp(payload: &[u8]) -> Vec<u8> {
    let builder = PacketBuilder::ipv4([0; 4], [255; 4], 64).udp(68, 67);
    let mut pkt = Vec::with_capacity(builder.size(payload.len()));
    builder.write(&mut pkt, payload).expect("write to Vec");
    pkt
}

/// Extract UDP payload from a raw IP packet.
fn unwrap_udp(data: &[u8]) -> Option<&[u8]> {
    match SlicedPacket::from_ip(data).ok()?.transport? {
        TransportSlice::Udp(udp) => Some(udp.payload()),
        _ => None,
    }
}

fn find_option<T>(
    msg: &Message<impl AsRef<[u8]>>,
    f: impl Fn(DhcpOption<'_>) -> Option<T>,
) -> Option<T> {
    msg.options()
        .ok()?
        .into_iter()
        .find_map(|opt| f(opt.ok()?.0))
}

fn parse_lease(msg: &Message<impl AsRef<[u8]>>) -> Lease {
    let mut subnet_mask = Ipv4Addr::new(255, 255, 255, 0);
    let mut gateway = None;
    let mut lease_secs = 0u32;

    if let Ok(options) = msg.options() {
        for opt in options {
            match opt {
                Ok((DhcpOption::SubnetMask(mask), _)) => subnet_mask = Ipv4Addr::from(*mask),
                Ok((DhcpOption::Router(addrs), _)) if !addrs.is_empty() => {
                    gateway = Some(Ipv4Addr::from(addrs[0]));
                }
                Ok((DhcpOption::AddressLeaseTime(secs), _)) => lease_secs = secs,
                _ => {}
            }
        }
    }

    Lease {
        client_ip: Ipv4Addr::from(*msg.yiaddr()),
        subnet_mask,
        gateway,
        lease_secs,
    }
}

// --- AF_PACKET socket plumbing ---

/// Create an AF_PACKET SOCK_DGRAM socket bound to the given interface.
/// SOCK_DGRAM means the kernel handles ethernet framing — we send/receive IP packets.
fn bind_packet_socket(ifindex: u32) -> io::Result<OwnedFd> {
    let protocol = net::Protocol::from_raw(core::num::NonZeroU32::new(ETH_P_IP_BE as u32).unwrap());
    let fd = net::socket_with(
        AddressFamily::PACKET,
        SocketType::DGRAM,
        SocketFlags::CLOEXEC,
        Some(protocol),
    )?;
    net::bind(&fd, &sockaddr_ll(ifindex, &[0; 6]))?;
    Ok(fd)
}

fn sockaddr_ll_broadcast(ifindex: u32) -> SocketAddrAny {
    sockaddr_ll(ifindex, &[0xff; 6])
}

/// Construct a sockaddr_ll as a SocketAddrAny.
///
/// sockaddr_ll layout (20 bytes):
///   family(2) protocol(2) ifindex(4) hatype(2) pkttype(1) halen(1) addr(8)
fn sockaddr_ll(ifindex: u32, dest_mac: &[u8; 6]) -> SocketAddrAny {
    let mut buf = [0u8; 20];
    buf[0..2].copy_from_slice(&17u16.to_ne_bytes()); // AF_PACKET
    buf[2..4].copy_from_slice(&ETH_P_IP_BE.to_ne_bytes());
    buf[4..8].copy_from_slice(&(ifindex as i32).to_ne_bytes());
    buf[8..10].copy_from_slice(&1u16.to_ne_bytes()); // ARPHRD_ETHER
    buf[11] = 6; // sll_halen
    buf[12..18].copy_from_slice(dest_mac);

    let mut storage = MaybeUninit::<SocketAddrStorage>::uninit();
    unsafe {
        core::ptr::copy_nonoverlapping(buf.as_ptr(), storage.as_mut_ptr().cast::<u8>(), buf.len());
        SocketAddrAny::new(storage, buf.len() as u32)
    }
}

// --- exchange loop ---

/// Send a packet and wait for a matching DHCP response (blocking, exponential backoff).
fn exchange(
    fd: &OwnedFd,
    pkt: &[u8],
    dest: &SocketAddrAny,
    xid: u32,
    expected: MessageType,
) -> io::Result<Message<Vec<u8>>> {
    let mut buf = vec![0u8; 1500];

    for attempt in 0..4u32 {
        net::sendto(fd, pkt, SendFlags::empty(), dest)?;
        net::sockopt::set_socket_timeout(
            fd,
            Timeout::Recv,
            Some(Duration::from_secs(1 << attempt)),
        )?;

        loop {
            let (_, n) = match net::recv(fd, &mut buf, RecvFlags::empty()) {
                Ok(r) => r,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e.into()),
            };
            let Some(payload) = unwrap_udp(&buf[..n]) else {
                trace!("DHCP: ignoring non-UDP packet");
                continue;
            };
            let Ok(msg) = Message::new(payload) else {
                trace!("DHCP: ignoring malformed packet");
                continue;
            };
            if msg.op() != Ok(OpCode::BootReply) || msg.xid() != xid {
                continue;
            }
            let is_match = find_option(&msg, |o| match o {
                DhcpOption::MessageType(t) if t == expected => Some(()),
                _ => None,
            });
            if is_match.is_some() {
                return Message::new(payload.to_vec()).map_err(io::Error::other);
            }
        }
        trace!("DHCP: timeout attempt {attempt}, retrying");
    }

    Err(io::Error::new(io::ErrorKind::TimedOut, "DHCP timeout"))
}

fn random_xid() -> io::Result<u32> {
    let mut buf = [0u8; 4];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut buf)?;
    Ok(u32::from_ne_bytes(buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: [u8; 6] = [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff];
    const XID: u32 = 0xDEAD_BEEF;

    /// Build a fake DHCP server response (OFFER or ACK).
    fn fake_reply(
        xid: u32,
        msg_type: MessageType,
        client_ip: [u8; 4],
        options: &[DhcpOption<'_>],
    ) -> Vec<u8> {
        let all_opts: Vec<_> = [DhcpOption::MessageType(msg_type)]
            .iter()
            .chain(options)
            .cloned()
            .collect();
        let mut msg = Encoder
            .append_options(all_opts)
            .encode_to_owned(&Message::default())
            .unwrap();
        msg.set_op(OpCode::BootReply);
        msg.set_xid(xid);
        *msg.yiaddr_mut() = Addr(client_ip);
        msg.into_inner()
    }

    #[test]
    fn build_discover_has_correct_fields() {
        let raw = build_dhcp(XID, &MAC, &[DhcpOption::MessageType(MessageType::DISCOVER)]).unwrap();
        let msg = Message::new(&raw[..]).unwrap();

        assert_eq!(msg.op(), Ok(OpCode::BootRequest));
        assert_eq!(msg.xid(), XID);
        assert_eq!(msg.chaddr().unwrap(), &MAC);

        let mt = find_option(&msg, |o| match o {
            DhcpOption::MessageType(t) => Some(t),
            _ => None,
        });
        assert_eq!(mt, Some(MessageType::DISCOVER));

        let prl = find_option(&msg, |o| match o {
            DhcpOption::ParameterRequestList(l) => Some(l.to_vec()),
            _ => None,
        });
        assert_eq!(prl.as_deref(), Some(PARAM_REQUEST_LIST));
    }

    #[test]
    fn build_request_includes_server_id() {
        let req_addr = Addr::from(Ipv4Addr::new(10, 0, 0, 50));
        let srv_addr = Addr::from(Ipv4Addr::new(10, 0, 0, 1));
        let raw = build_dhcp(
            XID,
            &MAC,
            &[
                DhcpOption::MessageType(MessageType::REQUEST),
                DhcpOption::RequestedIpAddress(&req_addr),
                DhcpOption::ServerIdentifier(&srv_addr),
            ],
        )
        .unwrap();
        let msg = Message::new(&raw[..]).unwrap();

        let requested = find_option(&msg, |o| match o {
            DhcpOption::RequestedIpAddress(a) => Some(Ipv4Addr::from(*a)),
            _ => None,
        });
        assert_eq!(requested, Some(Ipv4Addr::new(10, 0, 0, 50)));

        let server = find_option(&msg, |o| match o {
            DhcpOption::ServerIdentifier(a) => Some(Ipv4Addr::from(*a)),
            _ => None,
        });
        assert_eq!(server, Some(Ipv4Addr::new(10, 0, 0, 1)));
    }

    #[test]
    fn wrap_unwrap_udp_roundtrip() {
        let payload = b"hello dhcp";
        let wrapped = wrap_udp(payload);
        let recovered = unwrap_udp(&wrapped).expect("should unwrap");
        assert_eq!(recovered, payload);
    }

    #[test]
    fn unwrap_udp_rejects_garbage() {
        assert!(unwrap_udp(&[0, 1, 2, 3]).is_none());
        assert!(unwrap_udp(&[]).is_none());
    }

    #[test]
    fn parse_lease_extracts_all_fields() {
        let server = Addr([10, 0, 0, 1]);
        let raw = fake_reply(
            XID,
            MessageType::ACK,
            [10, 0, 0, 50],
            &[
                DhcpOption::ServerIdentifier(&server),
                DhcpOption::SubnetMask(&Addr([255, 255, 0, 0])),
                DhcpOption::Router(&[Addr([10, 0, 0, 1])]),
                DhcpOption::AddressLeaseTime(7200),
            ],
        );
        let msg = Message::new(&raw[..]).unwrap();
        let lease = parse_lease(&msg);

        assert_eq!(lease.client_ip, Ipv4Addr::new(10, 0, 0, 50));
        assert_eq!(lease.subnet_mask, Ipv4Addr::new(255, 255, 0, 0));
        assert_eq!(lease.gateway, Some(Ipv4Addr::new(10, 0, 0, 1)));
        assert_eq!(lease.lease_secs, 7200);
    }

    #[test]
    fn parse_lease_defaults_without_options() {
        let raw = fake_reply(XID, MessageType::ACK, [192, 168, 1, 10], &[]);
        let msg = Message::new(&raw[..]).unwrap();
        let lease = parse_lease(&msg);

        assert_eq!(lease.client_ip, Ipv4Addr::new(192, 168, 1, 10));
        assert_eq!(lease.subnet_mask, Ipv4Addr::new(255, 255, 255, 0));
        assert_eq!(lease.gateway, None);
        assert_eq!(lease.lease_secs, 0);
    }

    #[test]
    fn find_option_returns_none_when_absent() {
        let raw = fake_reply(XID, MessageType::OFFER, [10, 0, 0, 1], &[]);
        let msg = Message::new(&raw[..]).unwrap();
        let router = find_option(&msg, |o| match o {
            DhcpOption::Router(addrs) if !addrs.is_empty() => Some(Ipv4Addr::from(addrs[0])),
            _ => None,
        });
        assert_eq!(router, None);
    }

    #[test]
    fn sockaddr_ll_layout() {
        let addr = sockaddr_ll(42, &[0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]);

        assert_eq!(addr.address_family(), AddressFamily::PACKET);
        assert_eq!(addr.addr_len(), 20);

        let bytes: &[u8] = unsafe { core::slice::from_raw_parts(addr.as_ptr().cast::<u8>(), 20) };
        // protocol = ETH_P_IP big-endian
        assert_eq!(u16::from_ne_bytes([bytes[2], bytes[3]]), ETH_P_IP_BE);
        // ifindex = 42
        assert_eq!(
            i32::from_ne_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            42
        );
        // hatype = ARPHRD_ETHER (1)
        assert_eq!(u16::from_ne_bytes([bytes[8], bytes[9]]), 1);
        // halen = 6
        assert_eq!(bytes[11], 6);
        // addr = MAC
        assert_eq!(&bytes[12..18], &[0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]);
    }

    #[test]
    fn wrap_udp_produces_valid_ip_packet() {
        let payload = vec![0u8; 300]; // DHCP-sized payload
        let pkt = wrap_udp(&payload);
        let parsed = SlicedPacket::from_ip(&pkt).expect("valid IP packet");

        // Check IP header
        let net = parsed.net.expect("has IP layer");
        match net {
            etherparse::NetSlice::Ipv4(ipv4) => {
                assert_eq!(ipv4.header().source(), [0, 0, 0, 0]);
                assert_eq!(ipv4.header().destination(), [255, 255, 255, 255]);
                assert_eq!(ipv4.header().ttl(), 64);
            }
            _ => panic!("expected IPv4"),
        }

        // Check UDP header
        match parsed.transport.expect("has transport") {
            TransportSlice::Udp(udp) => {
                assert_eq!(udp.source_port(), 68);
                assert_eq!(udp.destination_port(), 67);
                assert_eq!(udp.payload().len(), 300);
            }
            _ => panic!("expected UDP"),
        }
    }
}
