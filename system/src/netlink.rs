//! Requests to the kernel over netlink. A message has a header of 16 bytes, then what its
//! kind says, which ends in attributes: each a length, a kind and as many bytes.

use std::{io, iter, time::Duration};

use rustix::net::{
    self, AddressFamily, Protocol, RecvFlags, SendFlags, SocketFlags, SocketType, netlink::SocketAddrNetlink,
};
use tokio::{task::spawn_blocking, time::timeout};

/// Asks for all there are, each in a message of its own.
pub const DUMP: u16 = 0x300;
/// Every request has these: that it is one, and is to be acknowledged.
pub const REQUEST: u16 = 1 | 4;

/// The kinds of the messages that end the answers: an error or 0, first in either.
pub const ERROR: u16 = 2;
const DONE: u16 = 3;

/// Twice what the kernel puts into one datagram of many answers.
const DATAGRAM: usize = 64 << 10;

/// How long the kernel may take for one: a driver may start its device meanwhile.
const ANSWER: Duration = Duration::from_secs(10);

/// Sends a request of `kind` with `flags` and `body`, on a socket of its own, and gives the
/// bodies of the messages that answer it. After `ANSWER` it fails: the kernel may still do what
/// it was asked, and a thread waits until it has, as nothing can take the request back.
pub async fn request(protocol: Option<Protocol>, kind: u16, flags: u16, body: Vec<u8>) -> io::Result<Vec<Vec<u8>>> {
    let asked = spawn_blocking(move || {
        let kernel = SocketAddrNetlink::new(0, 0);
        let socket = net::socket_with(AddressFamily::NETLINK, SocketType::DGRAM, SocketFlags::CLOEXEC, protocol)?;
        net::bind(&socket, &kernel)?;
        net::sendto(&socket, &message(kind, REQUEST | flags, &body), SendFlags::empty(), &kernel)?;
        let (mut datagram, mut answers) = (vec![0; DATAGRAM], vec![]);
        loop {
            let (len, _) = net::recv(&socket, &mut datagram[..], RecvFlags::empty())?;
            for (kind, body) in messages(&datagram[..len]) {
                if kind != ERROR && kind != DONE {
                    answers.push(body.to_vec());
                    continue;
                }
                return match body.first_chunk().map_or(0, |error| i32::from_ne_bytes(*error)) {
                    0.. => Ok(answers),
                    error => Err(io::Error::from_raw_os_error(-error)),
                };
            }
        }
    });
    match timeout(ANSWER, asked).await {
        Ok(answered) => answered.map_err(io::Error::other)?,
        Err(_) => Err(io::Error::other("the kernel does not answer")),
    }
}

/// A message with its header.
pub fn message(kind: u16, flags: u16, body: &[u8]) -> Vec<u8> {
    // len(4) + kind(2) + flags(2) + sequence(4) + sender(4), which the kernel fills in.
    let len = 16 + body.len() as u32;
    [&len.to_ne_bytes()[..], &kind.to_ne_bytes(), &flags.to_ne_bytes(), &[0; 8], body].concat()
}

/// The kind of each message of a datagram, and its body.
pub fn messages(datagram: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    parts::<16>(datagram, |header| {
        let [a, b, c, d, kind @ ..] = *header;
        (u32::from_ne_bytes([a, b, c, d]) as usize, u16::from_ne_bytes([kind[0], kind[1]]))
    })
}

/// The kind of each attribute, and what it holds.
pub fn attrs(bytes: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    // The two high bits of a kind are flags.
    parts::<4>(bytes, |&[a, b, c, d]| (u16::from_ne_bytes([a, b]).into(), u16::from_ne_bytes([c, d]) & 0x3fff))
}

/// The parts of `bytes`, each at a multiple of 4: a header, of which `read` tells the part's
/// length with it and the kind, and what follows it.
fn parts<const HEADER: usize>(
    mut bytes: &[u8],
    read: impl Fn(&[u8; HEADER]) -> (usize, u16),
) -> impl Iterator<Item = (u16, &[u8])> {
    iter::from_fn(move || {
        let (len, kind) = read(bytes.first_chunk()?);
        let body = bytes.get(HEADER..len)?;
        bytes = bytes.get(len.next_multiple_of(4)..).unwrap_or_default();
        Some((kind, body))
    })
}

/// An attribute.
pub fn attr(kind: u16, body: &[u8]) -> Vec<u8> {
    let mut attr = [&(4 + body.len() as u16).to_ne_bytes()[..], &kind.to_ne_bytes(), body].concat();
    attr.resize(attr.len().next_multiple_of(4), 0);
    attr
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_are_read_as_they_are_written() {
        let bytes = [attr(1, b"wlan0\0"), attr(0x8002, &attr(3, &[])), attr(4, &[7; 4])].concat();
        assert_eq!(bytes.len(), 12 + 8 + 8);
        let read: Vec<_> = attrs(&bytes).collect();
        assert_eq!(read, [(1, &b"wlan0\0"[..]), (2, &attr(3, &[])), (4, &[7; 4])]);
        // Cut short, or shorter than its own header, one ends them.
        assert_eq!(attrs(&bytes[..11]).count(), 1);
        assert_eq!(attrs(&bytes[..9]).count(), 0);
        assert_eq!(attrs(&[3, 0, 1, 0, 0, 0, 0, 0]).count(), 0);
    }

    /// The kernel has the loopback interface, whoever asks, and refuses what is no request.
    #[tokio::test]
    async fn the_kernel_answers_or_says_why_not() {
        const GETLINK: u16 = 18;
        let links = request(None, GETLINK, DUMP, vec![0; 16]).await.unwrap();
        // ifinfomsg(16), and then the attribute IFLA_IFNAME.
        let named = |link: &Vec<u8>| attrs(&link[16..]).any(|attr| attr == (3, b"lo\0"));
        assert!(links.iter().any(named));
        assert!(request(None, GETLINK, 0, vec![0; 16]).await.is_err());
    }
}
