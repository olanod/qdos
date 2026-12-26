//! What access points send, and the process that reads it. Anyone in reach can send such
//! bytes, so the system process doesn't look at them: it hands them to a process without
//! rights ([`SYSTEM_FD`]). There are two, of one program:
//!
//! - One reads a scan. It gets each [`Entry`], and answers with the network's name and how it is
//!   secured ([`Answer`]).
//! - One joins a network, and stays while the connection does. It is started with [`JOIN`],
//!   and gets the network's key and the access point's frames ([`Joining`]). It answers each
//!   with what to do about it ([`Reply`]), as [`Joiner`] tells.
//!
//! An entry's elements are those of IEEE 802.11: a kind and a length, a byte each, and as
//! many bytes.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::{iter, os::fd::RawFd};

use conduits::{Conduit, Message};
use qdos::wifi::NAME_MAX;
pub use qdos::wifi::{Name, Security};
use serde::{Deserialize, Serialize};
use wpa2::{Address, GroupKey, Key, NetworkKey, Nonce, Step};
use zeroize::Zeroizing;

mod joiner;

pub use joiner::{CONFIRM, Failed, Joiner};

/// The reader's socket to the system process, which is all that it has.
pub const SYSTEM_FD: RawFd = 3;
/// The system's end of that socket.
pub type SystemEnd = Conduit<Entry, Answer>;
/// The reader's end of it.
pub type ReaderEnd = Conduit<Answer, Entry>;

/// The argument of the process that joins a network, and the ends of its socket.
pub const JOIN: &str = "join";
pub type SystemJoinEnd = Conduit<Joining, Reply>;
pub type JoinerEnd = Conduit<Reply, Joining>;

/// The most bytes of elements that an entry may have: over three times what a beacon holds.
pub const ELEMENTS_MAX: usize = 8 << 10;

/// An access point as a scan heard it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    /// It takes no frames in the clear: the bit "privacy" of its capabilities.
    pub private: bool,
    /// Our radio can join by WPA3.
    pub wpa3: bool,
    /// Its elements, as it sent them.
    pub elements: Vec<u8>,
}

impl Message for Entry {
    /// Two bools, a length of up to 2 bytes, and the elements.
    const MAX_LEN: usize = 4 + ELEMENTS_MAX;
}

/// What an entry says.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    /// None if it doesn't tell a name, as of a hidden network.
    pub network: Option<Network>,
    /// It is joined by WPA3, and has WPA2 too.
    pub wpa2_too: bool,
}

impl Message for Answer {
    /// Whether there is one, the name's length and the name, how it is secured, and a bool.
    const MAX_LEN: usize = 1 + 1 + NAME_MAX + 1 + 1;
}

/// A network. Access points that agree in both belong to one.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Network {
    pub name: Name,
    pub security: Security,
}

/// What the process that joins is told: the network, then the frames.
#[derive(Serialize, Deserialize)]
pub enum Joining {
    Network(Join),
    /// One of WPA3's exchange, an "authentication" of the standard, whole.
    Exchange(Vec<u8>),
    /// One of the handshake, from its EAPOL header on. The nonce is random, a new one for each.
    Handshake { frame: Vec<u8>, nonce: Nonce },
}

/// The network that is joined, at one of its access points.
#[derive(Serialize, Deserialize)]
pub struct Join {
    pub secret: Secret,
    pub ours: Address,
    pub theirs: Address,
    /// The access point's elements, as a scan heard them.
    pub elements: Vec<u8>,
    /// Random.
    pub nonce: Nonce,
}

/// What the network's password makes, by the way that it is joined.
#[derive(Serialize, Deserialize)]
pub enum Secret {
    Wpa2(NetworkKey),
    /// Random numbers too, new for each try.
    Wpa3(sae::NetworkKey, Zeroizing<[Nonce; 3]>),
}

/// The longest frame that is read: more than an access point has to say.
pub const FRAME_MAX: usize = 2 << 10;

impl Message for Joining {
    /// The kind, and the longest one: how it is joined, a point after its length, three random
    /// numbers, two addresses, the elements and a nonce.
    const MAX_LEN: usize = 1 + 1 + 1 + 33 + 4 * size_of::<Nonce>() + 2 * size_of::<Address>() + 2 + ELEMENTS_MAX;
}

/// What to do about what it was told, or why that isn't taken.
#[derive(Serialize, Deserialize)]
pub enum Reply {
    /// About the network and each frame of the exchange: send this, from the message's number on. If
    /// there is nothing to send, there is no exchange, or it is done: now we can connect.
    Exchange(Result<Option<Vec<u8>>, Failed>),
    /// About a frame of the handshake.
    Handshake(Result<Step, wpa2::Refused>),
}

impl Message for Reply {
    /// Which it is, whether it was taken, and the longer one: a message, or an answer with the keys,
    /// if there are any. Their lengths take up to 2 bytes.
    const MAX_LEN: usize = {
        let step = 2 + wpa2::ANSWER_MAX + 1 + size_of::<Key>() + 2 * (1 + size_of::<GroupKey>());
        let message = 1 + 2 + joiner::MESSAGE_MAX;
        1 + 1 + if step > message { step } else { message }
    };
}

/// The kinds of the elements that are read.
const SSID: u8 = 0;
const RSN: u8 = 48;
/// More of how it is secured: whether WPA3 can take the newer way from the password to a point.
const RSNX: u8 = 244;

/// In the RSN element: AES-CCMP, a password as WPA2 has it and as WPA3 has it, and AES-CMAC for the
/// access point's orders to all.
const CCMP: [u8; 4] = [0x00, 0x0f, 0xac, 4];
const PSK: [u8; 4] = [0x00, 0x0f, 0xac, 2];
const SAE: [u8; 4] = [0x00, 0x0f, 0xac, 8];
const CMAC: [u8; 4] = [0x00, 0x0f, 0xac, 6];
/// In the first byte of its capabilities: the access point can prove its orders.
const PROVEN: u8 = 1 << 7;
/// In the first byte of the RSNX element: WPA3 with the newer way from the password to a point.
const HASH_TO_ELEMENT: u8 = 1 << 5;

impl Entry {
    /// Reads it. Of elements of one kind the first counts, and nothing does from one on that
    /// is longer than what is left.
    pub fn read(&self) -> Answer {
        let first = |kind| elements(&self.elements).find_map(|(k, body)| (k == kind).then_some(body));
        let name = first(SSID).and_then(|name| Name::try_from(name.to_vec()).ok());
        let (security, wpa2_too) = match first(RSN) {
            Some(rsn) => {
                let newer = first(RSNX).and_then(|rsnx| rsnx.first()).is_some_and(|bits| bits & HASH_TO_ELEMENT != 0);
                by_password(rsn, newer, self.wpa3).unwrap_or((Security::Other, false))
            }
            None if !self.private => (Security::Open, false),
            None => (Security::Other, false),
        };
        Answer { network: name.map(|name| Network { name, security }), wpa2_too }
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

/// How an RSN element offers to join with a password and AES-CCMP: version 1, the cipher of the
/// frames to all, those of the frames to one, and the ways to prove oneself. WPA3 needs the `newer`
/// way from the password to a point, and proven orders. With both, it is WPA3 if the radio `can`, and
/// true.
fn by_password(rsn: &[u8], newer: bool, can: bool) -> Option<(Security, bool)> {
    let (version, rest) = rsn.split_first_chunk()?;
    let (to_all, rest) = rest.split_first_chunk()?;
    let (to_one, rest) = suites(rest)?;
    let (proofs, rest) = suites(rest)?;
    if u16::from_le_bytes(*version) != 1 || *to_all != CCMP || !to_one.contains(&CCMP) {
        return None;
    }
    let wpa2 = proofs.contains(&PSK);
    let wpa3 = newer && proofs.contains(&SAE) && proves_orders(rest);
    match wpa3 && (can || !wpa2) {
        true => Some((Security::Wpa3, wpa2)),
        false => wpa2.then_some((Security::Wpa2, false)),
    }
}

/// Whether the end of an RSN element says that the access point proves its orders, those to all by
/// AES-CMAC: capabilities, the names of keys, 16 bytes each, and a cipher, or that one if there is
/// none.
fn proves_orders(end: &[u8]) -> bool {
    let Some((&[capabilities, _], rest)) = end.split_first_chunk() else { return false };
    let cipher = || {
        let (count, rest) = rest.split_first_chunk()?;
        rest.get(usize::from(u16::from_le_bytes(*count)) * 16..)?.first_chunk()
    };
    capabilities & PROVEN != 0 && cipher().is_none_or(|cipher| *cipher == CMAC)
}

/// The suites of a list, which its length in two bytes precedes, and what follows them.
fn suites(bytes: &[u8]) -> Option<(&[[u8; 4]], &[u8])> {
    let (count, rest) = bytes.split_first_chunk()?;
    let (list, rest) = rest.split_at_checked(usize::from(u16::from_le_bytes(*count)) * 4)?;
    Some((list.as_chunks().0, rest))
}

#[cfg(test)]
mod tests;
