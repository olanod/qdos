//! The companion's logic, whatever the board: each board crate gives it its I/O, and
//! it builds for the host, where it is tested. So far the link task: a `link` session
//! over a byte stream, given a clock and a session id by the board.

#![no_std]
#![forbid(unsafe_code)]

use core::{
    cell::{Cell, RefCell},
    future::Future,
    num::NonZeroU32,
    time::Duration,
};
use embassy_futures::{
    select::{Either, select},
    yield_now,
};
use embedded_io_async::{Read, Write};
use link::{Decoder, Frame, Session, WIRE_MAX};

/// How often the hello goes out.
pub const PERIOD: Duration = Duration::from_secs(1);
/// How long a hello may take to write. A host that does not read, a closed port or a
/// pulled cable leave a write waiting forever; it is given up on at this point, and
/// the next hello goes out at its time. What the port already took of it may still
/// reach the host late.
pub const WRITE_TIMEOUT: Duration = Duration::from_millis(100);
const _: () = assert!(WRITE_TIMEOUT.as_nanos() < PERIOD.as_nanos());
/// The link is down once the peer has sent no hello for this long: three of its
/// periods, as the SBC's side counts it.
pub const SILENCE: Duration = Duration::from_secs(3);

/// Time as the link task needs it, from an origin of the board's choosing.
pub trait Clock {
    fn now(&self) -> Duration;
    fn sleep_until(&self, at: Duration) -> impl Future<Output = ()>;
}

/// A session id from a source of random words: never 0.
pub fn session_id(mut random: impl FnMut() -> u32) -> NonZeroU32 {
    loop {
        if let Some(id) = NonZeroU32::new(random()) {
            return id;
        }
    }
}

/// This side of the link.
pub struct Link {
    session: RefCell<Session>,
    /// When the peer's latest hello came, on the clock `run` was given.
    heard_at: Cell<Duration>,
}

impl Link {
    /// `id` must be new at each start (see [`Session::new`]).
    pub fn new(id: NonZeroU32, identity: [u8; 32]) -> Self {
        Self { session: RefCell::new(Session::new(id, identity)), heard_at: Cell::new(Duration::ZERO) }
    }

    /// The peer holds our hello, of our version, and has said hello within
    /// [`SILENCE`] of `now`, on the clock `run` was given.
    pub fn is_up(&self, now: Duration) -> bool {
        self.session.borrow().is_up() && now < self.heard_at.get() + SILENCE
    }

    /// Sends a hello now and every [`PERIOD`] after, and takes the peer's frames as
    /// they come, the two independently. Returns when `rx` ends or fails; a write
    /// that fails is given up on, like one that times out.
    pub async fn run<R: Read, W: Write>(&self, rx: R, tx: W, clock: &impl Clock) -> Result<(), R::Error> {
        match select(self.receive(rx, clock), self.send(tx, clock)).await {
            Either::First(ended) => ended,
            Either::Second(never) => match never {},
        }
    }

    async fn receive<R: Read>(&self, mut rx: R, clock: &impl Clock) -> Result<(), R::Error> {
        let ours = self.session.borrow().hello().session;
        let mut decoder = Decoder::new();
        let mut buf = [0; 64];
        loop {
            let n = rx.read(&mut buf).await?;
            if n == 0 {
                return Ok(());
            }
            for &byte in buf.iter().take(n) {
                if let Some(frame) = decoder.push(byte) {
                    // Our own hello, echoed, says nothing of the peer.
                    if matches!(frame, Frame::Hello(hello) if hello.session != ours) {
                        self.heard_at.set(clock.now());
                    }
                    // Nothing to act on yet: no message types, and `is_up` holds the rest.
                    self.session.borrow_mut().receive(frame);
                }
            }
            // A port's read returns at once while it holds bytes, so a writer faster
            // than this loop would keep the hellos, and whatever shares the task, from
            // ever running.
            yield_now().await;
        }
    }

    async fn send<W: Write>(&self, mut tx: W, clock: &impl Clock) -> core::convert::Infallible {
        let mut wire = [0; WIRE_MAX];
        let mut next = clock.now();
        loop {
            clock.sleep_until(next).await;
            let hello = Frame::Hello(self.session.borrow().hello());
            // A hello always encodes. It is shorter than a USB packet, so the board's
            // port sends it whole without a flush. What a write given up on leaves on
            // the wire is cut off by the zero that starts the next frame.
            if let Ok(bytes) = link::encode(hello, &mut wire) {
                select(tx.write_all(bytes), clock.sleep_until(next + WRITE_TIMEOUT)).await;
            }
            // A hello whose time has passed is skipped, not sent late.
            let now = clock.now();
            while next <= now {
                next += PERIOD;
            }
        }
    }
}
