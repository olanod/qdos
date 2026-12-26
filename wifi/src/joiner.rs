use std::{fmt, mem};

use sae::{Commit, Confirm};
use serde::{Deserialize, Serialize};
use wpa2::{Handshake, NetworkKey};

use crate::{Join, Joining, RSN, RSNX, Reply, Secret, elements};

/// The side of the process that joins a network: with WPA3 the exchange first, then the handshake.
pub struct Joiner(State);

enum State {
    /// What was sent last, and what makes the handshake with the key that comes of it.
    Exchange(Sent, Box<dyn FnOnce(NetworkKey) -> Box<Handshake>>),
    Handshake(Box<Handshake>),
    /// The exchange failed.
    Over,
}

impl Joiner {
    /// With what to do first. None if the access point's elements don't say how the network is
    /// secured, or the random numbers can't be used.
    pub fn new(join: Join) -> Option<(Self, Reply)> {
        let Join { secret, ours, theirs, elements: all, nonce } = join;
        let first = |wanted| elements(&all).find(|(kind, _)| *kind == wanted).map(whole);
        let announced = [first(RSN)?, first(RSNX).unwrap_or_default()].concat();
        let handshake = move |key| Box::new(Handshake::new(key, ours, theirs, announced, nonce));
        let (state, message) = match secret {
            Secret::Wpa2(key) => (State::Handshake(handshake(key)), None),
            Secret::Wpa3(key, random) => {
                let random = random.as_flattened().as_chunks().0.first_chunk()?;
                let commit = Box::new(Commit::new(&key, &ours, &theirs, *random)?);
                let message = message(COMMIT, NEWER, &commit.message());
                (State::Exchange(Sent::Commit { commit, token: false }, Box::new(handshake)), Some(message))
            }
        };
        Some((Self(state), Reply::Exchange(Ok(message))))
    }

    /// Takes a frame, and says what to do about it. None if it isn't its turn.
    pub fn receive(&mut self, frame: Joining) -> Option<Reply> {
        match (mem::replace(&mut self.0, State::Over), frame) {
            (State::Exchange(sent, handshake), Joining::Exchange(frame)) => {
                let next = sent.answered(&frame).map(|next| match next {
                    Next::Send(sent, message) => {
                        self.0 = State::Exchange(sent, handshake);
                        Some(message)
                    }
                    Next::Agreed(key) => {
                        self.0 = State::Handshake(handshake(key));
                        None
                    }
                });
                Some(Reply::Exchange(next))
            }
            (State::Handshake(mut handshake), Joining::Handshake { frame, nonce }) => {
                let step = handshake.receive(&frame, nonce);
                self.0 = State::Handshake(handshake);
                Some(Reply::Handshake(step))
            }
            _ => None,
        }
    }
}

/// The numbers of the exchange's messages, which each begins with.
const COMMIT: u16 = 1;
pub const CONFIRM: u16 = 2;

/// What a message says of how it goes, by the standard's numbers: well; the other's confirm is
/// wrong; busy, so say again with this token that you are there; and well, with a commit of the
/// newer way from the password to a point.
const WELL: u16 = 0;
const WRONG: u16 = 15;
const TOKEN: u16 = 76;
const NEWER: u16 = 126;

/// How the exchange's frame begins: a header, and which kind of authentication it is.
const HEADER: usize = 24;
const SAE: u16 = 3;
/// The element with a token: a kind that is told by a byte more.
const EXTENSION: u8 = 255;
const TOKEN_KIND: u8 = 93;

/// The longest message: a commit with a token.
pub(crate) const MESSAGE_MAX: usize = 4 + 98 + 2 + 255;

/// What we sent last. Each stays in one place, so that no copy of its secrets is left behind.
enum Sent {
    /// `token` is whether it had one: a second isn't asked for.
    Commit { commit: Box<Commit>, token: bool },
    Confirm(Box<Confirm>),
}

enum Next {
    Send(Sent, Vec<u8>),
    Agreed(NetworkKey),
}

impl Sent {
    /// Takes the access point's answer, once: with our commit it may try one password.
    fn answered(self, frame: &[u8]) -> Result<Next, Failed> {
        let (number, status, body) = read(frame).ok_or(Failed::Malformed)?;
        match (self, number, status) {
            (Sent::Commit { commit, token: false }, COMMIT, TOKEN) => {
                // The group is before it.
                let mut after = elements(body.get(2..).unwrap_or_default());
                let token = after.find(|(kind, body)| *kind == EXTENSION && body.first() == Some(&TOKEN_KIND));
                let message = [commit.message(), token.map(whole).ok_or(Failed::Malformed)?].concat();
                Ok(Next::Send(Sent::Commit { commit, token: true }, self::message(COMMIT, NEWER, &message)))
            }
            (Sent::Commit { commit, .. }, COMMIT, NEWER) => {
                let confirm = Box::new(commit.answer(body)?);
                let message = message(CONFIRM, WELL, &confirm.message());
                Ok(Next::Send(Sent::Confirm(confirm), message))
            }
            (Sent::Confirm(confirm), CONFIRM, WELL) => Ok(Next::Agreed(NetworkKey::of_exchange(confirm.answer(body)?.0))),
            (_, _, WELL | NEWER) => Err(Failed::Malformed),
            (_, _, status) => Err(Failed::Refused(status)),
        }
    }
}

/// Why the exchange failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Failed {
    /// A frame isn't one of it, or not the one whose turn it is.
    Malformed,
    /// The access point says no, for the standard's reason of this number.
    Refused(u16),
    Sae(sae::Refused),
}

impl Failed {
    /// Whether the password may be wrong.
    pub fn is_of_password(self) -> bool {
        matches!(self, Self::Refused(WRONG) | Self::Sae(sae::Refused::Unproven))
    }
}

impl From<sae::Refused> for Failed {
    fn from(why: sae::Refused) -> Self {
        Self::Sae(why)
    }
}

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Malformed => f.write_str("the access point sent something else than WPA3's next message"),
            Self::Refused(status) => write!(f, "the access point refused WPA3's exchange (status {status})"),
            Self::Sae(why) => write!(f, "the access point's message of WPA3 {why}"),
        }
    }
}

/// The number of a message, what it says of how it goes, and what follows.
fn read(frame: &[u8]) -> Option<(u16, u16, &[u8])> {
    let (fields, body) = frame.get(HEADER..)?.split_first_chunk::<6>()?;
    let [a, b, c, d, e, f] = *fields;
    let [kind, number, status] = [[a, b], [c, d], [e, f]].map(u16::from_le_bytes);
    (kind == SAE).then_some((number, status, body))
}

/// What the kernel is to send, after the header and the kind.
fn message(number: u16, status: u16, body: &[u8]) -> Vec<u8> {
    [&number.to_le_bytes()[..], &status.to_le_bytes(), body].concat()
}

/// An element with its kind and length.
fn whole((kind, body): (u8, &[u8])) -> Vec<u8> {
    [&[kind, body.len() as u8], body].concat()
}
