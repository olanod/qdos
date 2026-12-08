//! The link between the SBC and its companion microcontroller: frames over a byte
//! stream, the hello that opens a session, and the session's rules
//! (`docs/how-it-works.md`, "The companion").
//!
//! A frame on the wire:
//!
//! | bytes | content |
//! |---|---|
//! | 1 | `0x00` |
//! | at most 256 | the COBS encoding of: kind (1 byte), body, and the CRC-32 (IEEE) of kind and body, 4 bytes little-endian |
//! | 1 | `0x00` |
//!
//! The chip's ROM prints its boot text into the same stream, and either side can reset
//! mid-frame: the zero in front of each frame cuts off what came before, and whatever
//! does not decode and check is skipped. The limit is on the decoded frame, at most
//! 254 bytes, all of which encode to at most 256.
//!
//! Kind 1 is a [`Hello`], kind 2 a message, whose body this crate does not read. Other
//! kinds are skipped, which leaves room for later ones. A [`Session`] ignores a hello
//! with its own session id: its own, echoed back by a tty that is not yet raw.

#![no_std]
#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod session;

pub use session::{Event, Session};

use core::{
    fmt, iter,
    num::{NonZeroU32, NonZeroU8},
};

/// The protocol version a hello carries. Messages pass only between equal versions.
pub const VERSION: u16 = 1;
/// The longest message body.
pub const BODY_MAX: usize = RAW_MAX - 1 - 4;
/// What [`encode`] may write: a frame and its two zeros.
pub const WIRE_MAX: usize = FRAME_MAX + 2;

/// The longest encoded frame, without its zeros.
const FRAME_MAX: usize = 256;
/// The longest decoded frame: kind, body and CRC.
const RAW_MAX: usize = 254;
// The largest that always encodes within FRAME_MAX.
const _: () = assert!(cobs_max(RAW_MAX) <= FRAME_MAX && cobs_max(RAW_MAX + 1) > FRAME_MAX);

/// COBS adds a byte, and another for each further 254.
const fn cobs_max(n: usize) -> usize {
    n + 1 + n.saturating_sub(1) / 254
}

const HELLO: u8 = 1;
const MESSAGE: u8 = 2;
const MAGIC: [u8; 4] = *b"QDLK";
const HELLO_LEN: usize = 4 + 2 + 4 + 4 + 32;

/// A frame that decoded and checked, or one to send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame<'a> {
    Hello(Hello),
    /// A message's body, at most [`BODY_MAX`] bytes.
    Message(&'a [u8]),
}

/// The frame each side sends when it starts and then every period. Its layout is
/// frozen, so that the SBC can read the identity of any firmware:
///
/// | bytes | content |
/// |---|---|
/// | 4 | `QDLK` |
/// | 2 | version, little-endian |
/// | 4 | the sender's session id, little-endian, never 0 |
/// | 4 | the session id of the last hello the sender received, little-endian, 0 for none |
/// | 32 | identity |
///
/// A hello of another length or magic, or with a session id of 0, is a bad frame. One of
/// another version is still a hello.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hello {
    pub version: u16,
    /// Chosen at random when the sender starts.
    pub session: NonZeroU32,
    /// The session id of the last hello the sender received.
    pub heard: Option<NonZeroU32>,
    /// Opaque here: the MCU sends the hash of its firmware image.
    pub identity: [u8; 32],
}

impl Hello {
    fn to_bytes(self) -> [u8; HELLO_LEN] {
        let [q, d, l, k] = MAGIC;
        let [v0, v1] = self.version.to_le_bytes();
        let [s0, s1, s2, s3] = self.session.get().to_le_bytes();
        let [h0, h1, h2, h3] = self.heard.map_or(0, NonZeroU32::get).to_le_bytes();
        let head = [q, d, l, k, v0, v1, s0, s1, s2, s3, h0, h1, h2, h3];
        let mut out = [0; HELLO_LEN];
        for (o, b) in out.iter_mut().zip(head.iter().chain(&self.identity)) {
            *o = *b;
        }
        out
    }

    fn parse(body: &[u8]) -> Option<Self> {
        let &[q, d, l, k, v0, v1, s0, s1, s2, s3, h0, h1, h2, h3, ref identity @ ..] =
            <&[u8; HELLO_LEN]>::try_from(body).ok()?;
        (MAGIC == [q, d, l, k]).then_some(Self {
            version: u16::from_le_bytes([v0, v1]),
            session: NonZeroU32::new(u32::from_le_bytes([s0, s1, s2, s3]))?,
            heard: NonZeroU32::new(u32::from_le_bytes([h0, h1, h2, h3])),
            identity: *identity,
        })
    }
}

/// A message body longer than [`BODY_MAX`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLong;

impl fmt::Display for TooLong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a message body is at most {BODY_MAX} bytes")
    }
}

impl core::error::Error for TooLong {}

/// Encodes `frame` with its zeros into `out`, and returns the bytes to write.
pub fn encode<'o>(frame: Frame<'_>, out: &'o mut [u8; WIRE_MAX]) -> Result<&'o [u8], TooLong> {
    let hello;
    let (kind, body) = match frame {
        Frame::Hello(h) => {
            hello = h.to_bytes();
            (HELLO, hello.as_slice())
        }
        Frame::Message(body) if body.len() <= BODY_MAX => (MESSAGE, body),
        Frame::Message(_) => return Err(TooLong),
    };
    let crc = crc32(iter::once(&kind).chain(body)).to_le_bytes();
    // Cannot fail: a body within BODY_MAX fits WIRE_MAX.
    stuff(iter::once(&kind).chain(body).chain(&crc), out).ok_or(TooLong)
}

/// Reads frames from a byte stream into a buffer of one frame.
pub struct Decoder {
    buf: [u8; RAW_MAX],
    len: usize,
    /// Bytes left in the current COBS block: 0 when the next byte is a code.
    left: u8,
    /// The current block ends in a zero, if another block follows.
    zero: bool,
    /// Too long: skip to the next zero.
    skip: bool,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    pub const fn new() -> Self {
        Self { buf: [0; RAW_MAX], len: 0, left: 0, zero: false, skip: false }
    }

    /// Takes the next byte of the stream; a zero ends a frame, which is returned if it
    /// checks.
    pub fn push(&mut self, byte: u8) -> Option<Frame<'_>> {
        match NonZeroU8::new(byte) {
            Some(byte) => {
                self.unstuff(byte);
                None
            }
            None => parse(self.finish()?),
        }
    }

    fn unstuff(&mut self, byte: NonZeroU8) {
        if let Some(left) = self.left.checked_sub(1) {
            self.left = left;
            self.put(byte.get());
        } else {
            if self.zero {
                self.put(0);
            }
            self.left = byte.get() - 1;
            self.zero = byte.get() != 0xFF;
        }
    }

    fn put(&mut self, byte: u8) {
        match self.buf.get_mut(self.len) {
            Some(slot) if !self.skip => {
                *slot = byte;
                self.len += 1;
            }
            _ => self.skip = true,
        }
    }

    /// The frame since the last zero, if it fit and its last block is whole; resets.
    fn finish(&mut self) -> Option<&[u8]> {
        let whole = !self.skip && self.left == 0;
        let len = core::mem::take(&mut self.len);
        (self.left, self.zero, self.skip) = (0, false, false);
        self.buf.get(..len).filter(|_| whole)
    }
}

fn parse(raw: &[u8]) -> Option<Frame<'_>> {
    let (data, crc) = raw.split_last_chunk::<4>()?;
    if crc32(data) != u32::from_le_bytes(*crc) {
        return None;
    }
    match data.split_first()? {
        (&HELLO, body) => Hello::parse(body).map(Frame::Hello),
        (&MESSAGE, body) => Some(Frame::Message(body)),
        _ => None,
    }
}

/// CRC-32 (IEEE): reflected, polynomial `0xEDB88320`. Bitwise, since frames are short
/// and a table would cost the MCU a kilobyte.
fn crc32<'a>(bytes: impl IntoIterator<Item = &'a u8>) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// COBS-encodes `bytes` between two zeros into `out`; `None` if it does not fit.
fn stuff<'o, 'a>(bytes: impl IntoIterator<Item = &'a u8>, out: &'o mut [u8]) -> Option<&'o [u8]> {
    *out.first_mut()? = 0;
    // Where the current block's code goes, once its length is known.
    let (mut code_at, mut code, mut end) = (1, 1u8, 2);
    for &b in bytes {
        // A full block ends without a zero, and only once a byte follows it.
        if code == 0xFF {
            *out.get_mut(code_at)? = code;
            (code_at, code, end) = (end, 1, end + 1);
        }
        if b == 0 {
            *out.get_mut(code_at)? = code;
            (code_at, code, end) = (end, 1, end + 1);
        } else {
            *out.get_mut(end)? = b;
            (code, end) = (code + 1, end + 1);
        }
    }
    *out.get_mut(code_at)? = code;
    *out.get_mut(end)? = 0;
    let out: &[u8] = out;
    out.get(..=end)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::{vec, vec::Vec};

    #[test]
    fn crc32_vectors() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"a"), 0xE8B7_BE43);
        assert_eq!(crc32(b"The quick brown fox jumps over the lazy dog"), 0x414F_A339);
    }

    /// `n` bytes counting up from `first`.
    fn run(first: u8, n: usize) -> Vec<u8> {
        (0..n).map(|i| first.wrapping_add(i as u8)).collect()
    }

    fn unstuff(encoded: &[u8]) -> Option<Vec<u8>> {
        let mut decoder = Decoder::new();
        encoded.iter().for_each(|&b| decoder.unstuff(NonZeroU8::new(b).unwrap()));
        decoder.finish().map(<[u8]>::to_vec)
    }

    /// The examples of the COBS article on Wikipedia, which follow Cheshire and Baker: a
    /// full block at the end gets no empty block after it.
    #[test]
    fn cobs_vectors() {
        let cases = [
            (vec![0x00], vec![0x01, 0x01]),
            (vec![0x00, 0x00], vec![0x01, 0x01, 0x01]),
            (vec![0x00, 0x11, 0x00], vec![0x01, 0x02, 0x11, 0x01]),
            (vec![0x11, 0x22, 0x00, 0x33], vec![0x03, 0x11, 0x22, 0x02, 0x33]),
            (vec![0x11, 0x22, 0x33, 0x44], vec![0x05, 0x11, 0x22, 0x33, 0x44]),
            (vec![0x11, 0x00, 0x00, 0x00], vec![0x02, 0x11, 0x01, 0x01, 0x01]),
            (run(1, 254), [&[0xFF][..], &run(1, 254)].concat()),
            (run(0, 255), [&[0x01, 0xFF][..], &run(1, 254)].concat()),
            (run(1, 255), [&[0xFF][..], &run(1, 254), &[0x02, 0xFF]].concat()),
            (run(2, 255), [&[0xFF][..], &run(2, 254), &[0x01, 0x01]].concat()),
            (run(3, 255), [&[0xFE][..], &run(3, 253), &[0x02, 0x01]].concat()),
        ];
        for (raw, encoded) in &cases {
            let head = &raw[..raw.len().min(4)];
            let mut out = [0xAA; 300];
            assert_eq!(stuff(raw, &mut out).unwrap(), [&[0][..], encoded, &[0]].concat(), "encoding {head:02x?}");
            assert!(encoded.len() <= cobs_max(raw.len()));
            // The decoder holds RAW_MAX bytes: the longer vectors do not fit.
            let expected = (raw.len() <= RAW_MAX).then_some(raw);
            assert_eq!(unstuff(encoded).as_ref(), expected, "decoding {head:02x?}");
        }
    }

    /// The encoding that ends a full block with an empty one decodes the same; a cut
    /// block decodes to nothing.
    #[test]
    fn a_trailing_empty_block_is_read_and_a_cut_one_is_not() {
        assert_eq!(unstuff(&[&[0xFF][..], &run(1, 254), &[0x01]].concat()), Some(run(1, 254)));
        assert_eq!(unstuff(&[0x05, 0x11, 0x22, 0x33]), None);
        assert_eq!(unstuff(&[0x02]), None);
    }

    #[test]
    fn stuff_refuses_a_short_buffer() {
        for len in 0..6 {
            assert_eq!(stuff(&[0x11, 0x22, 0x33], &mut vec![0; len]), None, "{len}");
        }
        assert_eq!(stuff(&[0x11, 0x22, 0x33], &mut [0; 6]), Some(&[0, 4, 0x11, 0x22, 0x33, 0][..]));
    }
}
