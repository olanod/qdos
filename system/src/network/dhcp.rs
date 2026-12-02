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
    use etherparse::{NetSlice, SlicedPacket, TransportSlice};

    const MAC: [u8; 6] = [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff];
    const XID: u32 = 0xDEAD_BEEF;
    const YIADDR: [u8; 4] = [10, 0, 0, 50];

    /// Server id 10.0.0.1, mask /16, routers 10.0.0.1 and 10.0.0.2, lease 7200s.
    const ACK_OPTIONS: &[u8] = &[
        54, 4, 10, 0, 0, 1, //
        1, 4, 255, 255, 0, 0, //
        3, 8, 10, 0, 0, 1, 10, 0, 0, 2, //
        51, 4, 0, 0, 0x1c, 0x20,
    ];

    /// A BOOTREPLY to `XID` for `MAC`, offering `YIADDR`, with `options`
    /// between the cookie and the end option.
    fn reply_with(options: &[u8]) -> Vec<u8> {
        let mut msg = vec![0; BOOTP_LEN];
        msg[..4].copy_from_slice(&[BOOTREPLY, HTYPE_ETHER, 6, 0]);
        msg[4..8].copy_from_slice(&XID.to_be_bytes());
        msg[16..20].copy_from_slice(&YIADDR);
        msg[28..34].copy_from_slice(&MAC);
        msg.extend(MAGIC_COOKIE);
        msg.extend(options);
        msg.push(OPT_END);
        msg
    }

    fn reply(msg_type: u8, options: &[u8]) -> Vec<u8> {
        reply_with(&[&[OPT_MESSAGE_TYPE, 1, msg_type], options].concat())
    }

    /// Wrap `payload` as a server would send it (10.0.0.1:67 → broadcast:68).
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
        out.extend([17, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1]);
        out.extend(udp);
        out
    }

    fn parse(data: &[u8]) -> Option<Reply> {
        parse_reply(data, XID, &MAC)
    }

    fn expected_request(msg_type: u8, options: &[u8]) -> Vec<u8> {
        let mut msg = vec![0; BOOTP_LEN];
        msg[..4].copy_from_slice(&[1, 1, 6, 0]);
        msg[4..8].copy_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
        msg[10] = 0x80;
        msg[28..34].copy_from_slice(&MAC);
        msg.extend([99, 130, 83, 99, 53, 1, msg_type]);
        msg.extend(options);
        msg.extend([55, 3, 1, 3, 51, 255]);
        msg
    }

    #[test]
    fn build_discover_has_correct_fields() {
        let raw = build_dhcp(XID, &MAC, DHCPDISCOVER, &[]);
        assert_eq!(raw.len(), 249);
        assert_eq!(&raw[..4], &[BOOTREQUEST, HTYPE_ETHER, 6, 0]);
        assert_eq!(&raw[4..8], &XID.to_be_bytes());
        assert_eq!(&raw[8..10], &[0, 0]); // secs
        assert_eq!(&raw[10..12], &[0x80, 0]); // broadcast flag
        assert!(raw[12..28].iter().all(|&b| b == 0)); // ciaddr yiaddr siaddr giaddr
        assert_eq!(&raw[28..34], &MAC);
        assert!(raw[34..BOOTP_LEN].iter().all(|&b| b == 0)); // chaddr padding, sname, file
        assert_eq!(&raw[BOOTP_LEN..240], &MAGIC_COOKIE);
        assert_eq!(&raw[240..], &[53, 1, 1, 55, 3, 1, 3, 51, 255]);
        assert_eq!(raw, expected_request(DHCPDISCOVER, &[]));
    }

    #[test]
    fn build_request_includes_server_id() {
        let requested = (OPT_REQUESTED_IP, Ipv4Addr::new(10, 0, 0, 50));
        let server = (OPT_SERVER_ID, Ipv4Addr::new(10, 0, 0, 1));
        let raw = build_dhcp(XID, &MAC, DHCPREQUEST, &[requested, server]);
        assert_eq!(
            &raw[..BOOTP_LEN],
            &build_dhcp(XID, &MAC, DHCPDISCOVER, &[])[..BOOTP_LEN]
        );
        assert_eq!(
            &raw[BOOTP_LEN..],
            &[
                99, 130, 83, 99, 53, 1, 3, 50, 4, 10, 0, 0, 50, 54, 4, 10, 0, 0, 1, 55, 3, 1, 3,
                51, 255
            ]
        );

        let raw = build_dhcp(XID, &MAC, DHCPREQUEST, &[requested]);
        assert_eq!(raw, expected_request(DHCPREQUEST, &[50, 4, 10, 0, 0, 50]));
    }

    #[test]
    fn parse_ack_extracts_all_fields() {
        let reply = parse(&reply(DHCPACK, ACK_OPTIONS)).unwrap();
        assert_eq!(
            reply,
            Reply {
                msg_type: DHCPACK,
                yiaddr: Ipv4Addr::new(10, 0, 0, 50),
                server_id: Some(Ipv4Addr::new(10, 0, 0, 1)),
                subnet_mask: Some(Ipv4Addr::new(255, 255, 0, 0)),
                router: Some(Ipv4Addr::new(10, 0, 0, 1)),
                lease_secs: Some(7200),
            }
        );
        let lease = granted_lease(&reply).unwrap();
        assert_eq!(lease.client_ip, Ipv4Addr::new(10, 0, 0, 50));
        assert_eq!(lease.subnet_mask, Ipv4Addr::new(255, 255, 0, 0));
        assert_eq!(lease.gateway, Some(Ipv4Addr::new(10, 0, 0, 1)));
        assert_eq!(lease.lease_secs, 7200);
    }

    #[test]
    fn parse_offer_without_options() {
        let reply = parse(&reply(DHCPOFFER, &[])).unwrap();
        assert_eq!(reply.msg_type, DHCPOFFER);
        assert_eq!(reply.yiaddr, Ipv4Addr::from(YIADDR));
        assert_eq!(reply.server_id, None);

        let lease = granted_lease(&reply).unwrap();
        assert_eq!(lease.subnet_mask, Ipv4Addr::new(255, 255, 255, 0));
        assert_eq!(lease.gateway, None);
        assert_eq!(lease.lease_secs, 0);
    }

    #[test]
    fn parse_skips_padding_unknown_and_overload_options() {
        let options = [
            0, 0, 12, 3, b'q', b'd', b'x', 52, 1, 3, 0, 1, 4, 255, 0, 0, 0,
        ];
        let reply = parse(&reply(DHCPACK, &options)).unwrap();
        assert_eq!(reply.subnet_mask, Some(Ipv4Addr::new(255, 0, 0, 0)));
        // Anything after the end option is ignored.
        let mut raw = reply_with(&[53, 1, DHCPACK]);
        raw.extend([1, 2]);
        assert_eq!(parse(&raw).unwrap().subnet_mask, None);
    }

    #[test]
    fn parse_rejects_header_mismatch() {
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
    fn parse_rejects_every_prefix() {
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
    fn parse_checks_option_lengths() {
        for tag in [
            OPT_SUBNET_MASK,
            OPT_ROUTER,
            OPT_LEASE_TIME,
            OPT_MESSAGE_TYPE,
            OPT_SERVER_ID,
        ] {
            for len in 0..=255u8 {
                let valid = match tag {
                    OPT_ROUTER => len > 0 && len % 4 == 0,
                    OPT_MESSAGE_TYPE => len == 1,
                    _ => len == 4,
                };
                let mut options = if tag == OPT_MESSAGE_TYPE {
                    vec![]
                } else {
                    vec![OPT_MESSAGE_TYPE, 1, DHCPACK]
                };
                options.extend([tag, len]);
                options.resize(options.len() + usize::from(len), DHCPACK);
                // The body as declared; one byte short (the end option is
                // swallowed, leaving the option truncated); one byte long (a pad).
                let exact = reply_with(&options);
                assert_eq!(parse(&exact).is_some(), valid, "tag {tag} len {len}");
                if len > 0 {
                    let short = reply_with(&options[..options.len() - 1]);
                    assert_eq!(parse(&short), None, "tag {tag} len {len} short");
                }
                options.push(OPT_PAD);
                let long = reply_with(&options);
                assert_eq!(parse(&long).is_some(), valid, "tag {tag} len {len} long");
            }
        }
    }

    #[test]
    fn lease_rejects_unusable_address_or_mask() {
        for ip in ["0.0.0.0", "127.0.0.1", "224.0.0.1", "255.255.255.255"] {
            let mut ack = parse(&reply(DHCPACK, &[])).unwrap();
            ack.yiaddr = ip.parse().unwrap();
            assert!(granted_lease(&ack).is_err(), "{ip}");
        }
        for (mask, ok) in [
            ("255.0.255.0", false),
            ("0.255.255.255", false),
            ("255.255.255.255", true),
        ] {
            let mut ack = parse(&reply(DHCPACK, &[])).unwrap();
            ack.subnet_mask = Some(mask.parse().unwrap());
            assert_eq!(granted_lease(&ack).is_ok(), ok, "{mask}");
        }
    }

    #[test]
    fn unwrap_udp_filters_ports() {
        let payload = b"hello dhcp";
        assert_eq!(
            unwrap_udp(&from_server(payload, 67, 68)),
            Some(&payload[..])
        );
        assert_eq!(unwrap_udp(&from_server(payload, 68, 67)), None);
        assert_eq!(unwrap_udp(&from_server(payload, 67, 67)), None);
        assert_eq!(unwrap_udp(&from_server(payload, 1067, 68)), None);
        assert_eq!(unwrap_udp(&wrap_udp(payload)), None);
    }

    #[test]
    fn unwrap_udp_rejects_fragments() {
        let pkt = from_server(b"hello dhcp", 67, 68);
        let mut more_fragments = pkt.clone();
        more_fragments[6] |= 0x20;
        assert_eq!(unwrap_udp(&more_fragments), None);
        let mut offset = pkt.clone();
        offset[7] = 1;
        assert_eq!(unwrap_udp(&offset), None);
    }

    #[test]
    fn unwrap_udp_rejects_garbage() {
        assert!(unwrap_udp(&[0, 1, 2, 3]).is_none());
        assert!(unwrap_udp(&[]).is_none());
    }

    #[test]
    fn unwrap_udp_accepts_auth_header() {
        let payload = b"hello dhcp";
        let pkt = with_auth_header(&from_server(payload, 67, 68));
        assert_eq!(unwrap_udp(&pkt), Some(&payload[..]));
    }

    #[tokio::test]
    async fn receive_skips_other_packets_and_stops_at_nak() {
        let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
        let (rx, tx) =
            net::socketpair(AddressFamily::UNIX, SocketType::DGRAM, flags, None).unwrap();
        let rx = AsyncFd::new(rx).unwrap();
        let send = |pkt: &[u8]| _ = net::send(&tx, pkt, SendFlags::empty()).unwrap();

        // A NAK only counts while waiting for the ACK.
        send(&from_server(&reply(DHCPNAK, &[]), 67, 68));
        send(&[1, 2, 3]);
        send(&from_server(&reply(DHCPOFFER, ACK_OPTIONS), 67, 67));
        send(&from_server(&reply(DHCPOFFER, &ACK_OPTIONS[..6]), 67, 68));
        let offer = receive(&rx, XID, &MAC, DHCPOFFER).await.unwrap();
        assert_eq!(offer.server_id, Some(Ipv4Addr::new(10, 0, 0, 1)));
        assert_eq!(offer.subnet_mask, None);

        send(&from_server(&reply(DHCPOFFER, &[]), 67, 68));
        send(&from_server(&reply(DHCPNAK, &[]), 67, 68));
        send(&from_server(&reply(DHCPACK, &[]), 67, 68));
        let err = receive(&rx, XID, &MAC, DHCPACK).await.unwrap_err();
        assert_eq!(err.to_string(), "DHCP NAK");
        let ack = receive(&rx, XID, &MAC, DHCPACK).await.unwrap();
        assert_eq!(ack.msg_type, DHCPACK);
    }

    /// Mutates valid replies, either the whole IP packet (with or without an
    /// authentication header) or the DHCP payload before wrapping it, and
    /// feeds them through the receive path.
    #[test]
    fn fuzz_receive_path() {
        let payloads = [
            reply(DHCPOFFER, &ACK_OPTIONS[..6]),
            reply(DHCPACK, ACK_OPTIONS),
            reply(DHCPNAK, &[]),
        ];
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
            let mut data = if raw && next(4) == 0 {
                with_auth_header(&from_server(payload, 67, 68))
            } else if raw {
                from_server(payload, 67, 68)
            } else {
                payload.clone()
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
            NetSlice::Ipv4(ipv4) => {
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
