//! The EAPOL-Key frame (IEEE 802.11, 12.7.2): a header of 4 bytes, a fixed part of 95, and its
//! data. Numbers are in big-endian order.

use crate::{Nonce, Way};

/// What a frame is for: bits of its field "key information".
pub const PAIRWISE: u16 = 1 << 3;
pub const INSTALL: u16 = 1 << 6;
pub const ACK: u16 = 1 << 7;
pub const MIC: u16 = 1 << 8;
pub const SECURE: u16 = 1 << 9;
pub const ENCRYPTED: u16 = 1 << 12;
/// The access point sends neither of these: an error, and our wish for new keys.
const ERROR: u16 = 1 << 10;
const REQUEST: u16 = 1 << 11;
const KNOWN: u16 = PAIRWISE | INSTALL | ACK | MIC | SECURE | ERROR | REQUEST | ENCRYPTED;

/// The low bits tell how the MIC and the encryption are made: with HMAC-SHA-1 and AES key wrap,
/// or as the way says by which each side has the network's key.
const VERSION: u16 = 7;

impl Way {
    pub(super) fn version(self) -> u16 {
        match self {
            Way::Wpa2 => 2,
            Way::Wpa3 => 0,
        }
    }
}

/// In the header: a frame with a key, and in its fixed part: one of RSN.
const EAPOL_KEY: u8 = 3;
const RSN_KEY: u8 = 2;

/// How long a frame without data is.
pub const FIXED: usize = 4 + 95;
/// Where the MIC is in the whole frame.
const MIC_AT: usize = 81;

/// A frame of the access point.
pub struct Frame<'a> {
    way: Way,
    whole: &'a [u8],
    pub info: u16,
    /// Grows with each frame that it sends.
    pub count: u64,
    pub nonce: &'a Nonce,
    /// The count of the last frame to all that it sent with the key in the data.
    pub received: &'a [u8; 6],
    pub mic: &'a [u8; 16],
    pub data: &'a [u8],
}

impl<'a> Frame<'a> {
    /// None if it isn't one of the network's `way`, or shorter than it says. What follows it is left
    /// out: a short frame is filled up on its way.
    pub fn read(way: Way, bytes: &'a [u8]) -> Option<Self> {
        let (&[_, kind, high, low], _) = bytes.split_first_chunk()?;
        let whole = bytes.get(..4 + usize::from(u16::from_be_bytes([high, low])))?;
        let (&[descriptor, high, low, _, _], rest) = whole.get(4..)?.split_first_chunk()?;
        let info = u16::from_be_bytes([high, low]);
        let (count, rest) = rest.split_first_chunk()?;
        let (nonce, rest) = rest.split_first_chunk()?;
        let (_iv, rest) = rest.split_first_chunk::<16>()?;
        let (received, rest) = rest.split_first_chunk()?;
        let (_reserved, rest) = rest.split_first_chunk::<10>()?;
        let (mic, rest) = rest.split_first_chunk()?;
        let (len, rest) = rest.split_first_chunk()?;
        let data = rest.get(..u16::from_be_bytes(*len).into())?;
        let count = u64::from_be_bytes(*count);
        let ours = kind == EAPOL_KEY && descriptor == RSN_KEY && info & VERSION == way.version();
        ours.then_some(Self { way, whole, info: info & KNOWN, count, nonce, received, mic, data })
    }

    /// The frame without its MIC.
    pub fn around_mic(&self) -> [&'a [u8]; 2] {
        [self.whole.get(..MIC_AT), self.whole.get(MIC_AT + 16..)].map(Option::unwrap_or_default)
    }

    /// An answer to it, whose MIC `confirm` makes of the answer with zeros in its place.
    pub fn answer(&self, info: u16, nonce: &Nonce, data: &[u8], confirm: impl FnOnce(&[u8], &mut [u8; 16])) -> Vec<u8> {
        let (info, len) = (info | self.way.version(), data.len() as u16);
        let make = |mic: &[u8; 16]| {
            // Version 1 in the header, which every access point takes.
            let header = [&[1, EAPOL_KEY][..], &(FIXED as u16 - 4 + len).to_be_bytes(), &[RSN_KEY], &info.to_be_bytes(), &[0; 2]];
            let fixed = [&self.count.to_be_bytes()[..], nonce, &[0; 16 + 8 + 8], mic, &len.to_be_bytes()];
            [&header.concat(), &fixed.concat(), data].concat()
        };
        let mut mic = [0; 16];
        confirm(&make(&[0; 16]), &mut mic);
        make(&mic)
    }
}
