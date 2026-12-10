//! The protocol between the daemon and each app, over the conduit the daemon starts
//! it with ([`AppEnd`], [`SystemEnd`]), which carries one message per datagram and a
//! device's descriptor with its event, or a conduit's socket. Both sides are always
//! the same build, so the version in the first message only has to fail loudly when
//! they are not. And the apps' manifest, encoded the same way ([`encode`]).
//!
//! The daemon decodes what apps send, so this crate is held to the rules for
//! untrusted input.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use conduits::{Conduit, Message};
use serde::{Deserialize, Serialize};

pub use conduits::{DecodeError, decode, encode};

pub mod apps;
pub mod display;
pub mod input;
pub mod network;
pub mod storage;
pub mod system;

pub const VERSION: u32 = 4;

/// An app's end of its connection.
pub type AppEnd = Conduit<FromUser, ToUser>;
/// The daemon's end of an app's connection.
pub type SystemEnd = Conduit<ToUser, FromUser>;

/// What an app sends: `Hello` first, then requests, and `Ready`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FromUser {
    Hello { version: u32 },
    /// Answered by one `Reply` with the same id.
    Request { id: u32, request: Request },
    /// The app is ready: a trial commits once every essential app is. Not
    /// answered, and a second one changes nothing.
    Ready,
}

impl Message for FromUser {
    /// Room to spare: the longest, a `Request` whose id takes five bytes, takes 7.
    const MAX_LEN: usize = 16;
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Request {
    Shutdown,
    Reboot,
}

/// What the daemon sends: `Hello`, then the state as events, then the events as
/// they happen, and the replies; and new conduits to other apps.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ToUser {
    Hello { version: u32 },
    Reply { id: u32, reply: Reply },
    Event(Event),
    /// Events were lost: the state follows, as events, and replaces what was known.
    /// The conduits are not events, and stay.
    Lagged,
    /// A new conduit to the named app: the receiver's socket of it comes with this
    /// message, and replaces any earlier conduit to that app ([`apps`], "Conduits").
    ConduitOpened(apps::Name),
}

impl Message for ToUser {
    /// Its events carry short names the kernel gives, and the largest, a display
    /// with its connectors, takes about 50 bytes a connector: this is room for a
    /// thousand.
    const MAX_LEN: usize = conduits::LEN_CEILING;
    /// One: an input device's with its `DeviceAdded`, a card's lease with its
    /// `Ready`, or a conduit's socket with its `ConduitOpened`.
    const MAX_FDS: usize = 1;
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Reply {
    Ok,
    /// Not taken: another request is pending, or the system is stopping.
    Refused,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Event {
    System(system::Event),
    Storage(storage::Event),
    Network(network::Event),
    Display(display::Event),
    Input(input::Event),
    Apps(apps::Event),
}

macro_rules! from {
    ($($variant:ident: $module:ident),*) => {
        $(impl From<$module::Event> for Event {
            fn from(event: $module::Event) -> Self {
                Event::$variant(event)
            }
        })*
    };
}
from!(System: system, Storage: storage, Network: network, Display: display, Input: input, Apps: apps);

#[cfg(test)]
mod tests {
    use super::*;
    use conduits::Datagram;

    fn valid() -> Vec<FromUser> {
        let mut msgs = vec![FromUser::Hello { version: 0 }, FromUser::Hello { version: u32::MAX }, FromUser::Ready];
        for id in [0, 1, 127, 128, u32::MAX] {
            for request in [Request::Shutdown, Request::Reboot] {
                msgs.push(FromUser::Request { id, request });
            }
        }
        msgs
    }

    #[test]
    fn messages_from_the_user_fit_the_limit() {
        let longest = valid().iter().map(|msg| encode(msg).unwrap().len()).max();
        assert_eq!(longest, Some(7));
        assert!(valid().iter().all(|msg| Datagram::new(msg).is_ok()));
    }

    /// Every prefix of a valid message is refused, and so is a valid message with
    /// anything after it.
    #[test]
    fn only_whole_messages_decode() {
        for msg in valid() {
            let bytes = encode(&msg).unwrap();
            assert_eq!(decode(&bytes), Ok(msg));
            for len in 0..bytes.len() {
                assert!(decode::<FromUser>(&bytes[..len]).is_err(), "{:?} decoded", &bytes[..len]);
            }
            for extra in [0, 1, 0x80, 0xff] {
                let longer = [bytes.as_slice(), &[extra]].concat();
                assert_eq!(decode::<FromUser>(&longer), Err(DecodeError::Trailing(1)));
            }
        }
    }

    /// Arbitrary datagrams up to twice an app's longest, from a fixed seed: decoding
    /// them never panics, as either side's messages.
    #[test]
    fn arbitrary_bytes_never_panic() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = || {
            // xorshift64
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut decoded = 0;
        for _ in 0..200_000 {
            let len = next() as usize % (2 * FromUser::MAX_LEN + 1);
            // Small values half of the time, so that tags and lengths are often valid.
            let mask = if next() % 2 == 0 { 0x03 } else { 0xff };
            let bytes: Vec<u8> = (0..len).map(|_| next() as u8 & mask).collect();
            match decode::<FromUser>(&bytes) {
                Ok(_) => decoded += 1,
                Err(DecodeError::Trailing(n)) => assert!(n > 0 && n < bytes.len()),
                Err(DecodeError::Invalid(_)) => {}
            }
            // The other direction, which an app decodes.
            if let Ok(_) | Err(DecodeError::Trailing(_)) = decode::<ToUser>(&bytes) {}
        }
        assert!(decoded > 1000, "only {decoded} inputs decoded: the generator misses the valid ones");
    }

    #[test]
    fn the_largest_events_fit_the_limit() {
        let connector = |i| display::ConnectorInfo {
            name: format!("DP-{i}-{}", "x".repeat(24)),
            connected: true,
            preferred_mode: Some("7680x4320".into()),
        };
        let info = display::DisplayInfo {
            card: "card99".into(),
            connectors: (0..1000).map(connector).collect(),
        };
        Datagram::new(&ToUser::Event(Event::Display(display::Event::Ready(info)))).unwrap();
        // An input device's name is read into 256 bytes, each 3 at most once
        // decoded lossily.
        let name = "\u{fffd}".repeat(256);
        let info = input::DeviceInfo { id: input::DeviceId(u32::MAX), name, kind: input::DeviceKind::Other };
        Datagram::new(&ToUser::Event(Event::Input(input::Event::DeviceAdded(info)))).unwrap();
    }
}
