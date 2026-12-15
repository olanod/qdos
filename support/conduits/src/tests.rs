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
#[derive(Debug, Serialize, Deserialize)]
enum Answer {
    Device {
        name: String,
        #[serde(with = "fd")]
        fd: OwnedFd,
    },
    Bulk(Vec<u8>),
    /// Two descriptors, which no answer may carry.
    Two(#[serde(with = "fd")] OwnedFd, #[serde(with = "fd")] OwnedFd),
    /// A conduit of its own.
    Conduit(Conduit<Ask, Ask>),
}

impl Message for Answer {
    const MAX_LEN: usize = LEN_CEILING;
    const MAX_FDS: usize = 1;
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

fn device(fd: BorrowedFd<'_>) -> Answer {
    Answer::Device { name: "event3".into(), fd: fd.try_clone_to_owned().unwrap() }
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
    system.send(&device(tracer.fd())).unwrap();
    let Answer::Device { name, fd } = app.recv().unwrap() else { panic!("not a device") };
    assert_eq!(name, "event3");
    assert!(fcntl_getfd(&fd).unwrap().contains(FdFlags::CLOEXEC));
    drop(fd);
    assert!(tracer.all_closed());
}

/// A conduit sent in a message works at the other end, and is closed with it.
#[test]
fn a_conduit_comes_as_a_field() {
    let (app, system) = pair();
    let (ours, theirs) = Conduit::<Ask, Ask>::pair().unwrap();
    system.send(&Answer::Conduit(theirs)).unwrap();
    let Answer::Conduit(received) = app.recv().unwrap() else { panic!("not a conduit") };
    ours.send(&Ask::Ready).unwrap();
    assert_eq!(received.recv().unwrap(), Ask::Ready);
    received.send(&Ask::Hello { version: 2 }).unwrap();
    assert_eq!(ours.recv().unwrap(), Ask::Hello { version: 2 });
    drop(received);
    assert!(matches!(ours.recv(), Err(Error::Closed)));
}

/// Only a conduit's send and receive take descriptor fields.
#[test]
fn a_descriptor_outside_a_conduit_is_an_error() {
    let tracer = Tracer::new();
    assert!(encode(&device(tracer.fd())).is_err());
    assert!(matches!(decode::<Answer>(&[0, 1, b'x', 0]), Err(DecodeError::Invalid(_))));
    assert!(tracer.all_closed());
}

#[test]
fn the_largest_message_comes_whole() {
    let (app, system) = pair();
    let bulk = vec![7; LEN_CEILING - 4];
    assert_eq!(encode(&Answer::Bulk(bulk.clone())).unwrap().len(), LEN_CEILING);
    system.send(&Answer::Bulk(bulk.clone())).unwrap();
    assert!(matches!(app.recv().unwrap(), Answer::Bulk(received) if received == bulk));
}

#[test]
fn try_calls_never_wait_on_a_blocking_socket() {
    let (app, system) = pair();
    assert!(!fcntl_getfl(&system).unwrap().contains(OFlags::NONBLOCK));
    assert!(matches!(system.try_recv(), Ok(None)));
    while app.try_send(&Ask::Ready).unwrap() == TrySend::Sent {}
}

#[test]
fn one_end_receives_in_one_thread_and_sends_in_another() {
    let (app, system) = pair();
    thread::scope(|scope| {
        let waiting = scope.spawn(|| app.recv().unwrap());
        thread::sleep(Duration::from_millis(20));
        app.send(&Ask::Ready).unwrap();
        assert_eq!(system.recv().unwrap(), Ask::Ready);
        system.send(&Answer::Bulk(vec![3])).unwrap();
        assert!(matches!(waiting.join().unwrap(), Answer::Bulk(bytes) if bytes == [3]));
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
    assert_eq!(system.try_recv().unwrap().unwrap(), Ask::Hello { version: 3 });

    // The descriptors of a refused message are closed.
    let (app, theirs) = hostile::<Ask, Answer>();
    raw_send(&theirs, &[0xff], &[tracer.fd()]);
    assert!(matches!(app.try_recv(), Err(Error::Decode(DecodeError::Invalid(_)))));
    raw_send(&theirs, &[0; LEN_CEILING + 1], &[tracer.fd()]);
    assert!(matches!(app.try_recv(), Err(Error::TooLarge { len: 65537, max: LEN_CEILING })));
    assert!(tracer.all_closed());
}

/// Each descriptor that comes must be taken by exactly one field. A message that
/// names one that did not come, one twice, or leaves one, is an error, and every
/// descriptor that came with it is closed, those its fields took too.
#[test]
fn each_descriptor_is_taken_by_one_field() {
    let (app, theirs) = hostile::<Ask, Answer>();
    let tracer = Tracer::new();
    let device = |index| [&[0, 6][..], b"event3", &[index]].concat();
    let cases: [(&[u8], usize, DecodeError); 6] = [
        (&device(0), 0, DecodeError::MissingFd(0)),
        (&device(1), 1, DecodeError::MissingFd(1)),
        (&device(255), 1, DecodeError::MissingFd(255)),
        (&[1, 1, 7], 1, DecodeError::UnusedFds(1)),
        // The first field takes it, and the second finds it gone.
        (&[2, 0, 0], 1, DecodeError::MissingFd(0)),
        // A pipe is no conduit.
        (&[3, 0], 1, DecodeError::WrongFd(0)),
    ];
    for (bytes, fds, expected) in cases {
        raw_send(&theirs, bytes, &vec![tracer.fd(); fds]);
        match app.try_recv() {
            Err(Error::Decode(e)) => assert_eq!(e, expected, "{bytes:?}"),
            got => panic!("{bytes:?}: {got:?}"),
        }
    }
    raw_send(&theirs, &device(0), &[tracer.fd()]);
    assert!(matches!(app.try_recv(), Ok(Some(Answer::Device { .. }))));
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
    assert_eq!(system.try_recv().unwrap().unwrap(), Ask::Hello { version: 3 });
}

/// The app's end takes one descriptor, though its control buffer has room for a few
/// more.
#[test]
fn no_more_descriptors_come_than_the_type_takes() {
    let (app, theirs) = hostile::<Ask, Answer>();
    let tracer = Tracer::new();
    let two = [2, 0, 1];
    for count in 0..=FDS_CEILING + 4 {
        raw_send(&theirs, &two, &vec![tracer.fd(); count]);
        let got = app.try_recv();
        match count {
            0 => assert!(matches!(got, Err(Error::Decode(DecodeError::MissingFd(0))))),
            1 => assert!(matches!(got, Err(Error::Decode(DecodeError::MissingFd(1))))),
            _ => assert!(matches!(got, Err(Error::TooManyFds { max: 1 })), "{count} descriptors"),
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
    assert!(matches!(app.try_send(&Ask::Ready), Err(Error::Closed)));
}

/// The kernel resets the connection of an end whose peer closed with a message of
/// its unread, and says so before what the peer sent last.
#[test]
fn what_the_other_end_sent_before_it_closed_still_comes() {
    for send_first in [false, true] {
        let (app, system) = pair();
        app.send(&Ask::Ready).unwrap();
        system.send(&Answer::Bulk(vec![1])).unwrap();
        drop(system);
        if send_first {
            assert!(matches!(app.try_send(&Ask::Ready), Err(Error::Closed)));
        }
        assert!(matches!(app.try_recv().unwrap(), Some(Answer::Bulk(_))));
        assert!(matches!(app.try_recv(), Err(Error::Closed)));
    }
}

/// A message over its type's limits is refused before anything goes, and the copies
/// of its descriptors are closed.
#[test]
fn a_send_over_the_limits_sends_nothing() {
    let (app, system) = pair();
    let tracer = Tracer::new();
    let two = Answer::Two(tracer.fd().try_clone_to_owned().unwrap(), tracer.fd().try_clone_to_owned().unwrap());
    assert!(matches!(system.send(&two), Err(Error::TooManyFds { max: 1 })));
    drop(two);
    let bulk = Answer::Bulk(vec![0; LEN_CEILING]);
    assert!(matches!(system.try_send(&bulk), Err(Error::TooLarge { len: 65540, max: LEN_CEILING })));
    let (nothing, _other) = Conduit::<Nothing, Ask>::pair().unwrap();
    assert!(matches!(nothing.send(&Nothing), Err(Error::EmptyMessage)));
    assert!(matches!(app.try_recv(), Ok(None)));
    assert!(matches!(system.try_recv(), Ok(None)));
    assert!(tracer.all_closed());
}

/// A datagram is sent as often as asked, after a full socket too, each time with
/// its descriptors.
#[test]
fn a_datagram_is_sent_as_often_as_asked() {
    let (app, system) = pair();
    let ready = Datagram::new(&Ask::Ready).unwrap();
    while app.try_send_datagram(&ready).unwrap() == TrySend::Sent {}
    assert_eq!(system.recv().unwrap(), Ask::Ready);
    assert_eq!(app.try_send_datagram(&ready).unwrap(), TrySend::Sent);

    let tracer = Tracer::new();
    let device = Datagram::new(&device(tracer.fd())).unwrap();
    for _ in 0..2 {
        assert_eq!(system.try_send_datagram(&device).unwrap(), TrySend::Sent);
        assert!(matches!(app.recv().unwrap(), Answer::Device { .. }));
    }
    drop(device);
    assert!(tracer.all_closed());
}

#[test]
fn a_full_socket_takes_nothing_and_send_waits_for_room() {
    let (app, system) = pair();
    let mut sent = 0;
    while app.try_send(&Ask::Hello { version: sent }).unwrap() == TrySend::Sent {
        sent += 1;
    }
    let reader = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        for version in 0..sent {
            assert_eq!(system.recv().unwrap(), Ask::Hello { version });
        }
        assert_eq!(system.recv().unwrap(), Ask::Ready);
    });
    app.send(&Ask::Ready).unwrap();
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
