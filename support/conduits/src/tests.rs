use super::*;
use rustix::{
    fs::{OFlags, fcntl_getfl},
    io::{FdFlags, fcntl_getfd, read},
    pipe::{PipeFlags, pipe_with},
};
use std::{thread, time::Duration};

/// What an app might send: short, with no descriptor.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
enum Ask {
    Hello { version: u32 },
    Ready,
}

impl Message for Ask {
    const MAX_LEN: usize = 16;
}

/// What the system might answer: up to the length ceiling, with one descriptor.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
enum Answer {
    Device(String),
    Bulk(Vec<u8>),
}

impl Message for Answer {
    const MAX_LEN: usize = LEN_CEILING;
    const MAX_FDS: usize = 1;
}

/// Anything up to the ceilings.
impl Message for Vec<String> {
    const MAX_LEN: usize = LEN_CEILING;
    const MAX_FDS: usize = FDS_CEILING;
}

/// Any eight bytes, so that random datagrams of that length are messages.
#[derive(Debug, Serialize, Deserialize)]
struct Eight([u8; 8]);

impl Message for Eight {
    const MAX_LEN: usize = 8;
    const MAX_FDS: usize = FDS_CEILING;
}

/// A message that encodes to nothing.
#[derive(Debug, Serialize, Deserialize)]
struct Nothing;

impl Message for Nothing {
    const MAX_LEN: usize = 1;
}

type App = Conduit<Ask, Answer>;
type System = Conduit<Answer, Ask>;

fn pair() -> (App, System) {
    Conduit::pair().unwrap()
}

/// A conduit, and the bare socket of its other end, which is hostile.
fn hostile<S: Message, R: Message>() -> (Conduit<S, R>, OwnedFd) {
    let (ours, theirs) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
    (Conduit::try_from(ours).unwrap(), theirs)
}

/// Sends `bytes` with `fds` as one datagram, as a hostile end would.
fn raw_send(to: &OwnedFd, bytes: &[u8], fds: &[BorrowedFd<'_>]) {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(FDS_CEILING + 4))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !fds.is_empty() {
        assert!(control.push(SendAncillaryMessage::ScmRights(fds)));
    }
    sendmsg(to, &[IoSlice::new(bytes)], &mut control, SendFlags::DONTWAIT).unwrap();
}

/// A pipe whose write end is what a test passes around: once every copy of it is
/// closed, the read end reads the end of file.
struct Tracer {
    read: OwnedFd,
    write: OwnedFd,
}

impl Tracer {
    fn new() -> Self {
        let (read, write) = pipe_with(PipeFlags::NONBLOCK | PipeFlags::CLOEXEC).unwrap();
        Self { read, write }
    }

    fn fd(&self) -> BorrowedFd<'_> {
        self.write.as_fd()
    }

    /// Whether no copy of the write end is left anywhere in the process.
    fn all_closed(self) -> bool {
        drop(self.write);
        read(&self.read, &mut [0; 1]) == Ok(0)
    }
}

/// Why `decode` exists.
#[test]
fn postcard_alone_accepts_trailing_bytes() {
    let bytes = [encode(&Ask::Hello { version: 1 }).unwrap(), vec![0]].concat();
    assert_eq!(postcard::from_bytes::<Ask>(&bytes), Ok(Ask::Hello { version: 1 }));
    assert_eq!(decode::<Ask>(&bytes), Err(DecodeError::Trailing(1)));
}

#[test]
fn a_message_comes_with_its_descriptor() {
    let (app, system) = pair();
    let tracer = Tracer::new();
    system.send(&Answer::Device("event3".into()), &[tracer.fd()]).unwrap();
    let (answer, fds) = app.recv().unwrap();
    assert_eq!(answer, Answer::Device("event3".into()));
    let [fd] = <[OwnedFd; 1]>::try_from(fds).unwrap();
    assert!(fcntl_getfd(&fd).unwrap().contains(FdFlags::CLOEXEC));
    drop(fd);
    assert!(tracer.all_closed());
}

#[test]
fn the_largest_message_comes_whole() {
    let (app, system) = pair();
    let bulk = Answer::Bulk(vec![7; LEN_CEILING - 4]);
    assert_eq!(encode(&bulk).unwrap().len(), LEN_CEILING);
    system.send(&bulk, &[]).unwrap();
    let (received, fds) = app.recv().unwrap();
    assert_eq!(received, bulk);
    assert!(fds.is_empty());
}

#[test]
fn try_calls_never_wait_on_a_blocking_socket() {
    let (app, system) = pair();
    assert!(!fcntl_getfl(&system).unwrap().contains(OFlags::NONBLOCK));
    assert!(matches!(system.try_recv(), Ok(None)));
    while app.try_send(&Ask::Ready, &[]).unwrap() == TrySend::Sent {}
}

#[test]
fn one_end_receives_in_one_thread_and_sends_in_another() {
    let (app, system) = pair();
    thread::scope(|scope| {
        let waiting = scope.spawn(|| app.recv().unwrap().0);
        thread::sleep(Duration::from_millis(20));
        app.send(&Ask::Ready, &[]).unwrap();
        assert_eq!(system.recv().unwrap().0, Ask::Ready);
        system.send(&Answer::Device("event3".into()), &[]).unwrap();
        assert_eq!(waiting.join().unwrap(), Answer::Device("event3".into()));
    });
}

#[test]
fn each_fault_is_an_error_for_its_message_alone() {
    let (system, theirs) = hostile::<Answer, Ask>();
    let tracer = Tracer::new();
    let hello = encode(&Ask::Hello { version: 3 }).unwrap();
    raw_send(&theirs, &[0; 4096], &[]);
    assert!(matches!(system.try_recv(), Err(Error::TooLarge { len: 4096, max: 16 })));
    raw_send(&theirs, &[0; 17], &[]);
    assert!(matches!(system.try_recv(), Err(Error::TooLarge { len: 17, max: 16 })));
    raw_send(&theirs, &[&hello[..], &[0]].concat(), &[]);
    assert!(matches!(system.try_recv(), Err(Error::Decode(DecodeError::Trailing(1)))));
    raw_send(&theirs, &[9], &[]);
    assert!(matches!(system.try_recv(), Err(Error::Decode(DecodeError::Invalid(_)))));
    raw_send(&theirs, &hello, &[]);
    assert_eq!(system.try_recv().unwrap().unwrap().0, Ask::Hello { version: 3 });

    // The descriptors of a refused message are closed.
    let (app, theirs) = hostile::<Ask, Answer>();
    raw_send(&theirs, &[0xff], &[tracer.fd()]);
    assert!(matches!(app.try_recv(), Err(Error::Decode(DecodeError::Invalid(_)))));
    raw_send(&theirs, &[0; LEN_CEILING + 1], &[tracer.fd()]);
    assert!(matches!(app.try_recv(), Err(Error::TooLarge { len: 65537, max: LEN_CEILING })));
    assert!(tracer.all_closed());
}

#[test]
fn an_end_that_takes_no_descriptor_refuses_one() {
    let (system, theirs) = hostile::<Answer, Ask>();
    let tracer = Tracer::new();
    let hello = encode(&Ask::Hello { version: 3 }).unwrap();
    raw_send(&theirs, &hello, &[tracer.fd()]);
    assert!(matches!(system.try_recv(), Err(Error::TooManyFds { max: 0 })));
    assert!(tracer.all_closed());
    raw_send(&theirs, &hello, &[]);
    assert_eq!(system.try_recv().unwrap().unwrap().0, Ask::Hello { version: 3 });
}

/// The app's end takes one descriptor, though its control buffer has room for a few
/// more.
#[test]
fn no_more_descriptors_come_than_the_type_takes() {
    let (app, theirs) = hostile::<Ask, Answer>();
    let tracer = Tracer::new();
    let device = encode(&Answer::Device("event3".into())).unwrap();
    for count in 0..=FDS_CEILING + 4 {
        raw_send(&theirs, &device, &vec![tracer.fd(); count]);
        if count <= 1 {
            assert_eq!(app.try_recv().unwrap().unwrap().1.len(), count);
        } else {
            assert!(matches!(app.try_recv(), Err(Error::TooManyFds { max: 1 })), "{count} descriptors");
        }
    }
    assert!(tracer.all_closed());
}

#[test]
fn an_empty_datagram_or_the_end_is_closed_for_good() {
    let (system, theirs) = hostile::<Answer, Ask>();
    let tracer = Tracer::new();
    raw_send(&theirs, &[], &[tracer.fd()]);
    raw_send(&theirs, &encode(&Ask::Ready).unwrap(), &[]);
    assert!(matches!(system.try_recv(), Err(Error::Closed)));
    assert!(matches!(system.recv(), Err(Error::Closed)));
    assert!(tracer.all_closed());

    let (app, system) = pair();
    drop(system);
    assert!(matches!(app.recv(), Err(Error::Closed)));
    assert!(matches!(app.try_send(&Ask::Ready, &[]), Err(Error::Closed)));
}

/// The kernel resets the connection of an end whose peer closed with a message of
/// its unread, and says so before what the peer sent last.
#[test]
fn what_the_other_end_sent_before_it_closed_still_comes() {
    for send_first in [false, true] {
        let (app, system) = pair();
        app.send(&Ask::Ready, &[]).unwrap();
        system.send(&Answer::Device("last".into()), &[]).unwrap();
        drop(system);
        if send_first {
            assert!(matches!(app.try_send(&Ask::Ready, &[]), Err(Error::Closed)));
        }
        assert_eq!(app.try_recv().unwrap().unwrap().0, Answer::Device("last".into()));
        assert!(matches!(app.try_recv(), Err(Error::Closed)));
    }
}

#[test]
fn a_send_over_the_limits_sends_nothing() {
    let (app, system) = pair();
    let tracer = Tracer::new();
    assert!(matches!(app.try_send(&Ask::Ready, &[tracer.fd()]), Err(Error::TooManyFds { max: 0 })));
    let fds = [tracer.fd(), tracer.fd()];
    assert!(matches!(system.send(&Answer::Device("event3".into()), &fds), Err(Error::TooManyFds { max: 1 })));
    let bulk = Answer::Bulk(vec![0; LEN_CEILING]);
    assert!(matches!(system.try_send(&bulk, &[]), Err(Error::TooLarge { len: 65540, max: LEN_CEILING })));
    let (nothing, _other) = Conduit::<Nothing, Ask>::pair().unwrap();
    assert!(matches!(nothing.send(&Nothing, &[]), Err(Error::EmptyMessage)));
    assert!(matches!(app.try_recv(), Ok(None)));
    assert!(matches!(system.try_recv(), Ok(None)));
    drop((app, system));
    assert!(tracer.all_closed());
}

/// A datagram is sent as often as asked, after a full socket too, and with
/// descriptors up to its type's limit, counted at each send.
#[test]
fn a_datagram_is_sent_as_often_as_asked() {
    let (app, system) = pair();
    let ready = Datagram::new(&Ask::Ready).unwrap();
    while app.try_send_datagram(&ready, &[]).unwrap() == TrySend::Sent {}
    assert_eq!(system.recv().unwrap().0, Ask::Ready);
    assert_eq!(app.try_send_datagram(&ready, &[]).unwrap(), TrySend::Sent);

    let tracer = Tracer::new();
    let device = Datagram::new(&Answer::Device("event3".into())).unwrap();
    let fds = [tracer.fd(), tracer.fd()];
    assert!(matches!(system.try_send_datagram(&device, &fds), Err(Error::TooManyFds { max: 1 })));
    for _ in 0..2 {
        assert_eq!(system.try_send_datagram(&device, &fds[..1]).unwrap(), TrySend::Sent);
        let (answer, fds) = app.recv().unwrap();
        assert_eq!((answer, fds.len()), (Answer::Device("event3".into()), 1));
    }
    assert!(tracer.all_closed());
}

#[test]
fn a_full_socket_takes_nothing_and_send_waits_for_room() {
    let (app, system) = pair();
    let mut sent = 0;
    while app.try_send(&Ask::Hello { version: sent }, &[]).unwrap() == TrySend::Sent {
        sent += 1;
    }
    let reader = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        for version in 0..sent {
            assert_eq!(system.recv().unwrap().0, Ask::Hello { version });
        }
        assert_eq!(system.recv().unwrap().0, Ask::Ready);
    });
    app.send(&Ask::Ready, &[]).unwrap();
    // A message that never went would read as the close.
    drop(app);
    reader.join().unwrap();
}

#[test]
fn only_a_unix_seqpacket_socket_makes_a_conduit() {
    for kind in [SocketType::STREAM, SocketType::DGRAM] {
        let (socket, _other) = socketpair(AddressFamily::UNIX, kind, SocketFlags::CLOEXEC, None).unwrap();
        assert_eq!(App::try_from(socket).unwrap_err().kind(), io::ErrorKind::InvalidInput);
    }
    let (read, _write) = pipe_with(PipeFlags::CLOEXEC).unwrap();
    assert!(App::try_from(read).is_err());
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

/// Random datagrams with 0 up to the limit and 4 more descriptors: each is a message
/// with no more descriptors than its type takes, or an error, and every descriptor
/// is closed once what came with it is dropped. How many were messages, and how
/// many of those came with descriptors.
fn fuzz<R: Message>(rng: &mut Rng, rounds: usize) -> (usize, usize) {
    let tracer = Tracer::new();
    let (mut conduit, mut theirs) = hostile::<R, R>();
    let (mut messages, mut with_fds) = (0, 0);
    for _ in 0..rounds {
        let len = match rng.below(4) {
            0 => R::MAX_LEN - 4 + rng.below(9),
            _ => rng.below(R::MAX_LEN.min(64) + 2),
        };
        // Small values half of the time, so that tags and lengths are often valid.
        let mask = if rng.below(2) == 0 { 0x03 } else { 0xff };
        let bytes: Vec<u8> = (0..len).map(|_| rng.below(256) as u8 & mask).collect();
        let fds = vec![tracer.fd(); rng.below(R::MAX_FDS + 5)];
        raw_send(&theirs, &bytes, &fds);
        match conduit.try_recv() {
            Ok(Some((_, got))) => {
                assert!(got.len() == fds.len() && fds.len() <= R::MAX_FDS);
                messages += 1;
                with_fds += usize::from(!got.is_empty());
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
    drop((theirs, conduit));
    assert!(tracer.all_closed(), "a descriptor is left open");
    (messages, with_fds)
}

#[test]
fn arbitrary_datagrams_never_panic_nor_leak() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    fuzz::<Ask>(&mut rng, 20_000);
    fuzz::<Answer>(&mut rng, 2_000);
    fuzz::<Vec<String>>(&mut rng, 2_000);
    // About one in fourteen of these datagrams has eight bytes and at most eight
    // descriptors.
    let (messages, with_fds) = fuzz::<Eight>(&mut rng, 5_000);
    assert!(messages > 200 && with_fds > 200, "{messages} messages, {with_fds} with descriptors");
}
