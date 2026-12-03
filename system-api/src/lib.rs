//! The protocol between the daemon and the user process, over the socket pair the
//! daemon starts it with: one message per datagram, encoded with `postcard`. Both
//! sides are always the same build, so the version in the first message only has
//! to fail loudly when they are not.

use std::fmt;

use serde::{Deserialize, Serialize};

pub mod api;
pub mod msg;
pub mod transport;

/// Re-export conduits framing for direct use by the daemon.
#[cfg(feature = "transport-unix")]
pub use conduits::channel::frame;
#[cfg(feature = "transport-unix")]
pub mod unix;

pub use msg::{
    ClientMsg, Envelope, Msg, ServerMsg, device, display, input, network, storage, system,
};
pub use transport::Transport;

#[cfg(feature = "transport-unix")]
pub use unix::{ScmTransport, UnixTransport};

#[cfg(feature = "device")]
pub use api::DeviceApi;
#[cfg(feature = "input")]
pub use api::InputApi;
#[cfg(feature = "log")]
pub use api::LogApi;
#[cfg(feature = "storage")]
pub use api::StorageApi;
#[cfg(feature = "system")]
pub use api::SystemApi;

pub const SOCKET_PATH: &str = "/run/qdos/system.sock";

/// Returns the IPC socket path, checking `QDOS_SOCKET` env var first.
pub fn socket_path() -> String {
    std::env::var("QDOS_SOCKET").unwrap_or_else(|_| SOCKET_PATH.into())
}

pub const VERSION: u32 = 1;
/// The largest message the user process sends. None of them varies in length:
/// the largest takes 7 bytes.
pub const MAX_FROM_USER: usize = 16;
/// The largest message the daemon sends. Its events carry short names the
/// kernel gives, and the largest, a display with its connectors, takes about 50
/// bytes a connector: this is room for a thousand, and still fits a socket's
/// default send buffer three times.
pub const MAX_TO_USER: usize = 64 << 10;

/// What the user process sends: `Hello` first, then requests.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FromUser {
    Hello { version: u32 },
    /// Answered by one `Reply` with the same id.
    Request { id: u32, request: Request },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Request {
    Shutdown,
    Reboot,
}

/// What the daemon sends: `Hello`, then the state as events, then the events as
/// they happen, and the replies.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ToUser {
    Hello { version: u32 },
    Reply { id: u32, reply: Reply },
    Event(Event),
    /// Events were lost: the state follows, as events, and replaces what was known.
    Lagged,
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
}

/// `msg` as one datagram.
pub fn encode<T: Serialize>(msg: &T) -> Vec<u8> {
    // Fails only for types postcard cannot encode, such as a sequence of unknown length.
    postcard::to_allocvec(msg).expect("protocol messages encode")
}

/// The message `datagram` holds, all of it: postcard's own `from_bytes` ignores
/// what follows a message.
pub fn decode<'a, T: Deserialize<'a>>(datagram: &'a [u8]) -> Result<T, DecodeError> {
    match postcard::take_from_bytes(datagram) {
        Ok((msg, [])) => Ok(msg),
        Ok((_, rest)) => Err(DecodeError::Trailing(rest.len())),
        Err(e) => Err(DecodeError::Invalid(e)),
    }
}

#[derive(Debug, PartialEq)]
pub enum DecodeError {
    Invalid(postcard::Error),
    /// A message followed by this many bytes.
    Trailing(usize),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            DecodeError::Invalid(e) => write!(f, "{e}"),
            DecodeError::Trailing(n) => write!(f, "{n} byte(s) after the message"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid() -> Vec<FromUser> {
        let mut msgs = vec![FromUser::Hello { version: 0 }, FromUser::Hello { version: u32::MAX }];
        for id in [0, 1, 127, 128, u32::MAX] {
            for request in [Request::Shutdown, Request::Reboot] {
                msgs.push(FromUser::Request { id, request });
            }
        }
        msgs
    }

    #[test]
    fn messages_from_the_user_fit_the_limit() {
        let longest = valid().iter().map(|msg| encode(msg).len()).max();
        assert_eq!(longest, Some(7));
        assert!(7 <= MAX_FROM_USER);
    }

    /// Why `decode` exists.
    #[test]
    fn postcard_alone_accepts_trailing_bytes() {
        let bytes = [encode(&FromUser::Hello { version: 1 }), vec![0]].concat();
        assert_eq!(postcard::from_bytes::<FromUser>(&bytes), Ok(FromUser::Hello { version: 1 }));
        assert_eq!(decode::<FromUser>(&bytes), Err(DecodeError::Trailing(1)));
    }

    /// Every prefix of a valid message is refused, and so is a valid message with
    /// anything after it.
    #[test]
    fn only_whole_messages_decode() {
        for msg in valid() {
            let bytes = encode(&msg);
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

    /// Arbitrary datagrams, from a fixed seed: decoding never panics, and what
    /// decodes used every byte.
    #[test]
    fn arbitrary_bytes_never_panic_nor_leave_bytes_unread() {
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
            let len = next() as usize % (2 * MAX_FROM_USER + 1);
            // Small values half of the time, so that tags and lengths are often valid.
            let mask = if next() % 2 == 0 { 0x03 } else { 0xff };
            let bytes: Vec<u8> = (0..len).map(|_| next() as u8 & mask).collect();
            match decode::<FromUser>(&bytes) {
                Ok(_) => {
                    decoded += 1;
                    assert!(matches!(postcard::take_from_bytes::<FromUser>(&bytes), Ok((_, []))));
                }
                Err(DecodeError::Trailing(n)) => assert!(n > 0 && n < bytes.len()),
                Err(DecodeError::Invalid(_)) => {}
            }
            // The other direction, which the user process decodes.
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
            dev_path: "/dev/dri/card99".into(),
            connectors: (0..1000).map(connector).collect(),
        };
        let display = encode(&ToUser::Event(Event::Display(display::Event::Ready(info))));
        assert!(display.len() <= MAX_TO_USER, "{} bytes", display.len());
        // An input device's name is read into 256 bytes, each 3 at most once
        // decoded lossily.
        let name = "\u{fffd}".repeat(256);
        let info = input::DeviceInfo { id: input::DeviceId(u32::MAX), name, kind: input::DeviceKind::Other };
        let input = encode(&ToUser::Event(Event::Input(input::Event::DeviceAdded(info))));
        assert!(input.len() <= MAX_TO_USER, "{} bytes", input.len());
    }
}
