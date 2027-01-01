//! What an app links to talk to the system. It connects with [`System::connect`],
//! which says Hello and waits for the system's; then each [`Update`] comes, with
//! the descriptor it carries, if any:
//!
//! ```no_run
//! use std::os::fd::{FromRawFd, OwnedFd};
//!
//! use qdos::{Update, conduits::Conduit};
//! # #[derive(serde::Serialize, serde::Deserialize)]
//! # struct Greeting(String);
//! # impl qdos::conduits::Message for Greeting {
//! #     const MAX_LEN: usize = 64;
//! # }
//!
//! // SAFETY: the system starts each app with its connection at CONNECTION_FD.
//! let sys = qdos::System::connect(unsafe { OwnedFd::from_raw_fd(qdos::CONNECTION_FD) })?;
//! sys.ready()?;
//! loop {
//!     match sys.next()? {
//!         Update::Event(event) => println!("{event:?}"),
//!         Update::Input { info, fd } => println!("{} to read from {fd:?}", info.name),
//!         Update::Display { info, lease } => println!("{} to draw on through {lease:?}", info.card),
//!         Update::Glasses { info, fd } => println!("glasses {} to use through {fd:?}", info.name),
//!         Update::Sound { info, fd } => println!("{} to hear or play through {fd:?}", info.id),
//!         Update::Conduit { app, socket, .. } => {
//!             // The two apps' own messages.
//!             let greetings: Conduit<Greeting, Greeting> = socket.try_into()?;
//!             println!("a conduit to {app}: {greetings:?}");
//!         }
//!         Update::Folder { folder, .. } => println!("a folder of the app's own: {folder:?}"),
//!         Update::Reply { id, reply } => println!("request {id}: {reply:?}"),
//!         Update::Lagged => println!("events were lost: the state follows"),
//!     }
//! }
//! # Ok::<(), qdos::Error>(())
//! ```
//!
//! Its descriptor ([`AsFd`](std::os::fd::AsFd)) lets a poll loop wait on it with
//! others, and [`System::try_next`] never waits. Under tokio, the feature `tokio`
//! adds `qdos::tokio::System`, whose calls `.await` instead.
//!
//! On the wire, the connection is a conduit ([`AppEnd`], [`SystemEnd`]) that
//! carries one message per datagram, its descriptors with it. Both sides are always
//! the same build, so the version in the first message only has to fail loudly when
//! they are not. The apps' manifest is encoded the same way ([`conduits::encode`]).
//!
//! The system decodes what apps send, and an app what the system and other apps
//! send, so this crate is held to the rules for untrusted input.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::os::fd::OwnedFd;

use conduits::{Conduit, Message};
use serde::{Deserialize, Serialize};

pub use client::{CONNECTION_FD, Error, System};
pub use conduits;

pub mod apps;
pub mod battery;
mod client;
pub mod display;
pub mod files;
pub mod glasses;
pub mod input;
pub mod network;
pub mod sound;
pub mod storage;
pub mod system;
#[cfg(feature = "tokio")]
pub mod tokio;
pub mod wifi;

pub const VERSION: u32 = 20;

/// The exit code of an app that asks to be started afresh: its end is no failure,
/// and its next start is at once, but a second after the last one at the soonest.
/// It is `EX_TEMPFAIL` of `sysexits.h`, "try again later".
pub const RESTART: u8 = 75;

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
    /// Room for the longest, 152 bytes: a `Request` for a file, whose id takes five bytes,
    /// with every ending it may have, each as long as it may be.
    const MAX_LEN: usize = 160;
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Request {
    /// Answered `Ok` once taken, or `Refused`.
    Power(Power),
    /// A file for the app to read, which the user is to choose: their answer may take
    /// minutes. Answered `File`. For now it is enough that the user faces the app. As that is no
    /// wish of theirs, a press or a key in it just before may come to be needed too: ask upon one.
    File(files::Endings),
    /// About the Wi-Fi networks. Answered as each says or `Wifi`, or `Refused`.
    Wifi(wifi::Request),
    /// How loud all is that plays. Answered `Ok` once taken, or `Refused`.
    Sound(sound::Request),
}

/// What an app granted `power` may ask for.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Power {
    Shutdown,
    Reboot,
    /// The device sleeps until glasses are plugged in. Refused while something is written that a
    /// sleep could cut short, such as an update, and on a board that can't.
    Sleep,
}

/// What the daemon sends: `Hello`, then the updates.
#[derive(Debug, Serialize, Deserialize)]
pub enum ToUser {
    Hello { version: u32 },
    Update(Update),
}

impl Message for ToUser {
    /// Its events carry short names the kernel gives, and the largest, a display
    /// with its connectors, takes about 50 bytes a connector: this is room for a
    /// thousand.
    const MAX_LEN: usize = conduits::LEN_CEILING;
    /// One: an input device, a card's lease, glasses, a sound stream, a conduit's socket, a
    /// file, or the app's folder.
    const MAX_FDS: usize = 1;
}

/// What the system sends after its Hello: the state as events, then the events as
/// they happen, and the replies; and new conduits to other apps.
#[derive(Debug, Serialize, Deserialize)]
pub enum Update {
    /// An event. The system sends an input device's `DeviceAdded`, a card's `Ready`,
    /// and glasses' and a sound stream's `Added` as `Input`, `Display`, `Glasses` and
    /// `Sound`, with their descriptors, never as events; and the root's `Root` as `Folder` if it can.
    Event(Event),
    /// An input device given to the app (`input::Event::DeviceAdded`), and its
    /// descriptor, opened read-only and non-blocking. It is revoked before the
    /// device's `DeviceRemoved` comes.
    Input {
        info: input::DeviceInfo,
        #[serde(with = "conduits::fd")]
        fd: OwnedFd,
    },
    /// A display card (`display::Event::Ready`), and a lease of it, which holds
    /// every CRTC, connector and plane the card had then. It ends before the card's
    /// `Lost` comes.
    Display {
        info: display::DisplayInfo,
        #[serde(with = "conduits::fd")]
        lease: OwnedFd,
    },
    /// Glasses (`glasses::Event::Added`), and a usbfs file of their USB device that
    /// holds the model's interfaces; what it may do is in `qdos-system`'s
    /// `app::glasses::open`. The interfaces are released, and the file may claim
    /// none, before the glasses' `Removed` comes. If the kernel resets the device, as at
    /// the end of a deep sleep, the file loses them, and the same glasses come again with another.
    Glasses {
        info: glasses::GlassesInfo,
        #[serde(with = "conduits::fd")]
        fd: OwnedFd,
    },
    /// A stream of a sound card (`sound::Event::Added`), and its ALSA PCM file, opened
    /// read-write and non-blocking, for the app to set up. It fails with `ENODEV` once
    /// the card is gone. The kernel cannot revoke it, nor open most streams twice: when the
    /// stream comes again, after `Lagged` for one, this is the same open file, as the
    /// app left it. So an app that still uses the stream drops this copy: to set it up
    /// anew would end what the first one plays or records.
    Sound {
        info: sound::StreamInfo,
        #[serde(with = "conduits::fd")]
        fd: OwnedFd,
    },
    /// A new conduit to the app `app`, which replaces any earlier one to it: make it
    /// a `Conduit` of the two apps' own messages with `Conduit::try_from(socket)`
    /// ([`apps`], "Conduits").
    Conduit {
        app: apps::Name,
        /// Whether `app` may show a world: whether it holds [`apps::Grant::World`].
        world: bool,
        /// And whether it may have texts said: whether it holds [`apps::Grant::Say`].
        says: bool,
        #[serde(with = "conduits::fd")]
        socket: OwnedFd,
    },
    /// The root (`storage::Event::Root`), and the app's own folder on it, for one granted
    /// [`keep`](apps::Grant::Keep): a directory open for reading, whose files the app makes, opens,
    /// renames and syncs relative to it (`openat` and its like). Its user alone gets at them, and
    /// they are there at its next start, whatever apps come and go. No program runs from it, and
    /// `..` leads nowhere: it is the top of a mount of its own.
    ///
    /// Until this comes, the app cannot know what it kept; once it has, a file that is not there was
    /// never kept. If the folder cannot be given, as one that is still to be made on a root that is
    /// read-only, `Root` comes as an event. It comes anew after `Lagged`, the same folder: the earlier
    /// descriptor is still good.
    ///
    /// The app is to bound what it keeps: nothing else does, and a full root is full for all.
    Folder {
        root: storage::MountInfo,
        #[serde(with = "conduits::fd")]
        folder: OwnedFd,
    },
    /// The answer to the request `id`.
    Reply { id: u32, reply: Reply },
    /// Events were lost, and the devices and leases given were taken back, but not
    /// the sound streams or the folder: the state follows, as events, and replaces what was known. The
    /// conduits are not events, and stay.
    Lagged,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Reply {
    Ok,
    /// Not taken: the app was not granted what it takes, too many requests are pending, another one
    /// came in between, or the system is stopping.
    Refused,
    /// The file that the user chose, or why there is none.
    File(Result<files::Chosen, files::NoFile>),
    /// The networks: the one that we are in, then those that are heard, the strongest first, then
    /// the others that are known.
    Networks(Vec<wifi::Network>),
    /// Why a request about Wi-Fi was not done.
    Wifi(wifi::Failure),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Event {
    System(system::Event),
    Storage(storage::Event),
    Network(network::Event),
    Display(display::Event),
    Glasses(glasses::Event),
    Input(input::Event),
    Sound(sound::Event),
    Wifi(wifi::Event),
    Apps(apps::Event),
    Battery(battery::Event),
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
from! {
    System: system, Storage: storage, Network: network, Display: display,
    Glasses: glasses, Input: input, Sound: sound, Wifi: wifi, Apps: apps, Battery: battery
}

#[cfg(test)]
mod tests {
    use super::*;
    use conduits::{Datagram, DecodeError, decode, encode};

    fn valid() -> Vec<FromUser> {
        let mut msgs = vec![FromUser::Hello { version: 0 }, FromUser::Hello { version: u32::MAX }, FromUser::Ready];
        for id in [0, 1, 127, 128, u32::MAX] {
            let longest = vec!["a".repeat(files::MAX_ENDING); files::MAX_ENDINGS];
            let name = wifi::Name::try_from(vec![0xff; wifi::NAME_MAX]).unwrap();
            let password = Some("p".repeat(63).try_into().unwrap());
            for request in [
                Request::Wifi(wifi::Request::List),
                Request::Wifi(wifi::Request::Join { name: name.clone(), password, hidden: true }),
                Request::Wifi(wifi::Request::Join { name: name.clone(), password: None, hidden: false }),
                Request::Wifi(wifi::Request::Forget(name)),
                Request::Wifi(wifi::Request::StartOver),
                Request::Sound(sound::Request::Loudness { card: u32::MAX, to: 100.try_into().unwrap() }),
                Request::Sound(sound::Request::Mute(true)),
                Request::Power(Power::Shutdown),
                Request::Power(Power::Reboot),
                Request::Power(Power::Sleep),
                Request::File(files::Endings::default()),
                Request::File(longest.try_into().unwrap()),
            ] {
                msgs.push(FromUser::Request { id, request });
            }
        }
        msgs
    }

    #[test]
    fn messages_from_the_user_fit_the_limit() {
        let longest = valid().iter().map(|msg| encode(msg).unwrap().len()).max();
        assert_eq!(longest, Some(152));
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

    /// Arbitrary datagrams, half of them short and half up to twice an app's longest, from a
    /// fixed seed: decoding them never panics, as either side's messages.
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
            let most = if next() % 2 == 0 { 16 } else { 2 * FromUser::MAX_LEN };
            let len = next() as usize % (most + 1);
            // Small values half of the time, so that tags and lengths are often valid.
            let mask = if next() % 2 == 0 { 0x03 } else { 0xff };
            let bytes: Vec<u8> = (0..len).map(|_| next() as u8 & mask).collect();
            match decode::<FromUser>(&bytes) {
                Ok(_) => decoded += 1,
                Err(DecodeError::Trailing(n)) => assert!(n > 0 && n < bytes.len()),
                Err(e) => assert!(matches!(e, DecodeError::Invalid(_)), "{e}"),
            }
            // The other direction, which an app decodes.
            let _ = decode::<ToUser>(&bytes);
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
        let fd = || OwnedFd::from(std::fs::File::open("/dev/null").unwrap());
        Datagram::new(&ToUser::Update(Update::Display { info, lease: fd() })).unwrap();
        // An input device's name is read into 256 bytes, each 3 at most once
        // decoded lossily.
        let name = "\u{fffd}".repeat(256);
        let (id, kind) = (input::DeviceId(u32::MAX), input::DeviceKind::Other);
        let info = input::DeviceInfo { id, name, kind, glasses: Some("1-1".into()) };
        Datagram::new(&ToUser::Update(Update::Input { info, fd: fd() })).unwrap();
    }
}
