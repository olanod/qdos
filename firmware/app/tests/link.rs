//! The link task against a fake stream and a fake clock, stepped a millisecond at a
//! time.

use app::{Link, PERIOD, session_id};
use core::{
    cell::{Cell, RefCell},
    convert::Infallible,
    future::poll_fn,
    num::NonZeroU32,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};
use embedded_io_async::{ErrorType, Read, Write};
use link::{Decoder, Frame, Hello, VERSION, WIRE_MAX, encode};
use std::collections::VecDeque;

const STEP: Duration = Duration::from_millis(1);
const ID: u32 = 0x1234_5678;
const PEER: u32 = 0x0BAD_CAFE;
const IDENTITY: [u8; 32] = [0x1D; 32];

/// Both ends of the stream and the time, as the test sees them.
#[derive(Default)]
struct World {
    now: Cell<Duration>,
    /// Bytes for the link to read.
    inbound: RefCell<VecDeque<u8>>,
    /// The stream ends once `inbound` is read.
    closed: Cell<bool>,
    /// The stream is always ready with more noise, as a writer faster than the link.
    flooded: Cell<bool>,
    /// Reads in the current step.
    reads: Cell<u32>,
    /// Each write the link finished, and when.
    written: RefCell<Vec<(Duration, Vec<u8>)>>,
    /// Writes wait for as long as this holds.
    stalled: Cell<bool>,
}

impl app::Clock for World {
    fn now(&self) -> Duration {
        self.now.get()
    }

    async fn sleep_until(&self, at: Duration) {
        poll_fn(|_| if self.now.get() >= at { Poll::Ready(()) } else { Poll::Pending }).await
    }
}

struct Rx<'w>(&'w World);
struct Tx<'w>(&'w World);

impl ErrorType for Rx<'_> {
    type Error = Infallible;
}

impl ErrorType for Tx<'_> {
    type Error = Infallible;
}

impl Read for Rx<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Infallible> {
        let reads = self.0.reads.get() + 1;
        self.0.reads.set(reads);
        // Fails where a link that never yields would hang the test.
        assert!(reads < 1000, "the link reads on and lets nothing else run");
        poll_fn(|_| {
            if self.0.flooded.get() {
                buf.fill(0x55);
                return Poll::Ready(Ok(buf.len()));
            }
            let mut inbound = self.0.inbound.borrow_mut();
            if inbound.is_empty() && !self.0.closed.get() {
                return Poll::Pending;
            }
            let n = buf.len().min(inbound.len());
            for (b, byte) in buf.iter_mut().zip(inbound.drain(..n)) {
                *b = byte;
            }
            Poll::Ready(Ok(n))
        })
        .await
    }
}

impl Write for Tx<'_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Infallible> {
        poll_fn(|_| if self.0.stalled.get() { Poll::Pending } else { Poll::Ready(()) }).await;
        self.0.written.borrow_mut().push((self.0.now.get(), buf.to_vec()));
        Ok(buf.len())
    }

    async fn flush(&mut self) -> Result<(), Infallible> {
        unreachable!("the link does not flush")
    }
}

/// Runs `link` until `end` or until it returns, calling `each` at every step first.
fn drive(link: &Link, world: &World, end: Duration, mut each: impl FnMut(Duration)) -> Option<Result<(), Infallible>> {
    let mut run = pin!(link.run(Rx(world), Tx(world), world));
    let mut cx = Context::from_waker(Waker::noop());
    while world.now.get() <= end {
        world.reads.set(0);
        each(world.now.get());
        if let Poll::Ready(ended) = run.as_mut().poll(&mut cx) {
            return Some(ended);
        }
        world.now.set(world.now.get() + STEP);
    }
    None
}

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

fn id(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).unwrap()
}

fn link() -> Link {
    Link::new(id(ID), IDENTITY)
}

fn peer_hello(heard: Option<NonZeroU32>) -> Vec<u8> {
    encoded(Hello { version: VERSION, session: id(PEER), heard, identity: [0xEE; 32] })
}

/// Our own latest hello, as an echo brings it back.
fn echo() -> Vec<u8> {
    encoded(Hello { version: VERSION, session: id(ID), heard: Some(id(PEER)), identity: IDENTITY })
}

fn encoded(hello: Hello) -> Vec<u8> {
    encode(Frame::Hello(hello), &mut [0; WIRE_MAX]).unwrap().to_vec()
}

/// The hellos the link wrote, and when, each whole in one write.
fn hellos(world: &World) -> Vec<(Duration, Hello)> {
    let mut decoder = Decoder::new();
    let written = world.written.borrow();
    written
        .iter()
        .map(|(at, bytes)| {
            let frames: Vec<_> = bytes
                .iter()
                .filter_map(|&b| match decoder.push(b)? {
                    Frame::Hello(hello) => Some(Some(hello)),
                    Frame::Message(_) => Some(None),
                })
                .collect();
            match frames[..] {
                [Some(hello)] => (*at, hello),
                _ => panic!("a write that is not one hello: {frames:?}"),
            }
        })
        .collect()
}

fn times(hellos: &[(Duration, Hello)]) -> Vec<Duration> {
    hellos.iter().map(|(at, _)| *at).collect()
}

#[test]
fn a_hello_at_start_and_every_period() {
    let (link, world) = (link(), World::default());
    assert_eq!(drive(&link, &world, ms(5500), |_| {}), None);
    let hellos = hellos(&world);
    assert_eq!(times(&hellos), (0..6).map(|n| PERIOD * n).collect::<Vec<_>>());
    for (_, hello) in hellos {
        assert_eq!(hello, Hello { version: VERSION, session: id(ID), heard: None, identity: IDENTITY });
    }
    assert!(!link.is_up(world.now.get()));
}

#[test]
fn up_once_a_peer_hello_has_heard_us() {
    let (link, world) = (link(), World::default());
    let mut up = vec![];
    drive(&link, &world, ms(3500), |now| {
        let inject = |bytes: &[u8]| world.inbound.borrow_mut().extend(bytes);
        if now == ms(500) {
            // Boot text first, as the ROM prints it.
            inject(b"ESP-ROM:esp32s3-20210327\r\n");
            inject(&peer_hello(None));
        }
        if now == ms(1500) {
            inject(&peer_hello(Some(id(ID))));
        }
        up.push((now, link.is_up(now)));
    });
    let heard: Vec<_> = hellos(&world).iter().map(|(at, h)| (*at, h.heard)).collect();
    assert_eq!(heard, [(ms(0), None), (ms(1000), Some(id(PEER))), (ms(2000), Some(id(PEER))), (ms(3000), Some(id(PEER)))]);
    // Up from the step after the peer's hello arrived.
    let first_up = up.iter().find(|(_, up)| *up).map(|(at, _)| *at);
    assert_eq!(first_up, Some(ms(1501)));
    assert!(up.iter().skip_while(|(at, _)| *at < ms(1501)).all(|(_, up)| *up));
}

#[test]
fn a_write_that_never_ends_stalls_nothing() {
    let (link, world) = (link(), World::default());
    world.stalled.set(true);
    let mut up_while_stalled = false;
    drive(&link, &world, ms(5500), |now| {
        if now == ms(1500) {
            world.inbound.borrow_mut().extend(peer_hello(Some(id(ID))));
        }
        if now == ms(3500) {
            up_while_stalled = link.is_up(now);
            world.stalled.set(false);
        }
    });
    // Frames were taken while every write hung.
    assert!(up_while_stalled);
    // The hellos of 0 to 3 s were dropped, not sent late; the next ones are on time.
    assert_eq!(times(&hellos(&world)), [ms(4000), ms(5000)]);
}

#[test]
fn down_after_three_periods_without_a_peer_hello_and_up_again_when_they_resume() {
    let (link, world) = (link(), World::default());
    let mut up = vec![(ms(0), false)];
    drive(&link, &world, ms(9000), |now| {
        let inject = |bytes: &[u8]| world.inbound.borrow_mut().extend(bytes);
        if [500, 1500, 2500, 7000, 8000].map(ms).contains(&now) {
            inject(&peer_hello(Some(id(ID))));
        }
        // Our own, echoed: no hello of the peer's.
        if now == ms(4000) {
            inject(&echo());
        }
        if up.last().is_some_and(|(_, up)| *up != link.is_up(now)) {
            up.push((now, link.is_up(now)));
        }
    });
    // Up from the step after a hello, and down 3 s after the last one, at 5.5 s.
    assert_eq!(up, [(ms(0), false), (ms(501), true), (ms(5500), false), (ms(7001), true)]);
}

#[test]
fn a_reader_that_is_always_ready_stalls_no_hello() {
    let (link, world) = (link(), World::default());
    world.flooded.set(true);
    assert_eq!(drive(&link, &world, ms(5500), |_| {}), None);
    assert_eq!(times(&hellos(&world)), (0..6).map(|n| PERIOD * n).collect::<Vec<_>>());
}

#[test]
fn run_returns_when_the_stream_ends() {
    let (link, world) = (link(), World::default());
    let ended = drive(&link, &world, ms(5000), |now| {
        if now == ms(2500) {
            world.closed.set(true);
        }
    });
    assert_eq!(ended, Some(Ok(())));
    assert_eq!(world.now.get(), ms(2500));
}

#[test]
fn a_session_id_is_never_0() {
    let mut words = [0, 0, 7, 9].into_iter();
    assert_eq!(session_id(|| words.next().unwrap()), id(7));
}
