//! WPA3's exchange with a password (SAE, IEEE 802.11, 12.4), as the side that joins has it: what
//! the access point sends goes in, and answers and a key come out. It has no input or output of
//! its own.
//!
//! The password and the network's name make a point on a curve, the [`NetworkKey`], and that with
//! both addresses the pair's point. Neither side sends it.
//!
//! 1. Each side sends a [`Commit`]: a number and a point that hide a random number of its own.
//!    With the other's, whoever knows the pair's point can make a key of them, new each time.
//!    Whoever doesn't, and listens or takes part, learns nothing to try passwords with, but
//!    whether the one it took part with is right.
//! 2. Each side shows with a [`Confirm`] that it has that key.
//!
//! WPA2's handshake follows, with that key in place of the network's.
//!
//! Of the curves only the one that all must have is here, P-256 (group 19), and of the ways from
//! the password to a point only the newer one (hash to element): how long the older one takes
//! tells of the password.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::fmt;

use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac, digest::FixedOutput};
use p256::{
    AffinePoint, FieldBytes, NistP256, ProjectivePoint, PublicKey, Scalar,
    elliptic_curve::{PrimeField, array::Array, consts::U48, ops::Reduce, sec1::ToSec1Point},
    hash2curve::MapToCurve,
};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

/// The address of a radio.
pub type Address = [u8; 6];

/// The curve's number, lowest byte first.
const GROUP: [u8; 2] = [19, 0];
/// How many times we sent our confirm, lowest byte first: once.
const COUNT: [u8; 2] = [1, 0];

/// A number and a point's two coordinates, as a commit has them.
type Sent = [[u8; 32]; 3];

/// What a network's password and its name make (the standard's PT). Who knows it can join, so it
/// is to be kept like the password.
#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct NetworkKey(AffinePoint);

impl NetworkKey {
    /// None if `password` can't be one: as for WPA2 it has 8 to 63 characters of ASCII.
    pub fn new(password: &[u8], name: &[u8]) -> Option<Self> {
        if !(8..=63).contains(&password.len()) || !password.iter().all(|c| (b' '..=b'~').contains(c)) {
            return None;
        }
        let seed = Hkdf::<Sha256>::new(Some(name), password);
        let point = |purpose: &[u8]| {
            let mut value = Zeroizing::new([0; 48]);
            seed.expand(purpose, &mut *value).ok()?;
            Some(NistP256::map_to_curve(Reduce::reduce(&Array::from(*value))))
        };
        let sum = point(b"SAE Hash to Element u1 P1")? + point(b"SAE Hash to Element u2 P2")?;
        Some(Self(sum.to_affine()))
    }

    /// The pair's point (the standard's PWE).
    fn pair(&self, one: &Address, other: &Address) -> ProjectivePoint {
        let hash = hmac(&[0; 32]).chain_update(one.max(other)).chain_update(one.min(other));
        self.0 * from_1(hash.finalize().into_bytes().into())
    }
}

/// `number` modulo the order less 1, plus 1: from 1 to the last scalar. It isn't secret.
fn from_1(number: [u8; 32]) -> Scalar {
    let last = -Scalar::ONE;
    let added = if number[..] < last.to_repr()[..] { Scalar::ONE } else { Scalar::ONE.double() };
    Scalar::reduce(&FieldBytes::from(number)) + added
}

/// Our first message, and the secrets behind it.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct Commit {
    pair: ProjectivePoint,
    /// Our random number, which `scalar` hides.
    secret: Scalar,
    scalar: Scalar,
    sent: Sent,
}

impl Commit {
    /// `random` comes from the kernel's randomness, new for each. None if it can't be used, which
    /// never happens by chance: it makes a 0 or a 1.
    pub fn new(key: &NetworkKey, ours: &Address, theirs: &Address, random: [[u8; 48]; 2]) -> Option<Self> {
        Self::of(key.pair(ours, theirs), Zeroizing::new(random))
    }

    fn of(pair: ProjectivePoint, random: Zeroizing<[[u8; 48]; 2]>) -> Option<Self> {
        let numbers = Zeroizing::new(random.map(|random| Scalar::reduce(&Array::<u8, U48>::from(random))));
        let [secret, mask] = *numbers;
        let scalar = secret + mask;
        if [secret, mask, scalar].iter().any(is_low) {
            return None;
        }
        let [x, y] = coordinates(&-(pair * mask))?;
        Some(Self { pair, secret, scalar, sent: [scalar.to_repr().into(), x, y] })
    }

    /// What to send: the fields of the frame from the group on.
    pub fn message(&self) -> Vec<u8> {
        [&GROUP[..], self.sent.as_flattened()].concat()
    }

    /// Takes the access point's commit, from the group on. What may follow its point isn't looked
    /// at: if that were to change the key, the confirms wouldn't match. Once one is taken no other
    /// is to be: each confirm of ours lets its receiver try one password.
    pub fn answer(&self, theirs: &[u8]) -> Result<Confirm, Refused> {
        let theirs = theirs.strip_prefix(&GROUP).ok_or(Refused::Malformed)?;
        let (&[scalar, x, y, ..], _) = theirs.as_chunks::<32>() else { return Err(Refused::Malformed) };
        let theirs = [scalar, x, y];
        // With our own back we would prove the password to ourselves.
        if theirs == self.sent {
            return Err(Refused::Reflected);
        }
        let scalar = Option::from(Scalar::from_repr(scalar.into())).filter(|scalar| !is_low(scalar));
        let scalar = scalar.ok_or(Refused::OutOfRange)?;
        // It must be on the curve: with another, the key would tell of our secrets.
        let point = PublicKey::from_sec1_bytes(&[&[4], &x[..], &y].concat()).map_err(|_| Refused::OutOfRange)?;

        let shared = Zeroizing::new((self.pair * scalar + point.to_projective()) * self.secret);
        // Not the point at infinity, which would be the same for each secret.
        let shared = Zeroizing::new(coordinates(&shared).ok_or(Refused::OutOfRange)?);
        let [x, _] = &*shared;
        let mut seed = Zeroizing::new([0; 32]);
        hmac(&[0; 32]).chain_update(x).finalize_into((&mut *seed).into());
        let sum: [u8; 32] = (self.scalar + scalar).to_repr().into();
        Ok(Confirm { keys: expand(&seed, b"SAE KCK and PMK", &sum), ours: self.sent, theirs })
    }
}

/// Our second message, and the key that both sides have if they know the same password.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct Confirm {
    /// The first makes the codes in the confirms, the second is the [`PairKey`]. They stay in one
    /// place, as each move would leave a copy that isn't wiped.
    keys: Box<[[u8; 32]; 2]>,
    ours: Sent,
    theirs: Sent,
}

impl Confirm {
    /// What to send: the fields of the frame.
    pub fn message(&self) -> Vec<u8> {
        [&COUNT[..], &self.code(COUNT, &self.ours, &self.theirs).finalize().into_bytes()].concat()
    }

    /// Takes the access point's confirm, and leaves out what may follow its code. If it is proven,
    /// that is an access point that knows the password.
    pub fn answer(&self, theirs: &[u8]) -> Result<PairKey, Refused> {
        let (&count, code) = theirs.split_first_chunk().ok_or(Refused::Malformed)?;
        let (code, _) = code.split_first_chunk::<32>().ok_or(Refused::Malformed)?;
        // In a time that doesn't tell how much of it is right.
        let right = self.code(count, &self.theirs, &self.ours).verify(code.into());
        let [_, key] = &*self.keys;
        right.map(|()| PairKey(*key)).map_err(|_| Refused::Unproven)
    }

    /// The code of the one who sent the commit `from` and got the commit `to`.
    fn code(&self, count: [u8; 2], from: &Sent, to: &Sent) -> Hmac<Sha256> {
        let [confirms, _] = &*self.keys;
        hmac(confirms).chain_update(count).chain_update(from.as_flattened()).chain_update(to.as_flattened())
    }
}

/// What the exchange gives: a key for WPA2's handshake (the standard's PMK), of this connection
/// only.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct PairKey(pub [u8; 32]);

/// Without the key.
impl fmt::Debug for PairKey {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("PairKey")
    }
}

/// Why a message was not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refused {
    /// It is no message of SAE with our group.
    Malformed,
    /// It is our own commit.
    Reflected,
    /// It has a number or a point that can't be, or that would give the key away.
    OutOfRange,
    /// It isn't made with our key: the password is wrong, or the access point doesn't know it.
    Unproven,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Refused::Malformed => "is no message of SAE with our group",
            Refused::Reflected => "is our own",
            Refused::OutOfRange => "has a number or a point that can't be",
            Refused::Unproven => "is not made with the network's password",
        })
    }
}

/// Whether it is 0 or 1, which hide nothing.
fn is_low(scalar: &Scalar) -> bool {
    [Scalar::ZERO, Scalar::ONE].contains(scalar)
}

/// None for the point at infinity, which has none.
fn coordinates(point: &ProjectivePoint) -> Option<[[u8; 32]; 2]> {
    let point = point.to_affine().to_sec1_point(false);
    Some([(*point.x()?).into(), (*point.y()?).into()])
}

/// The standard's KDF, for two keys: of `key`, what they are for and what they are made of.
fn expand(key: &[u8; 32], purpose: &[u8], made_of: &[u8]) -> Box<[[u8; 32]; 2]> {
    let mut keys = Box::new([[0; 32]; 2]);
    for (n, to) in (1u16..).zip(&mut *keys) {
        let mac = hmac(key).chain_update(n.to_le_bytes()).chain_update(purpose).chain_update(made_of);
        mac.chain_update(512u16.to_le_bytes()).finalize_into(to.into());
    }
    keys
}

/// HMAC-SHA-256. The key counts as filled up with zeros to a block of the hash.
fn hmac(key: &[u8; 32]) -> Hmac<Sha256> {
    let mut block = Zeroizing::new([0; 64]);
    block.iter_mut().zip(key).for_each(|(to, from)| *to = *from);
    Hmac::new((&*block).into())
}

#[cfg(test)]
mod tests;
