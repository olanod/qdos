//! The companion process: the SBC's end of the link to the companion MCU
//! (`docs/how-it-works.md`, "The companion"). The system process starts it with the MCU's
//! serial device, raw, as [`TTY_FD`] and a socket to itself as [`SYSTEM_FD`], and
//! nothing else. It runs a `link` session over the device and tells the system
//! process, as one postcard [`Report`] per datagram, what it learns of the peer.
//! When the system sends it a [`Command`] with a firmware's descriptor, it writes
//! that firmware into the MCU through the chip's ROM ([`flash`]), and then runs a
//! new session.
//!
//! [`Link`] is that session with its clock: bytes and the time in, hellos and reports
//! out, with no I/O of its own.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod device;
mod flash;

pub use device::Device;
pub use flash::{Command, Fault, IMAGE_MAX, flash, read_image};

use std::{
    num::NonZeroU32,
    os::fd::RawFd,
    time::{Duration, Instant},
};

use conduits::Conduit;
use link::{Decoder, Event, Frame, Hello, Session, WIRE_MAX};
use serde::{Deserialize, Serialize};

/// Where an image carries the MCU's firmware, if it carries one, and the size in
/// bytes, in decimal, of the flash of the board's MCU: qdboot packs them and the
/// system process reads them.
pub const FIRMWARE: &str = "/lib/firmware/qdos/companion.bin";
pub const FLASH_SIZE: &str = "/etc/qdos/companion-flash";

/// The MCU's tty, raw, in the companion process.
pub const TTY_FD: RawFd = 3;
/// Its socket to the system process: a `SOCK_SEQPACKET` pair.
pub const SYSTEM_FD: RawFd = 4;

/// A hello goes out at the start and then every period, as the link's rules have it.
pub const PERIOD: Duration = Duration::from_secs(1);
/// The peer is silent once it has sent no hello for this long: three of its periods.
/// The link is USB, which loses nothing, so one missing hello already means trouble;
/// three leave room for the two clocks' drift and a peer busy for a moment, and
/// still tell the system within a few seconds. A peer that restarts is no silence:
/// its new session id says so at once.
pub const SILENCE: Duration = Duration::from_secs(3);
/// The reports one period may carry. A peer that changes what it says with every
/// frame gets the system this many lines a period, each the latest state.
const BURST: u8 = 4;

/// The SBC's identity in its hello. Not yet defined: zeros.
pub const IDENTITY: [u8; 32] = [0; 32];

/// What the companion tells the system process. Each says how the link is now; the
/// latest wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Report {
    /// A new peer's hello: the MCU started or restarted, or changed version or
    /// identity. The link is down until [`Report::Up`].
    Hello { version: u16, identity: [u8; 32] },
    /// The peer holds our hello, and is of our version: it takes our messages.
    Up,
    /// The peer is heard, but no longer holds our hello.
    Down,
    /// No hello for [`SILENCE`], since the start or since the last one.
    Silent,
    /// A [`Command::Flash`] came: the flash begins, before anything else is done.
    Flashing,
    /// The firmware was written, its MD5 checked, and the chip reset into it.
    Flashed,
    /// The flash failed.
    FlashFailed(Fault),
}

impl conduits::Message for Report {
    /// A variant, a version of up to 3 bytes, and 32 bytes of identity.
    const MAX_LEN: usize = 36;
}

/// The companion's end of its socket to the system process.
pub type CompanionEnd = Conduit<Report, Command>;
/// The system's end of its socket to the companion.
pub type SystemEnd = Conduit<Command, Report>;

/// How the link stands, as the system is to know it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Down,
    Up,
    Silent,
}

/// The SBC's end of the link, with its clock.
pub struct Link {
    session: Session,
    decoder: Decoder,
    /// When the next hello is due.
    next_hello: Instant,
    /// The last hello heard, or the start.
    heard_at: Instant,
    silent: bool,
    /// The latest peer's hello, and how many peers were heard.
    peer: Option<Hello>,
    peers: u32,
    /// What the system was told: of how many peers, and the state.
    told: (u32, State),
    /// Reports left in this period.
    budget: u8,
}

impl Link {
    /// Starts a session with `id`, new at each start, at `now`.
    pub fn new(id: NonZeroU32, now: Instant) -> Self {
        Self {
            session: Session::new(id, IDENTITY),
            decoder: Decoder::new(),
            next_hello: now,
            heard_at: now,
            silent: false,
            peer: None,
            peers: 0,
            told: (0, State::Down),
            budget: BURST,
        }
    }

    /// When [`Link::tick`] is next due.
    pub fn deadline(&self) -> Instant {
        match self.silent {
            true => self.next_hello,
            false => self.next_hello.min(self.heard_at + SILENCE),
        }
    }

    /// Takes the bytes read from the tty at `now`, and passes what the system is to
    /// be told to `report`. Whatever does not decode is skipped, and only hellos
    /// mean anything yet: no message is defined. A hello with our own session id is
    /// our own, echoed by a tty not yet raw: it is not heard.
    pub fn receive(&mut self, bytes: &[u8], now: Instant, mut report: impl FnMut(Report)) {
        let ours = self.session.hello().session;
        for &byte in bytes {
            let Some(Frame::Hello(hello)) = self.decoder.push(byte) else { continue };
            if hello.session == ours {
                continue;
            }
            (self.heard_at, self.silent) = (now, false);
            if let Some(Event::Peer { hello, .. }) = self.session.receive(Frame::Hello(hello)) {
                self.peer = Some(hello);
                self.peers = self.peers.wrapping_add(1);
            }
        }
        self.flush(&mut report);
    }

    /// At [`Link::deadline`] or later: notices silence, passes what the system is
    /// to be told to `report`, and returns the hello to write, encoded into `out`,
    /// if one is due.
    pub fn tick<'o>(
        &mut self,
        now: Instant,
        out: &'o mut [u8; WIRE_MAX],
        mut report: impl FnMut(Report),
    ) -> Option<&'o [u8]> {
        if now >= self.heard_at + SILENCE {
            self.silent = true;
        }
        let hello = (now >= self.next_hello).then(|| {
            // At the period, whenever it was called; one hello for periods missed.
            self.next_hello += PERIOD;
            if self.next_hello <= now {
                self.next_hello = now + PERIOD;
            }
            self.budget = BURST;
            link::encode(Frame::Hello(self.session.hello()), out).ok()
        });
        self.flush(&mut report);
        hello.flatten()
    }

    /// Tells the system what changed since it was last told, within the budget: a
    /// new peer first, then the state.
    fn flush(&mut self, report: &mut impl FnMut(Report)) {
        let state = match (self.silent, self.session.is_up()) {
            (true, _) => State::Silent,
            (false, true) => State::Up,
            (false, false) => State::Down,
        };
        if let Some(hello) = self.peer
            && self.told.0 != self.peers
            && self.spend()
        {
            report(Report::Hello { version: hello.version, identity: hello.identity });
            self.told = (self.peers, State::Down);
        }
        if self.told.0 == self.peers && self.told.1 != state && self.spend() {
            report(match state {
                State::Down => Report::Down,
                State::Up => Report::Up,
                State::Silent => Report::Silent,
            });
            self.told.1 = state;
        }
    }

    fn spend(&mut self) -> bool {
        self.budget.checked_sub(1).map(|left| self.budget = left).is_some()
    }
}

#[cfg(test)]
mod tests;
