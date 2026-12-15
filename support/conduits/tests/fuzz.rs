//! Random datagrams from a hostile end, with random descriptors. Alone in its
//! binary, so that the descriptors it counts are its own.

use std::{
    fs,
    io::IoSlice,
    mem::MaybeUninit,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
};

use conduits::{Conduit, Error, FDS_CEILING, LEN_CEILING, Message};
use rustix::net::{
    AddressFamily, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketFlags, SocketType, sendmsg, socketpair,
};
use serde::{Deserialize, Serialize};

/// How many descriptors fields of a message hold.
trait Fields: Message {
    fn fds(&self) -> usize {
        0
    }
}

#[derive(Serialize, Deserialize)]
enum Ask {
    Hello { version: u32 },
    Ready,
}

impl Message for Ask {
    const MAX_LEN: usize = 16;
}

impl Fields for Ask {}

/// Anything up to the ceilings.
#[derive(Serialize, Deserialize)]
struct Strings(Vec<String>);

impl Message for Strings {
    const MAX_LEN: usize = LEN_CEILING;
    const MAX_FDS: usize = FDS_CEILING;
}

impl Fields for Strings {}

/// Descriptors of each kind of field, among bytes.
#[derive(Serialize, Deserialize)]
enum Carrier {
    Nothing,
    File(#[serde(with = "conduits::fd")] OwnedFd),
    Pair(#[serde(with = "conduits::fd")] OwnedFd, u8, #[serde(with = "conduits::fd")] OwnedFd),
    Conduit(Conduit<Ask, Ask>),
    Maybe(Option<Conduit<Ask, Ask>>, #[serde(with = "conduits::fd")] OwnedFd),
}

impl Message for Carrier {
    const MAX_LEN: usize = 6;
    const MAX_FDS: usize = 2;
}

impl Fields for Carrier {
    fn fds(&self) -> usize {
        match self {
            Carrier::Nothing => 0,
            Carrier::File(_) | Carrier::Conduit(_) | Carrier::Maybe(None, _) => 1,
            Carrier::Pair(..) | Carrier::Maybe(Some(_), _) => 2,
        }
    }
}

/// A conduit, and the bare socket of its other end, which is hostile.
fn hostile<R: Message>() -> (Conduit<R, R>, OwnedFd) {
    let (ours, theirs) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
    (Conduit::try_from(ours).unwrap(), theirs)
}

/// Sends `bytes` with `fds` as one datagram.
fn raw_send(to: &OwnedFd, bytes: &[u8], fds: &[BorrowedFd<'_>]) {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(FDS_CEILING + 4))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !fds.is_empty() {
        assert!(control.push(SendAncillaryMessage::ScmRights(fds)));
    }
    sendmsg(to, &[IoSlice::new(bytes)], &mut control, SendFlags::DONTWAIT).unwrap();
}

/// How many descriptors the process has open.
fn open_fds() -> usize {
    fs::read_dir("/proc/self/fd").unwrap().count()
}

/// xorshift64*, from a fixed seed.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) as usize % n
    }
}

/// Random datagrams with 0 up to the limit and 4 more descriptors, each a pipe or a
/// `SOCK_SEQPACKET` socket: each is a message whose fields took every descriptor,
/// no more than its type takes, or an error. How many were messages, and how many
/// of those came with descriptors.
fn fuzz<R: Fields>(rng: &mut Rng, rounds: usize) -> (usize, usize) {
    let (pipe, _) = rustix::pipe::pipe().unwrap();
    let (socket, _) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
    let (mut conduit, mut theirs) = hostile::<R>();
    let (mut messages, mut with_fds) = (0, 0);
    for _ in 0..rounds {
        let len = match rng.below(4) {
            0 => R::MAX_LEN - 4 + rng.below(9),
            _ => rng.below(R::MAX_LEN.min(64) + 2),
        };
        // Small values two times out of three, so that tags, lengths and indexes are
        // often valid; and as often no more descriptors than the type takes.
        let mask = [0x01, 0x03, 0xff][rng.below(3)];
        let bytes: Vec<u8> = (0..len).map(|_| rng.below(256) as u8 & mask).collect();
        let count = if rng.below(2) == 0 { rng.below(R::MAX_FDS + 1) } else { rng.below(R::MAX_FDS + 5) };
        let fds: Vec<_> = (0..count).map(|_| if rng.below(2) == 0 { pipe.as_fd() } else { socket.as_fd() }).collect();
        raw_send(&theirs, &bytes, &fds);
        match conduit.try_recv() {
            Ok(Some(msg)) => {
                assert!(msg.fds() == fds.len() && fds.len() <= R::MAX_FDS);
                messages += 1;
                with_fds += usize::from(!fds.is_empty());
            }
            Err(Error::Closed) => {
                assert_eq!(len, 0);
                raw_send(&theirs, &[0], &[]);
                assert!(matches!(conduit.try_recv(), Err(Error::Closed)));
                (conduit, theirs) = hostile();
            }
            Err(Error::TooLarge { len: got, max }) => assert!(got == len && len > max),
            Err(Error::TooManyFds { max }) => assert!(fds.len() > max && len <= R::MAX_LEN),
            Err(Error::Decode(_)) => assert!(fds.len() <= R::MAX_FDS && len <= R::MAX_LEN),
            Err(e) => panic!("{len} bytes, {} descriptors: {e}", fds.len()),
            Ok(None) => panic!("{len} bytes, {} descriptors: nothing came", fds.len()),
        }
    }
    (messages, with_fds)
}

#[test]
fn arbitrary_datagrams_never_panic_nor_leak() {
    let open = open_fds();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    fuzz::<Ask>(&mut rng, 20_000);
    fuzz::<Strings>(&mut rng, 2_000);
    let (messages, with_fds) = fuzz::<Carrier>(&mut rng, 50_000);
    assert!(messages > 200 && with_fds > 100, "{messages} messages, {with_fds} with descriptors");
    assert_eq!(open_fds(), open, "a descriptor is left open");
}
