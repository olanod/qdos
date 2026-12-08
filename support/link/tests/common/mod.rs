#![allow(dead_code)] // each test file uses a part

use link::{encode, Decoder, Frame, Hello, WIRE_MAX};
use std::num::NonZeroU32;

/// A frame the decoder returned, owned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Got {
    Hello(Hello),
    Message(Vec<u8>),
}

impl From<Frame<'_>> for Got {
    fn from(frame: Frame<'_>) -> Self {
        match frame {
            Frame::Hello(hello) => Got::Hello(hello),
            Frame::Message(body) => Got::Message(body.to_vec()),
        }
    }
}

impl Got {
    pub fn frame(&self) -> Frame<'_> {
        match self {
            Got::Hello(hello) => Frame::Hello(*hello),
            Got::Message(body) => Frame::Message(body),
        }
    }
}

/// `frame` on the wire, as the crate encodes it.
pub fn wire(frame: Frame<'_>) -> Vec<u8> {
    encode(frame, &mut [0; WIRE_MAX]).unwrap().to_vec()
}

/// Every frame in `stream`, through a new decoder.
pub fn decode(stream: &[u8]) -> Vec<Got> {
    let mut decoder = Decoder::new();
    stream.iter().filter_map(|&b| decoder.push(b).map(Got::from)).collect()
}

pub fn hello(session: u32, heard: u32) -> Hello {
    Hello {
        version: link::VERSION,
        session: NonZeroU32::new(session).unwrap(),
        heard: NonZeroU32::new(heard),
        identity: [0x5A; 32],
    }
}

/// A frame built by the test's own CRC and COBS, which can break every rule the
/// crate's encoder keeps.
pub fn reference_wire(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut raw = [&[kind][..], body].concat();
    raw.extend(reference_crc32(&raw).to_le_bytes());
    [vec![0], reference_cobs(&raw), vec![0]].concat()
}

/// CRC-32 (IEEE) from a table, unlike the crate's.
pub fn reference_crc32(bytes: &[u8]) -> u32 {
    let table: Vec<u32> =
        (0..256u32).map(|i| (0..8).fold(i, |c, _| if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 })).collect();
    !bytes.iter().fold(!0u32, |c, &b| table[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8))
}

/// COBS as Cheshire and Baker describe it: split on zeros, then cut runs at 254.
pub fn reference_cobs(raw: &[u8]) -> Vec<u8> {
    let runs: Vec<&[u8]> = raw.split(|&b| b == 0).collect();
    let mut out = vec![];
    for (i, run) in runs.iter().enumerate() {
        for chunk in run.chunks(254) {
            out.push(chunk.len() as u8 + 1);
            out.extend(chunk);
        }
        // An empty run needs a code, and so does the zero after a run of full chunks.
        let zero_follows = i + 1 < runs.len();
        if run.is_empty() || (zero_follows && run.len() % 254 == 0) {
            out.push(1);
        }
    }
    out
}

/// splitmix64.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn byte(&mut self) -> u8 {
        self.next() as u8
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// True once in `n`.
    pub fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    pub fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.byte()).collect()
    }

    /// Fewer than `max` bytes.
    pub fn some(&mut self, max: usize) -> Vec<u8> {
        (0..self.below(max)).map(|_| self.byte()).collect()
    }
}

/// What the ESP32-S3's ROM prints at reset, as it comes out of the port.
pub const BOOT_TEXT: &[u8] = b"ESP-ROM:esp32s3-20210327\r\nBuild:Mar 27 2021\r\n\
rst:0x1 (POWERON),boot:0x8 (SPI_FAST_FLASH_BOOT)\r\nSPIWP:0xee\r\nmode:DIO, clock div:1\r\n\
load:0x3fce3818,len:0x508\r\nentry 0x403c9880\r\n";
