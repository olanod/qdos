use super::*;
use rustix::{
    fs::{OFlags, fcntl_getfl},
    io::{FdFlags, fcntl_getfd, read, write},
    pipe::{PipeFlags, pipe_with},
};
use serde::{de, ser::SerializeTuple};
use std::{
    cell::RefCell,
    panic::{self, AssertUnwindSafe},
    sync::mpsc,
    thread,
    time::Duration,
};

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

/// A device's bytes, with the index of its descriptor.
fn device_bytes(index: u8) -> Vec<u8> {
    [&[0, 6][..], b"event3", &[index]].concat()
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
    let cases: [(&[u8], usize, DecodeError); 6] = [
        (&device_bytes(0), 0, DecodeError::MissingFd(0)),
        (&device_bytes(1), 1, DecodeError::MissingFd(1)),
        (&device_bytes(255), 1, DecodeError::MissingFd(255)),
        // A `Bulk`, which takes none.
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
    raw_send(&theirs, &device_bytes(0), &[tracer.fd()]);
    assert!(matches!(app.try_recv(), Ok(Some(Answer::Device { .. }))));
    assert!(tracer.all_closed());
}

/// A descriptor field by reference.
struct Field<'a>(&'a OwnedFd);

impl Serialize for Field<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        fd::serialize(self.0, serializer)
    }
}

/// A message whose encode panics once its descriptor is copied.
struct Bomb(OwnedFd);

impl Serialize for Bomb {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut tuple = serializer.serialize_tuple(2)?;
        tuple.serialize_element(&Field(&self.0))?;
        panic!("bomb");
    }
}

impl<'de> Deserialize<'de> for Bomb {
    fn deserialize<D: Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
        Err(de::Error::custom("never received"))
    }
}

impl Message for Bomb {
    const MAX_LEN: usize = 8;
    const MAX_FDS: usize = 1;
}

#[test]
fn a_panic_mid_encode_leaves_no_table_nor_descriptor() {
    let tracer = Tracer::new();
    let bomb = Bomb(tracer.fd().try_clone_to_owned().unwrap());
    assert!(panic::catch_unwind(AssertUnwindSafe(|| Datagram::new(&bomb))).is_err());
    drop(bomb);
    // No table is left: a bare encode still refuses a descriptor.
    assert!(encode(&device(tracer.fd())).is_err());
    assert!(tracer.all_closed());
}

/// A message whose encode and decode try a bare `encode` and `decode` of a
/// descriptor field first.
struct Sneaky(OwnedFd);

impl Message for Sneaky {
    const MAX_LEN: usize = 1;
    const MAX_FDS: usize = 1;
}

impl Serialize for Sneaky {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        assert!(encode(&Field(&self.0)).is_err(), "a bare encode took a descriptor");
        fd::serialize(&self.0, serializer)
    }
}

impl<'de> Deserialize<'de> for Sneaky {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        assert!(decode::<Answer>(&device_bytes(0)).is_err(), "a bare decode took a descriptor");
        fd::deserialize(deserializer).map(Sneaky)
    }
}

/// Within a conduit's send or receive, `encode` and `decode` still refuse a
/// descriptor field, and leave the message's own alone.
#[test]
fn a_bare_encode_or_decode_within_a_send_takes_no_descriptor() {
    let (ours, theirs) = Conduit::<Sneaky, Sneaky>::pair().unwrap();
    let tracer = Tracer::new();
    ours.send(&Sneaky(tracer.fd().try_clone_to_owned().unwrap())).unwrap();
    let Sneaky(fd) = theirs.recv().unwrap();
    assert_eq!(write(&fd, b"x"), Ok(1));
    assert_eq!(read(&tracer.read, &mut [0]), Ok(1));
    drop(fd);
    assert!(tracer.all_closed());
}

/// Sends from its drop, at a thread's end, once the thread's table is gone: a
/// message without a descriptor, then one with.
struct AtExit(System, App, mpsc::Sender<(bool, bool)>);

impl Drop for AtExit {
    fn drop(&mut self) {
        let plain = self.0.send(&Answer::Bulk(vec![1])).is_ok() && self.1.recv().is_ok();
        let with_fd = self.0.send(&device(self.0.as_fd())).is_ok();
        self.2.send((plain, with_fd)).unwrap();
    }
}

thread_local! {
    static AT_EXIT: RefCell<Option<AtExit>> = const { RefCell::new(None) };
}

/// Where the thread's locals are gone, a message without a descriptor still goes,
/// and one with a descriptor is an error.
#[test]
fn a_send_at_a_thread_end_has_no_table() {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let (app, system) = pair();
        // Set first, so that it is dropped after the table.
        AT_EXIT.set(Some(AtExit(system, app, tx)));
        let (app, system) = pair();
        system.send(&device(app.as_fd())).unwrap();
    })
    .join()
    .unwrap();
    assert_eq!(rx.recv().unwrap(), (true, false));
}

thread_local! {
    /// The conduit a [`Nested`] sends and receives another message on.
    static INNER: RefCell<Option<(App, System)>> = const { RefCell::new(None) };
}

/// A message whose encode sends a message with a descriptor on another conduit,
/// between its own two, and whose decode receives it.
struct Nested {
    first: OwnedFd,
    last: OwnedFd,
}

impl Message for Nested {
    const MAX_LEN: usize = 2;
    const MAX_FDS: usize = 2;
}

impl Serialize for Nested {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut tuple = serializer.serialize_tuple(2)?;
        tuple.serialize_element(&Field(&self.first))?;
        INNER.with_borrow(|inner| inner.as_ref().unwrap().1.send(&device(self.first.as_fd())).unwrap());
        tuple.serialize_element(&Field(&self.last))?;
        tuple.end()
    }
}

impl<'de> Deserialize<'de> for Nested {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Inner;
        impl<'de> Deserialize<'de> for Inner {
            fn deserialize<D: Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
                let received = INNER.with_borrow(|inner| inner.as_ref().unwrap().0.recv().unwrap());
                assert!(matches!(received, Answer::Device { .. }));
                Ok(Inner)
            }
        }
        #[derive(Deserialize)]
        struct Fields(#[serde(with = "fd")] OwnedFd, Inner, #[serde(with = "fd")] OwnedFd);
        let Fields(first, Inner, last) = Fields::deserialize(deserializer)?;
        Ok(Nested { first, last })
    }
}

/// A send or a receive within another's encode or decode has a table of its own, and
/// the outer one's is back after it.
#[test]
fn a_nested_send_and_receive_keep_their_own_tables() {
    INNER.set(Some(pair()));
    let (ours, theirs) = Conduit::<Nested, Nested>::pair().unwrap();
    let (first, last) = (Tracer::new(), Tracer::new());
    let owned = |tracer: &Tracer| tracer.fd().try_clone_to_owned().unwrap();
    ours.send(&Nested { first: owned(&first), last: owned(&last) }).unwrap();
    let Nested { first: one, last: two } = theirs.recv().unwrap();
    for (fd, tracer) in [(one, &first), (two, &last)] {
        assert_eq!(write(&fd, b"x"), Ok(1));
        assert_eq!(read(&tracer.read, &mut [0]), Ok(1));
    }
    INNER.set(None);
    assert!(first.all_closed() && last.all_closed());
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
    for count in 0..=FDS_CEILING + 4 {
        raw_send(&theirs, &device_bytes(0), &vec![tracer.fd(); count]);
        let got = app.try_recv();
        match count {
            0 => assert!(matches!(got, Err(Error::Decode(DecodeError::MissingFd(0))))),
            1 => assert!(matches!(got, Ok(Some(Answer::Device { .. })))),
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

#[test]
fn what_does_not_show_is_hidden() {
    let ranges = [
        ('\0', '\u{1f}'),
        ('\u{7f}', '\u{9f}'),
        ('\u{ad}', '\u{ad}'),
        ('\u{61c}', '\u{61c}'),
        ('\u{200b}', '\u{200b}'),
        ('\u{200e}', '\u{200f}'),
        ('\u{2028}', '\u{202e}'),
        ('\u{2060}', '\u{206f}'),
        ('\u{feff}', '\u{feff}'),
        ('\u{fff9}', '\u{fffb}'),
        ('\u{e0000}', '\u{e0fff}'),
    ];
    let mut hidden: Vec<(char, char)> = Vec::new();
    for c in ('\0'..=char::MAX).filter(|c| is_hidden(*c)) {
        match hidden.last_mut() {
            Some((_, last)) if *last as u32 + 1 == c as u32 => *last = c,
            _ => hidden.push((c, c)),
        }
    }
    assert_eq!(hidden, ranges);
    // Letters turned the other way, the joiners of a script and of a family, and a red heart.
    assert!(!"¿Größe? אפונה می‌خواهم 👩‍👧 ❤️ 時計".contains(is_hidden));
}
