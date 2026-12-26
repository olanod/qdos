//! WPA2's handshake with a password and AES-CCMP (IEEE 802.11, 12.7), which WPA3 has too with
//! other calculations ([`Way`]), as the side that joins has it: the access point's frames go
//! in, and answers and keys come out. It has no input or output of its own.
//!
//! Both sides know the [`NetworkKey`], and neither sends it. Each shows with a code (the MIC) over
//! its frames that it knows it. The frames, each an EAPOL-Key:
//!
//! 1. The access point's nonce. Nothing proves where it comes from, so it changes nothing here.
//! 2. Our nonce, with a MIC. Of both nonces, both addresses and that key each side makes the
//!    pair's keys: one for the MICs, one for keys on their way, one for the data.
//! 3. The access point's nonce again, how it is secured, and the key of its frames to all,
//!    encrypted. With WPA3 also the key that proves its orders to all, such as to leave.
//! 4. Our word that we have them.
//!
//! While the two are connected, the access point may start over, or send a new key of the
//! frames to all in a frame of its own, which is answered too.
//!
//! **A key is given out once.** Whoever installs one starts to count its frames from 0, and two
//! frames under one key and one count give both away (the KRACK attack). So a frame that
//! brings again what was given out is answered, as the access point may have missed our
//! first answer, but brings no key. For the frames to all that holds against the last key of
//! each index: only someone who knows the password could bring an older one again.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod frame;

use std::fmt;

use aes::Aes128;
use aes_kw::KwAes128;
use cmac::Cmac;
use hmac::{Hmac, KeyInit, Mac, digest::Update};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::Sha256;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use frame::{ACK, ENCRYPTED, Frame, INSTALL, MIC, PAIRWISE, SECURE};

/// The address of a radio.
pub type Address = [u8; 6];
pub type Nonce = [u8; 32];
/// A key of AES-CCMP.
pub type Key = [u8; 16];

/// How a network is joined, which decides what the keys and the MICs are made with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Way {
    /// The password itself makes the network's key. The calculations are on SHA-1.
    Wpa2,
    /// The password makes a key by an exchange before (SAE, the crate `sae`). They are on SHA-256
    /// and AES, and orders of the access point are protected.
    Wpa3,
}

impl Way {
    /// How we want to be secured, as elements: AES-CCMP for all frames, and the way. The access
    /// point gets them as we join, and once more, with a MIC, in the handshake.
    pub const fn elements(self) -> &'static [u8] {
        match self {
            Way::Wpa2 => {
                &[RSN, 20, 1, 0, 0x00, 0x0f, 0xac, 4, 1, 0, 0x00, 0x0f, 0xac, 4, 1, 0, 0x00, 0x0f, 0xac, 2, 0, 0]
            }
            // Protected orders are a must, with a key for AES-CMAC. And the newer way from the
            // password to a point.
            Way::Wpa3 => &[
                RSN, 26, 1, 0, 0x00, 0x0f, 0xac, 4, 1, 0, 0x00, 0x0f, 0xac, 4, 1, 0, 0x00, 0x0f, 0xac, 8, 0xc0, 0, 0, 0,
                0x00, 0x0f, 0xac, 6, RSNX, 1, 0x20,
            ],
        }
    }
}

/// The kinds of the elements that tell how a network is secured.
const RSN: u8 = 48;
const RSNX: u8 = 244;

/// The longest answer to a frame: the one with our elements.
pub const ANSWER_MAX: usize = frame::FIXED + Way::Wpa3.elements().len();

/// What both sides know before the handshake: who knows it can join, but not tell the password
/// other than by trying many.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct NetworkKey {
    key: [u8; 32],
    #[zeroize(skip)]
    way: Way,
}

impl NetworkKey {
    /// WPA2's, always the same for a password and a network's name.
    /// None if `password` can't be one: it has 8 to 63 characters of ASCII. It takes some
    /// milliseconds, on purpose.
    pub fn new(password: &[u8], name: &[u8]) -> Option<Self> {
        let fits = (8..=63).contains(&password.len()) && password.iter().all(|c| (b' '..=b'~').contains(c));
        fits.then(|| Self { key: pbkdf2::pbkdf2_hmac_array::<Sha1, 32>(password, name, 4096), way: Way::Wpa2 })
    }

    /// WPA3's, which the exchange before made for this connection only.
    pub fn of_exchange(key: [u8; 32]) -> Self {
        Self { key, way: Way::Wpa3 }
    }
}

/// Without the key.
impl fmt::Debug for NetworkKey {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("NetworkKey")
    }
}

/// The keys of a pair.
#[derive(Zeroize, ZeroizeOnDrop)]
struct Pair {
    #[zeroize(skip)]
    way: Way,
    /// Makes the MICs.
    confirms: Key,
    /// Encrypts keys on their way.
    wraps: Key,
    /// Encrypts the data.
    data: Key,
}

impl Pair {
    fn new(network: &NetworkKey, [one, other]: [&Address; 2], [first, second]: [&Nonce; 2]) -> Self {
        let mut keys = [[0; 16]; 3];
        let made_of = [&one.min(other)[..], one.max(other), first.min(second), first.max(second)].concat();
        expand(network, b"Pairwise key expansion", &made_of, keys.as_flattened_mut());
        let [confirms, wraps, data] = keys;
        keys.zeroize();
        Self { way: network.way, confirms, wraps, data }
    }

    /// Whether the frame's MIC is this pair's.
    fn confirms(&self, frame: &Frame) -> bool {
        let [before, after] = frame.around_mic();
        let parts = [before, &[0; 16], after];
        match self.way {
            Way::Wpa2 => fed(hmac::<Sha1Mac>(&self.confirms), &parts).verify_truncated_left(frame.mic).is_ok(),
            Way::Wpa3 => fed(self.cmac(), &parts).verify(frame.mic.into()).is_ok(),
        }
    }

    /// Our answer to `frame`, with its MIC.
    fn answer(&self, frame: &Frame, info: u16, nonce: &Nonce, data: &[u8]) -> Vec<u8> {
        frame.answer(info, nonce, data, |answer, mic| match self.way {
            Way::Wpa2 => fill(mic, &fed(hmac::<Sha1Mac>(&self.confirms), &[answer]).finalize().into_bytes()),
            Way::Wpa3 => fill(mic, &fed(self.cmac(), &[answer]).finalize().into_bytes()),
        })
    }

    fn cmac(&self) -> Cmac<Aes128> {
        Cmac::new((&self.confirms).into())
    }

    /// What the frame holds encrypted: elements, then what fills them up.
    fn open(&self, frame: &Frame) -> Result<Zeroizing<Vec<u8>>, Refused> {
        let mut data = Zeroizing::new(vec![0; frame.data.len()]);
        let len = KwAes128::new((&self.wraps).into()).unwrap_key(frame.data, &mut data).map_err(|_| Refused::Senseless)?.len();
        data.truncate(len);
        Ok(data)
    }
}

type Sha1Mac = Hmac<Sha1>;
type Sha256Mac = Hmac<Sha256>;

/// As many bytes as `out` has, of the network's key, what they are for and what they are made of:
/// the standard's PRF for WPA2, its KDF for WPA3.
fn expand(network: &NetworkKey, purpose: &[u8], made_of: &[u8], out: &mut [u8]) {
    let bits = (out.len() * 8) as u16;
    match network.way {
        Way::Wpa2 => {
            for (n, part) in (0u8..).zip(out.chunks_mut(20)) {
                let mac = fed(hmac::<Sha1Mac>(&network.key), &[purpose, &[0], made_of, &[n]]);
                fill(part, &*Zeroizing::new(<[u8; 20]>::from(mac.finalize().into_bytes())));
            }
        }
        Way::Wpa3 => {
            for (n, part) in (1u16..).zip(out.chunks_mut(32)) {
                let parts = [&n.to_le_bytes()[..], purpose, made_of, &bits.to_le_bytes()];
                let mac = fed(hmac::<Sha256Mac>(&network.key), &parts);
                fill(part, &*Zeroizing::new(<[u8; 32]>::from(mac.finalize().into_bytes())));
            }
        }
    }
}

/// HMAC. A key shorter than a block of the hash counts as filled up with zeros.
fn hmac<M: KeyInit>(key: &[u8]) -> M {
    let mut block = Zeroizing::new(hmac::digest::Key::<M>::default());
    fill(&mut block, key);
    M::new(&block)
}

/// Copies as many bytes as both have.
fn fill(to: &mut [u8], from: &[u8]) {
    to.iter_mut().zip(from).for_each(|(to, from)| *to = *from);
}

fn fed<M: Update>(mac: M, parts: &[&[u8]]) -> M {
    parts.iter().fold(mac, |mac, part| mac.chain(part))
}

/// What to do about a frame, in this order.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    /// Send this to the access point.
    pub answer: Vec<u8>,
    /// Install these keys.
    pub keys: Keys,
}

/// The keys that a frame brought, each given out once.
#[derive(Default, PartialEq, Eq, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct Keys {
    /// For the data between us and the access point. The first one opens the way for data.
    pub pair: Option<Key>,
    pub group: Option<GroupKey>,
    /// With WPA3: for the access point's orders to all.
    pub orders: Option<GroupKey>,
}

/// The key of the access point's frames to all, or of its orders to all.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct GroupKey {
    /// From 1 to 3, or 4 or 5 for the orders.
    pub index: u8,
    pub key: Key,
    /// The count of the last frame sent with it, lowest byte first: only later ones are taken.
    pub count: [u8; 6],
}

/// Without the keys.
impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let [group, orders] = [&self.group, &self.orders].map(|key| key.as_ref().map(|key| key.index));
        let mut keys = f.debug_struct("Keys");
        keys.field("pair", &self.pair.is_some()).field("group", &group).field("orders", &orders).finish()
    }
}

/// Why a frame was not taken. It changed nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refused {
    /// It is no EAPOL-Key frame of the network's way for our side.
    Malformed,
    /// Its count is not above that of the last frame that was proven.
    Replayed,
    /// Its MIC isn't made with our keys. In the frame 3 of a first handshake: the password is
    /// wrong, or the access point doesn't know it.
    Unproven,
    /// It is proven, but what it holds makes no sense.
    Senseless,
    /// It is proven, and says that the network is secured in another way than was heard before
    /// we joined: somebody changed that, for us to take a weaker one. Leave the access point.
    Downgraded,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Refused::Malformed => "is no frame of the handshake",
            Refused::Replayed => "was sent before",
            Refused::Unproven => "is not made with the network's password",
            Refused::Senseless => "makes no sense",
            Refused::Downgraded => "says that the network is secured otherwise than it told all",
        })
    }
}

/// Our side of a connection, for as long as that lasts.
pub struct Handshake {
    key: NetworkKey,
    ours: Address,
    theirs: Address,
    /// The access point's elements, as they were heard before we joined.
    announced: Vec<u8>,
    /// Our nonce for the next pair of keys.
    nonce: Nonce,
    /// The count of the last frame that was proven.
    proven: Option<u64>,
    /// The keys in use.
    pair: Option<Pair>,
    /// The last key of the frames or orders to all that was given out, by its index less 1.
    groups: [Option<GroupKey>; 5],
}

impl Handshake {
    /// With an access point that `announced` these elements. `nonce` comes from the kernel's
    /// randomness, here and at each call of [`Self::receive`]: none is ever used again with the
    /// same network key.
    pub fn new(key: NetworkKey, ours: Address, theirs: Address, announced: Vec<u8>, nonce: Nonce) -> Self {
        Self { key, ours, theirs, announced, nonce, proven: None, pair: None, groups: [const { None }; 5] }
    }

    /// Takes a frame, from its EAPOL header on. `nonce` replaces ours once that is used up.
    pub fn receive(&mut self, frame: &[u8], nonce: Nonce) -> Result<Step, Refused> {
        let frame = Frame::read(self.key.way, frame).ok_or(Refused::Malformed)?;
        if self.proven.is_some_and(|proven| frame.count <= proven) {
            return Err(Refused::Replayed);
        }
        // A new handshake with the same access point may have `SECURE` in its first frame.
        match frame.info {
            info if info & !SECURE == PAIRWISE | ACK => Ok(self.first(&frame)),
            info if info == PAIRWISE | ACK | MIC | INSTALL | SECURE | ENCRYPTED => self.third(&frame, nonce),
            info if info == ACK | MIC | SECURE | ENCRYPTED => self.group(&frame),
            _ => Err(Refused::Malformed),
        }
    }

    /// The keys that the access point makes of its nonce `theirs` and ours.
    fn pair(&self, theirs: &Nonce) -> Pair {
        Pair::new(&self.key, [&self.ours, &self.theirs], [&self.nonce, theirs])
    }

    /// Anyone can send this one, so it leaves no trace: the third brings the nonce again.
    fn first(&self, frame: &Frame) -> Step {
        // As it is while keys are in use, which this answer is sent under.
        let secure = if self.pair.is_some() { SECURE } else { 0 };
        let answer = self.pair(frame.nonce).answer(frame, PAIRWISE | MIC | secure, &self.nonce, self.key.way.elements());
        Step { answer, keys: Keys::default() }
    }

    fn third(&mut self, frame: &Frame, nonce: Nonce) -> Result<Step, Refused> {
        // Made with the keys in use, it comes again, as our answer was lost.
        let new = self.pair.as_ref().is_none_or(|pair| !pair.confirms(frame)).then(|| self.pair(frame.nonce));
        let pair = new.as_ref().or(self.pair.as_ref()).filter(|pair| pair.confirms(frame)).ok_or(Refused::Unproven)?;
        let data = pair.open(frame)?;
        // The first of a kind counts, in both.
        let first = |all, kind| elements(all).find(|element: &&[u8]| element.first() == Some(&kind));
        let announced = |kind| first(&self.announced, kind);
        if announced(RSN).is_none() || [RSN, RSNX].iter().any(|&kind| first(&data, kind) != announced(kind)) {
            return Err(Refused::Downgraded);
        }
        let group = group_key(&data, frame.received)?;
        let orders = self.orders_key(&data)?;
        if orders.is_none() && self.key.way == Way::Wpa3 {
            return Err(Refused::Senseless);
        }
        let answer = pair.answer(frame, PAIRWISE | MIC | SECURE, &[0; 32], &[]);
        self.proven = Some(frame.count);
        let key = new.as_ref().map(|new| new.data);
        if new.is_some() {
            (self.pair, self.nonce) = (new, nonce);
        }
        Ok(Step { answer, keys: Keys { pair: key, group: self.give(group), orders: orders.and_then(|key| self.give(key)) } })
    }

    fn group(&mut self, frame: &Frame) -> Result<Step, Refused> {
        let pair = self.pair.as_ref().filter(|pair| pair.confirms(frame)).ok_or(Refused::Unproven)?;
        let data = pair.open(frame)?;
        let (group, orders) = (group_key(&data, frame.received)?, self.orders_key(&data)?);
        let answer = pair.answer(frame, MIC | SECURE, &[0; 32], &[]);
        self.proven = Some(frame.count);
        Ok(Step { answer, keys: Keys { pair: None, group: self.give(group), orders: orders.and_then(|key| self.give(key)) } })
    }

    /// The key of the access point's orders to all in `data`, if there is one and we asked for
    /// them to be protected: an element of the standard's own, with its index and count.
    fn orders_key(&self, data: &[u8]) -> Result<Option<GroupKey>, Refused> {
        let mut found = elements(data).filter_map(|element| match element {
            // The index has a second byte, which should be 0. Some access points send other bits there.
            [0xdd, 28, 0x00, 0x0f, 0xac, 9, index, _, rest @ ..] => Some((*index, rest.split_first_chunk()?)),
            _ => None,
        });
        match found.next().filter(|_| self.key.way == Way::Wpa3) {
            None => Ok(None),
            Some((index @ 4..=5, (count, key))) => {
                Ok(Some(GroupKey { index, key: key.try_into().map_err(|_| Refused::Senseless)?, count: *count }))
            }
            Some(_) => Err(Refused::Senseless),
        }
    }

    /// The key, unless it was given out before.
    fn give(&mut self, group: GroupKey) -> Option<GroupKey> {
        if self.groups.iter().flatten().any(|given| given.key == group.key) {
            return None;
        }
        let slot = self.groups.get_mut(usize::from(group.index).checked_sub(1)?)?;
        *slot = Some(group.clone());
        Some(group)
    }
}

/// The elements in `data`, each whole, with its kind and length.
fn elements(mut data: &[u8]) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        let &[_, len, ..] = data else { return None };
        let (element, rest) = data.split_at_checked(2 + usize::from(len))?;
        data = rest;
        Some(element)
    })
}

/// The key of the frames to all in `data`: an element of the standard's own, with its index.
fn group_key(data: &[u8], count: &[u8; 6]) -> Result<GroupKey, Refused> {
    let key = elements(data).find_map(|element| match element {
        [0xdd, 22, 0x00, 0x0f, 0xac, 1, index, _, key @ ..] => Some((index & 3, key)),
        _ => None,
    });
    match key {
        Some((index @ 1..=3, key)) => {
            Ok(GroupKey { index, key: key.try_into().map_err(|_| Refused::Senseless)?, count: *count })
        }
        _ => Err(Refused::Senseless),
    }
}

#[cfg(test)]
mod tests;
