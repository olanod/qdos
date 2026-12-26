//! What access points say of themselves, and the process that reads it. Anyone in reach
//! can send such bytes, so the system process doesn't look at them: it hands each [`Entry`]
//! of a scan to a process without rights ([`SYSTEM_FD`]), which answers with the network's
//! name and how it is secured ([`Answer`]).
//!
//! An entry's elements are those of IEEE 802.11: a kind and a length, a byte each, and as
//! many bytes.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::{iter, os::fd::RawFd};

use conduits::{Conduit, Message};
use serde::{Deserialize, Serialize};

/// The reader's socket to the system process, which is all that it has.
pub const SYSTEM_FD: RawFd = 3;
/// The system's end of that socket.
pub type SystemEnd = Conduit<Entry, Answer>;
/// The reader's end of it.
pub type ReaderEnd = Conduit<Answer, Entry>;

/// The most bytes of elements that an entry may have: over three times what a beacon holds.
pub const ELEMENTS_MAX: usize = 8 << 10;
/// The longest name of a network.
const NAME_MAX: usize = 32;

/// An access point as a scan heard it.
#[derive(Debug, Serialize, Deserialize)]
pub struct Entry {
    /// It takes no frames in the clear: the bit "privacy" of its capabilities.
    pub private: bool,
    /// Its elements, as it sent them.
    pub elements: Vec<u8>,
}

impl Message for Entry {
    /// A bool, a length of up to 2 bytes, and the elements.
    const MAX_LEN: usize = 3 + ELEMENTS_MAX;
}

/// What an entry says; none if it doesn't tell a name, as of a hidden network.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer(pub Option<Network>);

impl Message for Answer {
    /// Whether there is one, the name's length and the name, and how it is secured.
    const MAX_LEN: usize = 1 + 1 + NAME_MAX + 1;
}

/// A network. Access points that agree in both belong to one.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Network {
    pub name: Name,
    pub security: Security,
}

/// A network's name: 1 to 32 bytes, not all zero. Any bytes, so not always text, and as text
/// not always fit to be shown or logged.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "Vec<u8>")]
pub struct Name(Vec<u8>);

impl TryFrom<Vec<u8>> for Name {
    type Error = &'static str;

    fn try_from(bytes: Vec<u8>) -> Result<Self, Self::Error> {
        match bytes.len() <= NAME_MAX && bytes.iter().any(|&byte| byte != 0) {
            true => Ok(Self(bytes)),
            false => Err("no name of a network"),
        }
    }
}

/// How a network is secured.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Security {
    /// Not at all.
    Open,
    /// By a password, as WPA2 has it, with AES-CCMP for every frame. Perhaps by WPA3 as well.
    Wpa2,
    /// In a way that we don't know: by WPA3 alone, by accounts, or by the broken WEP and
    /// TKIP.
    Other,
}

/// The kinds of the elements that are read.
const SSID: u8 = 0;
const RSN: u8 = 48;

/// In the RSN element: AES-CCMP, and a password as WPA2 has it.
const CCMP: [u8; 4] = [0x00, 0x0f, 0xac, 4];
const PSK: [u8; 4] = [0x00, 0x0f, 0xac, 2];

impl Entry {
    /// Reads it. Of elements of one kind the first counts, and nothing does from one on that
    /// is longer than what is left.
    pub fn read(&self) -> Answer {
        let first = |kind| elements(&self.elements).find_map(|(k, body)| (k == kind).then_some(body));
        let name = first(SSID).and_then(|name| Name::try_from(name.to_vec()).ok());
        let security = match first(RSN) {
            Some(rsn) if is_wpa2(rsn) => Security::Wpa2,
            None if !self.private => Security::Open,
            _ => Security::Other,
        };
        Answer(name.map(|name| Network { name, security }))
    }
}

/// The kind of each element, and what it holds.
fn elements(mut bytes: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    iter::from_fn(move || {
        let (&[kind, len], rest) = bytes.split_first_chunk()?;
        let (body, rest) = rest.split_at_checked(len.into())?;
        bytes = rest;
        Some((kind, body))
    })
}

/// Whether an RSN element offers WPA2 with a password and AES-CCMP: version 1, the cipher of
/// the frames to all, those of the frames to one, and the ways to prove oneself. What follows
/// is not read.
fn is_wpa2(rsn: &[u8]) -> bool {
    let read = || {
        let (version, rest) = rsn.split_first_chunk()?;
        let (to_all, rest) = rest.split_first_chunk()?;
        let (to_one, rest) = suites(rest)?;
        let (proofs, _) = suites(rest)?;
        Some(u16::from_le_bytes(*version) == 1 && *to_all == CCMP && to_one.contains(&CCMP) && proofs.contains(&PSK))
    };
    read().unwrap_or(false)
}

/// The suites of a list, which its length in two bytes precedes, and what follows them.
fn suites(bytes: &[u8]) -> Option<(&[[u8; 4]], &[u8])> {
    let (count, rest) = bytes.split_first_chunk()?;
    let (list, rest) = rest.split_at_checked(usize::from(u16::from_le_bytes(*count)) * 4)?;
    Some((list.as_chunks().0, rest))
}

#[cfg(test)]
mod tests;
