use std::mem::MaybeUninit;
use std::net::Ipv4Addr;
use std::os::fd::OwnedFd;
use std::time::Duration;

use etherparse::{IpNumber, Ipv4Slice, PacketBuilder, UdpSlice};
use rustix::net::addr::SocketAddrStorage;
use rustix::net::{
    self, AddressFamily, RecvFlags, SendFlags, SocketAddrAny, SocketFlags, SocketType,
};
use tokio::io::{self, Interest, unix::AsyncFd};
use tokio::time::timeout;
use tracing::{debug, trace};

// ETH_P_IP (0x0800) in network byte order — used for AF_PACKET socket protocol
const ETH_P_IP_BE: u16 = 0x0800u16.to_be();

const SERVER_PORT: u16 = 67;
const CLIENT_PORT: u16 = 68;

/// Fixed BOOTP header (RFC 2131 §2), before the magic cookie and options.
const BOOTP_LEN: usize = 236;
const MAGIC_COOKIE: [u8; 4] = [99, 130, 83, 99];
const BOOTREQUEST: u8 = 1;
const BOOTREPLY: u8 = 2;
const HTYPE_ETHER: u8 = 1;
const FLAG_BROADCAST: u16 = 0x8000;

// Message types (option 53, RFC 2132 §9.6)
const DHCPDISCOVER: u8 = 1;
const DHCPOFFER: u8 = 2;
const DHCPREQUEST: u8 = 3;
const DHCPACK: u8 = 5;
const DHCPNAK: u8 = 6;

// Option tags (RFC 2132)
const OPT_PAD: u8 = 0;
const OPT_SUBNET_MASK: u8 = 1;
const OPT_ROUTER: u8 = 3;
const OPT_REQUESTED_IP: u8 = 50;
const OPT_LEASE_TIME: u8 = 51;
const OPT_MESSAGE_TYPE: u8 = 53;
const OPT_SERVER_ID: u8 = 54;
const OPT_PARAM_REQUEST: u8 = 55;
const OPT_END: u8 = 255;

const PARAM_REQUEST_LIST: [u8; 3] = [OPT_SUBNET_MASK, OPT_ROUTER, OPT_LEASE_TIME];

pub struct Lease {
    pub client_ip: Ipv4Addr,
    pub subnet_mask: Ipv4Addr,
    pub gateway: Option<Ipv4Addr>,
    pub lease_secs: u32,
}

/// The fields we use from an OFFER, ACK or NAK.
#[derive(Debug, PartialEq)]
struct Reply {
    msg_type: u8,
    yiaddr: Ipv4Addr,
    server_id: Option<Ipv4Addr>,
    subnet_mask: Option<Ipv4Addr>,
    router: Option<Ipv4Addr>,
    lease_secs: Option<u32>,
}

/// Run a full DHCP handshake on the given interface, returns a lease.
pub async fn request_lease(iface: &str, mac: &[u8; 6], ifindex: u32) -> io::Result<Lease> {
    let fd = AsyncFd::new(bind_packet_socket(ifindex)?)?;
    let dest = sockaddr_ll_broadcast(ifindex);
    let xid = random_xid()?;

    // DISCOVER → OFFER
    let discover = build_dhcp(xid, mac, DHCPDISCOVER, &[]);
    let offer = exchange(&fd, &wrap_udp(&discover), &dest, xid, mac, DHCPOFFER).await?;
    debug!(
        "DHCP offer on {iface}: {} from {:?}",
        offer.yiaddr, offer.server_id
    );

    // REQUEST → ACK
    let mut addrs = vec![(OPT_REQUESTED_IP, offer.yiaddr)];
    addrs.extend(offer.server_id.map(|id| (OPT_SERVER_ID, id)));
    let request = build_dhcp(xid, mac, DHCPREQUEST, &addrs);
    let ack = exchange(&fd, &wrap_udp(&request), &dest, xid, mac, DHCPACK).await?;
    let lease = granted_lease(&ack)?;
    debug!(
        "DHCP ack on {iface}: {} lease={}s",
        lease.client_ip, lease.lease_secs
    );

    Ok(lease)
}

/// A BOOTREQUEST with message type `msg_type`, the given address options and
/// our parameter request list.
fn build_dhcp(xid: u32, mac: &[u8; 6], msg_type: u8, addrs: &[(u8, Ipv4Addr)]) -> Vec<u8> {
    let mut msg = vec![0; BOOTP_LEN];
    msg[..4].copy_from_slice(&[BOOTREQUEST, HTYPE_ETHER, 6, 0]); // op htype hlen hops
    msg[4..8].copy_from_slice(&xid.to_be_bytes());
    msg[10..12].copy_from_slice(&FLAG_BROADCAST.to_be_bytes());
    msg[28..34].copy_from_slice(mac);
    msg.extend(MAGIC_COOKIE);
    msg.extend([OPT_MESSAGE_TYPE, 1, msg_type]);
    for &(tag, addr) in addrs {
        msg.extend([tag, 4]);
        msg.extend(addr.octets());
    }
    msg.extend([OPT_PARAM_REQUEST, 3]);
    msg.extend(PARAM_REQUEST_LIST);
    msg.push(OPT_END);
    msg
}

/// Parse a BOOTREPLY to our transaction `xid` and hardware address `mac`.
/// Returns `None` for anything else, for truncated packets and for options we
/// use with a malformed length.
fn parse_reply(data: &[u8], xid: u32, mac: &[u8; 6]) -> Option<Reply> {
    let (&[op, htype, hlen, _hops], rest) = data.split_first_chunk()?;
    let (rx_xid, rest) = rest.split_first_chunk::<4>()?;
    let (_secs_flags_ciaddr, rest) = rest.split_first_chunk::<8>()?;
    let (&yiaddr, rest) = rest.split_first_chunk::<4>()?;
    let (_siaddr_giaddr, rest) = rest.split_first_chunk::<8>()?;
    let (chaddr, rest) = rest.split_first_chunk::<16>()?;
    let (_sname_file, rest) = rest.split_first_chunk::<192>()?;
    let (cookie, mut options) = rest.split_first_chunk::<4>()?;
    if op != BOOTREPLY
        || htype != HTYPE_ETHER
        || hlen != 6
        || u32::from_be_bytes(*rx_xid) != xid
        || !chaddr.starts_with(mac)
        || *cookie != MAGIC_COOKIE
    {
        return None;
    }

    let mut reply = Reply {
        msg_type: 0,
        yiaddr: yiaddr.into(),
        server_id: None,
        subnet_mask: None,
        router: None,
        lease_secs: None,
    };
    loop {
        let (&tag, rest) = options.split_first()?;
        match tag {
            OPT_PAD => {
                options = rest;
                continue;
            }
            OPT_END => break,
            _ => {}
        }
        let (&len, rest) = rest.split_first()?;
        let (body, rest) = rest.split_at_checked(len.into())?;
        options = rest;
        match tag {
            OPT_MESSAGE_TYPE => {
                let &[msg_type] = body else { return None };
                reply.msg_type = msg_type;
            }
            OPT_SUBNET_MASK => reply.subnet_mask = Some(addr(body)?),
            OPT_SERVER_ID => reply.server_id = Some(addr(body)?),
            OPT_LEASE_TIME => reply.lease_secs = Some(u32::from_be_bytes(body.try_into().ok()?)),
            OPT_ROUTER => {
                let ([first, ..], []) = body.as_chunks::<4>() else {
                    return None;
                };
                reply.router = Some(Ipv4Addr::from(*first));
            }
            _ => {}
        }
    }
    // Message types start at 1: a reply without one is BOOTP, not DHCP.
    (reply.msg_type != 0).then_some(reply)
}

fn addr(body: &[u8]) -> Option<Ipv4Addr> {
    <[u8; 4]>::try_from(body).ok().map(Ipv4Addr::from)
}

/// The lease an ACK grants, if its address and mask are usable.
fn granted_lease(ack: &Reply) -> io::Result<Lease> {
    let invalid = |what| io::Error::new(io::ErrorKind::InvalidData, what);
    let ip = ack.yiaddr;
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() || ip.is_broadcast() {
        return Err(invalid(format!("unusable DHCP address {ip}")));
    }
    let subnet_mask = ack.subnet_mask.unwrap_or(Ipv4Addr::new(255, 255, 255, 0));
    let mask = u32::from(subnet_mask);
    if mask.leading_ones() + mask.trailing_zeros() != 32 {
        return Err(invalid(format!("non-contiguous DHCP mask {subnet_mask}")));
    }
    Ok(Lease {
        client_ip: ip,
        subnet_mask,
        gateway: ack.router,
        lease_secs: ack.lease_secs.unwrap_or(0),
    })
}

/// Wrap a DHCP payload in IP + UDP headers (0.0.0.0:68 → 255.255.255.255:67).
fn wrap_udp(payload: &[u8]) -> Vec<u8> {
    let builder = PacketBuilder::ipv4([0; 4], [255; 4], 64).udp(CLIENT_PORT, SERVER_PORT);
    let mut pkt = Vec::with_capacity(builder.size(payload.len()));
    builder.write(&mut pkt, payload).expect("write to Vec");
    pkt
}

/// Extract the payload of an unfragmented IPv4 UDP datagram from the server
/// port to the client port.
fn unwrap_udp(data: &[u8]) -> Option<&[u8]> {
    let ip = Ipv4Slice::from_slice(data).ok()?;
    if ip.is_payload_fragmented() || ip.payload_ip_number() != IpNumber::UDP {
        return None;
    }
    let udp = UdpSlice::from_slice(ip.payload().payload).ok()?;
    (udp.source_port() == SERVER_PORT && udp.destination_port() == CLIENT_PORT)
        .then(|| udp.payload())
}

// --- AF_PACKET socket plumbing ---

/// Create an AF_PACKET SOCK_DGRAM socket bound to the given interface.
/// SOCK_DGRAM means the kernel handles ethernet framing — we send/receive IP packets.
fn bind_packet_socket(ifindex: u32) -> io::Result<OwnedFd> {
    let protocol = net::Protocol::from_raw(core::num::NonZeroU32::new(ETH_P_IP_BE as u32).unwrap());
    let fd = net::socket_with(
        AddressFamily::PACKET,
        SocketType::DGRAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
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

/// Send a packet and wait for a matching DHCP response (exponential backoff).
async fn exchange(
    fd: &AsyncFd<OwnedFd>,
    pkt: &[u8],
    dest: &SocketAddrAny,
    xid: u32,
    mac: &[u8; 6],
    expected: u8,
) -> io::Result<Reply> {
    for attempt in 0..4u32 {
        net::sendto(fd, pkt, SendFlags::empty(), dest)?;
        match timeout(
            Duration::from_secs(1 << attempt),
            receive(fd, xid, mac, expected),
        )
        .await
        {
            Ok(reply) => return reply,
            Err(_) => trace!("DHCP: timeout attempt {attempt}, retrying"),
        }
    }

    Err(io::Error::new(io::ErrorKind::TimedOut, "DHCP timeout"))
}

/// Wait for the DHCP reply of type `expected` to transaction `xid`. A NAK
/// while waiting for an ACK is an error.
async fn receive(
    fd: &AsyncFd<OwnedFd>,
    xid: u32,
    mac: &[u8; 6],
    expected: u8,
) -> io::Result<Reply> {
    let mut buf = vec![0u8; 1500];
    loop {
        let (n, _) = fd
            .async_io(Interest::READABLE, |fd| {
                net::recv(fd, &mut buf, RecvFlags::empty()).map_err(io::Error::from)
            })
            .await?;
        let Some(payload) = buf.get(..n).and_then(unwrap_udp) else {
            trace!("DHCP: ignoring packet not from a DHCP server");
            continue;
        };
        let Some(reply) = parse_reply(payload, xid, mac) else {
            trace!("DHCP: ignoring malformed or foreign reply");
            continue;
        };
        match reply.msg_type {
            t if t == expected => return Ok(reply),
            DHCPNAK if expected == DHCPACK => return Err(io::Error::other("DHCP NAK")),
            _ => {}
        }
    }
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

    /// Server id 10.0.0.1, mask /16, routers 10.0.0.1 and 10.0.0.2, lease 7200s.
    const ACK_OPTIONS: &[u8] =
        &[54, 4, 10, 0, 0, 1, 1, 4, 255, 255, 0, 0, 3, 8, 10, 0, 0, 1, 10, 0, 0, 2, 51, 4, 0, 0, 0x1c, 0x20];

    /// A BOOTREPLY to `XID` for `MAC`, offering 10.0.0.50, with `options`
    /// between the cookie and the end option.
    fn reply_with(options: &[u8]) -> Vec<u8> {
        let mut msg = vec![0; BOOTP_LEN];
        msg[..8].copy_from_slice(&[BOOTREPLY, HTYPE_ETHER, 6, 0, 0xde, 0xad, 0xbe, 0xef]);
        msg[16..20].copy_from_slice(&[10, 0, 0, 50]);
        msg[28..34].copy_from_slice(&MAC);
        [msg, MAGIC_COOKIE.to_vec(), options.to_vec(), vec![OPT_END]].concat()
    }

    fn reply(msg_type: u8, options: &[u8]) -> Vec<u8> {
        reply_with(&[&[OPT_MESSAGE_TYPE, 1, msg_type], options].concat())
    }

    /// `payload` as a server would send it, from 10.0.0.1 to the broadcast address.
    fn from_server(payload: &[u8], src_port: u16, dst_port: u16) -> Vec<u8> {
        let builder = PacketBuilder::ipv4([10, 0, 0, 1], [255; 4], 64).udp(src_port, dst_port);
        let mut pkt = Vec::with_capacity(builder.size(payload.len()));
        builder.write(&mut pkt, payload).unwrap();
        pkt
    }

    /// `pkt` from `from_server` with a 12-byte IP authentication header
    /// between the IPv4 and UDP headers.
    fn with_auth_header(pkt: &[u8]) -> Vec<u8> {
        let (ip, udp) = pkt.split_at(20);
        let mut out = ip.to_vec();
        out[9] = 51;
        let total_len = u16::from_be_bytes([out[2], out[3]]) + 12;
        out[2..4].copy_from_slice(&total_len.to_be_bytes());
        [out, vec![17, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1], udp.to_vec()].concat()
    }

    fn parse(data: &[u8]) -> Option<Reply> {
        parse_reply(data, XID, &MAC)
    }

    #[test]
    fn the_discover_and_the_request_are_broadcast_bootrequests() {
        let header = |msg_type, options: &[u8]| {
            let mut msg = vec![0; BOOTP_LEN];
            msg[..12].copy_from_slice(&[1, 1, 6, 0, 0xde, 0xad, 0xbe, 0xef, 0, 0, 0x80, 0]);
            msg[28..34].copy_from_slice(&MAC);
            [msg, vec![99, 130, 83, 99, 53, 1, msg_type], options.to_vec(), vec![55, 3, 1, 3, 51, 255]].concat()
        };
        assert_eq!(build_dhcp(XID, &MAC, DHCPDISCOVER, &[]), header(1, &[]));
        let requested = (OPT_REQUESTED_IP, Ipv4Addr::new(10, 0, 0, 50));
        let server = (OPT_SERVER_ID, Ipv4Addr::new(10, 0, 0, 1));
        let request = build_dhcp(XID, &MAC, DHCPREQUEST, &[requested, server]);
        assert_eq!(request, header(3, &[50, 4, 10, 0, 0, 50, 54, 4, 10, 0, 0, 1]));
        assert_eq!(build_dhcp(XID, &MAC, DHCPREQUEST, &[requested]), header(3, &[50, 4, 10, 0, 0, 50]));
    }

    /// An option absent leaves the default: a /24 mask, no gateway, no lease time.
    #[test]
    fn a_reply_gives_its_fields_and_the_lease() {
        let ack = parse(&reply(DHCPACK, ACK_OPTIONS)).unwrap();
        let (server, mask) = (Some(Ipv4Addr::new(10, 0, 0, 1)), Some(Ipv4Addr::new(255, 255, 0, 0)));
        let yiaddr = Ipv4Addr::new(10, 0, 0, 50);
        let (msg_type, lease_secs) = (DHCPACK, Some(7200));
        assert_eq!(ack, Reply { msg_type, yiaddr, server_id: server, subnet_mask: mask, router: server, lease_secs });
        let lease = granted_lease(&ack).unwrap();
        let got = (lease.client_ip, Some(lease.subnet_mask), lease.gateway, Some(lease.lease_secs));
        assert_eq!(got, (yiaddr, mask, server, lease_secs));

        let offer = parse(&reply(DHCPOFFER, &[])).unwrap();
        assert_eq!((offer.msg_type, offer.yiaddr, offer.server_id), (DHCPOFFER, yiaddr, None));
        let lease = granted_lease(&offer).unwrap();
        assert_eq!((lease.subnet_mask, lease.gateway, lease.lease_secs), (Ipv4Addr::new(255, 255, 255, 0), None, 0));
    }

    #[test]
    fn padding_unknown_options_and_whatever_follows_the_end_are_skipped() {
        let options = [0, 0, 12, 3, b'q', b'd', b'x', 52, 1, 3, 0, 1, 4, 255, 0, 0, 0];
        assert_eq!(parse(&reply(DHCPACK, &options)).unwrap().subnet_mask, Some(Ipv4Addr::new(255, 0, 0, 0)));
        let raw = [reply_with(&[53, 1, DHCPACK]), vec![1, 2]].concat();
        assert_eq!(parse(&raw).unwrap().subnet_mask, None);
    }

    #[test]
    fn a_reply_to_another_client_or_not_dhcp_is_refused() {
        let good = reply(DHCPACK, ACK_OPTIONS);
        assert!(parse(&good).is_some());
        let cases: &[(&str, usize, u8)] = &[
            ("op", 0, BOOTREQUEST),
            ("htype", 1, 6),
            ("hlen", 2, 16),
            ("xid", 7, 0xee),
            ("chaddr", 28, 0xab),
            ("chaddr", 33, 0),
            ("cookie", 236, 98),
            ("cookie", 239, 0),
        ];
        for &(field, at, value) in cases {
            let mut bad = good.clone();
            bad[at] = value;
            assert_eq!(parse(&bad), None, "{field} at {at}");
        }
        assert_eq!(parse_reply(&good, XID ^ 1, &MAC), None);
        assert_eq!(parse_reply(&good, XID, &[0; 6]), None);
        // A BOOTP reply without a message type is not DHCP.
        assert_eq!(parse(&reply_with(&[])), None);
    }

    #[test]
    fn every_prefix_of_a_reply_is_refused() {
        let full = reply(DHCPACK, ACK_OPTIONS);
        for n in 0..full.len() {
            assert_eq!(parse(&full[..n]), None, "prefix of {n} bytes");
        }
        let pkt = from_server(&full, 67, 68);
        for n in 0..pkt.len() {
            assert_eq!(unwrap_udp(&pkt[..n]), None, "prefix of {n} bytes");
        }
        assert_eq!(unwrap_udp(&pkt), Some(&full[..]));
    }

    #[test]
    fn an_option_the_client_uses_must_have_its_length() {
        for tag in [OPT_SUBNET_MASK, OPT_ROUTER, OPT_LEASE_TIME, OPT_MESSAGE_TYPE, OPT_SERVER_ID] {
            for len in 0..=255u8 {
                let valid = match tag {
                    OPT_ROUTER => len > 0 && len % 4 == 0,
                    OPT_MESSAGE_TYPE => len == 1,
                    _ => len == 4,
                };
                let mut options = if tag == OPT_MESSAGE_TYPE { vec![] } else { vec![OPT_MESSAGE_TYPE, 1, DHCPACK] };
                options.extend([tag, len]);
                options.resize(options.len() + usize::from(len), DHCPACK);
                // The body as declared; one byte short (the end option is
                // swallowed, leaving the option truncated); one byte long (a pad).
                assert_eq!(parse(&reply_with(&options)).is_some(), valid, "tag {tag} len {len}");
                if len > 0 {
                    assert_eq!(parse(&reply_with(&options[..options.len() - 1])), None, "tag {tag} len {len} short");
                }
                options.push(OPT_PAD);
                assert_eq!(parse(&reply_with(&options)).is_some(), valid, "tag {tag} len {len} long");
            }
        }
    }

    #[test]
    fn a_lease_of_an_unusable_address_or_mask_is_refused() {
        let ack = parse(&reply(DHCPACK, &[])).unwrap();
        for ip in ["0.0.0.0", "127.0.0.1", "224.0.0.1", "255.255.255.255"] {
            assert!(granted_lease(&Reply { yiaddr: ip.parse().unwrap(), ..ack }).is_err(), "{ip}");
        }
        for (mask, ok) in [("255.0.255.0", false), ("0.255.255.255", false), ("255.255.255.255", true)] {
            let ack = Reply { subnet_mask: Some(mask.parse().unwrap()), ..ack };
            assert_eq!(granted_lease(&ack).is_ok(), ok, "{mask}");
        }
    }

    /// Only an unfragmented UDP datagram from the server's port to the client's,
    /// behind an authentication header or not.
    #[test]
    fn only_a_datagram_from_the_server_port_is_unwrapped() {
        let payload = &b"hello dhcp"[..];
        let pkt = from_server(payload, 67, 68);
        let (mut more_fragments, mut offset) = (pkt.clone(), pkt.clone());
        more_fragments[6] |= 0x20;
        offset[7] = 1;
        assert_eq!(unwrap_udp(&pkt), Some(payload));
        assert_eq!(unwrap_udp(&with_auth_header(&pkt)), Some(payload));
        let refused = [
            from_server(payload, 68, 67),
            from_server(payload, 67, 67),
            from_server(payload, 1067, 68),
            wrap_udp(payload),
            more_fragments,
            offset,
            vec![0, 1, 2, 3],
            vec![],
        ];
        for (i, pkt) in refused.iter().enumerate() {
            assert_eq!(unwrap_udp(pkt), None, "case {i}");
        }
    }

    #[tokio::test]
    async fn receive_skips_other_packets_and_stops_at_nak() {
        let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
        let (rx, tx) = net::socketpair(AddressFamily::UNIX, SocketType::DGRAM, flags, None).unwrap();
        let rx = AsyncFd::new(rx).unwrap();
        let send = |pkt: &[u8]| _ = net::send(&tx, pkt, SendFlags::empty()).unwrap();

        // A NAK only counts while waiting for the ACK.
        send(&from_server(&reply(DHCPNAK, &[]), 67, 68));
        send(&[1, 2, 3]);
        send(&from_server(&reply(DHCPOFFER, ACK_OPTIONS), 67, 67));
        send(&from_server(&reply(DHCPOFFER, &ACK_OPTIONS[..6]), 67, 68));
        let offer = receive(&rx, XID, &MAC, DHCPOFFER).await.unwrap();
        assert_eq!((offer.server_id, offer.subnet_mask), (Some(Ipv4Addr::new(10, 0, 0, 1)), None));

        send(&from_server(&reply(DHCPOFFER, &[]), 67, 68));
        send(&from_server(&reply(DHCPNAK, &[]), 67, 68));
        send(&from_server(&reply(DHCPACK, &[]), 67, 68));
        assert_eq!(receive(&rx, XID, &MAC, DHCPACK).await.unwrap_err().to_string(), "DHCP NAK");
        assert_eq!(receive(&rx, XID, &MAC, DHCPACK).await.unwrap().msg_type, DHCPACK);
    }

    /// Mutates valid replies, either the whole IP packet (with or without an
    /// authentication header) or the DHCP payload before wrapping it, and
    /// feeds them through the receive path.
    #[test]
    fn fuzz_receive_path() {
        let payloads = [reply(DHCPOFFER, &ACK_OPTIONS[..6]), reply(DHCPACK, ACK_OPTIONS), reply(DHCPNAK, &[])];
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move |bound: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % bound as u64) as usize
        };
        let (mut reached, mut parsed) = (0, 0);
        const ITERATIONS: usize = 250_000;
        for i in 0..ITERATIONS {
            let payload = &payloads[next(payloads.len())];
            let raw = i % 2 == 0;
            let mut data = match raw {
                true if next(4) == 0 => with_auth_header(&from_server(payload, 67, 68)),
                true => from_server(payload, 67, 68),
                false => payload.clone(),
            };
            for _ in 0..1 + next(4) {
                let at = next(data.len() + 1);
                match next(5) {
                    0 if at < data.len() => data[at] ^= 1 << next(8),
                    1 if at < data.len() => data[at] = next(256) as u8,
                    2 => data.insert(at, next(256) as u8),
                    3 if at < data.len() => _ = data.remove(at),
                    4 => data.truncate(at),
                    _ => {}
                }
            }
            if !raw {
                data = from_server(&data, 67, 68);
            }
            if let Some(payload) = unwrap_udp(&data) {
                reached += 1;
                if let Some(reply) = parse(payload) {
                    parsed += 1;
                    _ = granted_lease(&reply);
                }
            }
        }
        assert!(reached > ITERATIONS / 3, "{reached} reached the parser");
        assert!(parsed > ITERATIONS / 20, "{parsed} parsed");
    }

    /// family, protocol, ifindex, hatype, pkttype, halen and the address.
    #[test]
    fn a_sockaddr_ll_is_laid_out_as_the_kernel_reads_it() {
        let addr = sockaddr_ll(42, &MAC);
        assert_eq!((addr.address_family(), addr.addr_len()), (AddressFamily::PACKET, 20));
        let bytes: &[u8] = unsafe { core::slice::from_raw_parts(addr.as_ptr().cast::<u8>(), 20) };
        let (family, ifindex, ether) = (17u16.to_ne_bytes(), 42i32.to_ne_bytes(), 1u16.to_ne_bytes());
        let expected = [&family[..], &ETH_P_IP_BE.to_ne_bytes(), &ifindex, &ether, &[0, 6], &MAC].concat();
        assert_eq!(bytes[..18], expected);
    }

    #[test]
    fn a_request_goes_from_the_client_port_to_the_broadcast_address() {
        let pkt = wrap_udp(&[0; 300]);
        let ip = Ipv4Slice::from_slice(&pkt).unwrap();
        let header = ip.header();
        assert_eq!((header.source(), header.destination(), header.ttl()), ([0; 4], [255; 4], 64));
        let udp = UdpSlice::from_slice(ip.payload().payload).unwrap();
        assert_eq!((udp.source_port(), udp.destination_port(), udp.payload().len()), (68, 67, 300));
    }
}
