//! The A/B boot state that the U-Boot script and our Rust code both read and write.
//!
//! Two copies of a [`State`] live in two [`env`] blobs. The valid copy with the higher
//! `seq` is current, and every write goes to the other copy with `seq + 1`, so a torn
//! write never loses the last good state. [`Copies`] holds that rule.

#![no_std]
#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod env;

use core::fmt;

use env::Blob;

/// A boot slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    A,
    B,
}

impl Slot {
    /// `A` or `B`, as the state and the kernel command line spell it.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "A" => Some(Self::A),
            "B" => Some(Self::B),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
        }
    }
}

impl fmt::Display for Slot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The state's counter, stored as lowercase hex without a prefix, as U-Boot's `setexpr`
/// writes it.
///
/// It stops at [`Seq::MAX`] = `0x7fffffff`: the script compares with `test 0x… -gt 0x…`,
/// a signed `long`, which is 32 bits on a 32-bit U-Boot, so larger values would not
/// order the same way there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Seq(u32);

impl Seq {
    /// The largest counter value.
    pub const MAX: Self = Self(i32::MAX as u32);

    /// `n` as a counter, or `None` above [`Seq::MAX`].
    pub const fn new(n: u32) -> Option<Self> {
        if n <= Self::MAX.0 {
            Some(Self(n))
        } else {
            None
        }
    }

    /// The counter's value.
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Parses non-empty hex digits of either case, leading zeros allowed.
    pub fn from_hex(s: &str) -> Option<Self> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(s, 16).ok().and_then(Self::new)
    }

    fn next(self) -> Option<Self> {
        Self::new(self.0 + 1)
    }

    /// The counter in lowercase hex without leading zeros, written to `buf`.
    fn to_hex(self, buf: &mut [u8; 8]) -> &[u8] {
        for (shift, digit) in (0..32).step_by(4).rev().zip(buf.iter_mut()) {
            let nibble = (self.0 >> shift) as u8 & 0xf;
            *digit = if nibble < 10 { b'0' + nibble } else { b'a' + nibble - 10 };
        }
        let mut digits = buf.as_slice();
        while let [b'0', rest @ ..] = digits
            && !rest.is_empty()
        {
            digits = rest;
        }
        digits
    }
}

/// The contents of one copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    /// Orders the copies: the higher one is current.
    pub seq: Seq,
    /// The committed slot.
    pub slot: Slot,
    /// The slot to boot next; differs from `slot` while a trial is pending.
    pub next: Slot,
}

impl State {
    /// Decodes one copy, or returns `None` when it is invalid: a CRC mismatch, a blob
    /// [`env::decode`] rejects, or a `seq`, `slot` or `next` that is missing or out of
    /// range. As in the script's whitelisted import, other variables are ignored and the
    /// first of a repeated one counts.
    pub fn decode(blob: &Blob) -> Option<Self> {
        let (mut seq, mut slot, mut next) = (None, None, None);
        for (key, value) in env::decode(blob)? {
            match key {
                "seq" => seq = seq.or(Some(value)),
                "slot" => slot = slot.or(Some(value)),
                "next" => next = next.or(Some(value)),
                _ => {}
            }
        }
        Some(Self {
            seq: Seq::from_hex(seq?)?,
            slot: Slot::parse(slot?)?,
            next: Slot::parse(next?)?,
        })
    }

    /// Encodes the state as one copy, byte for byte as U-Boot's `env export -c` would.
    pub fn encode(&self) -> Blob {
        let mut hex = [0; 8];
        env::write([
            ("next", self.next.as_str().as_bytes()),
            ("seq", self.seq.to_hex(&mut hex)),
            ("slot", self.slot.as_str().as_bytes()),
        ])
    }
}

/// One of the two copies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    First,
    Second,
}

impl Position {
    fn other(self) -> Self {
        match self {
            Self::First => Self::Second,
            Self::Second => Self::First,
        }
    }
}

/// What the two copies say, as the boot script chooses between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Copies {
    current: Option<(Position, State)>,
}

impl Copies {
    /// Reads both copies. The current one is the valid copy with the higher `seq`; a tie
    /// goes to the first.
    pub fn read(first: &Blob, second: &Blob) -> Self {
        let current = match (State::decode(first), State::decode(second)) {
            (Some(a), Some(b)) if b.seq > a.seq => Some((Position::Second, b)),
            (Some(a), _) => Some((Position::First, a)),
            (None, Some(b)) => Some((Position::Second, b)),
            (None, None) => None,
        };
        Self { current }
    }

    /// The current copy and its state, or `None` when neither copy is valid: the state
    /// is lost.
    pub fn current(&self) -> Option<(Position, State)> {
        self.current
    }

    /// Plans the write of a new `slot` and `next`: to the copy that is not current, with
    /// the current `seq + 1`. With the state lost, it goes to the first copy with `seq` 1.
    pub fn write(&self, slot: Slot, next: Slot) -> Result<Write, SeqExhausted> {
        let (position, seq) = match self.current {
            Some((at, state)) => (at.other(), state.seq.next().ok_or(SeqExhausted)?),
            None => (Position::First, Seq(1)),
        };
        let state = State { seq, slot, next };
        Ok(Write {
            position,
            state,
            blob: state.encode(),
        })
    }
}

/// A planned write: `blob`, the encoding of `state`, goes to the copy at `position`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Write {
    /// The copy to overwrite.
    pub position: Position,
    /// The new state, whose `seq` the arming side may need to remember.
    pub state: State,
    /// The bytes to write.
    pub blob: Blob,
}

/// The current `seq` is [`Seq::MAX`], so no write can supersede it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeqExhausted;

impl fmt::Display for SeqExhausted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("boot state seq is at its maximum")
    }
}

impl core::error::Error for SeqExhausted {}
