//! The apps an image runs, as its distro declares them, and what each may use. The
//! image carries them in a manifest, a `Vec<App>` that `check` passes, encoded as
//! the messages are, at `MANIFEST`, and each app's program at `/apps/<name>`, and
//! the events that tell every app how each app runs.
//!
//! # Conduits
//!
//! Two apps get a conduit between them if either names the other in its
//! [`App::conduits`], or both do. Say they are A and B:
//!
//! - A conduit is a pair of Unix `SOCK_SEQPACKET` sockets, which the system makes
//!   once A and B have both said their Hello. A gets one socket, in an
//!   [`Update::Conduit`](crate::Update::Conduit) naming B, and B the other, in one
//!   naming A; no other app hears of it. After its Hello an app gets these for the
//!   apps connected then, before the state; for an app that says its Hello later,
//!   as it comes.
//! - A and B speak [`conduits::Conduit`] over it, with messages of their own: each
//!   takes its socket with `Conduit::try_from`. Their messages may carry
//!   descriptors ([`conduits::fd`]), those of their grants included.
//! - The system never reads a conduit, and keeps no copy of a socket it sent, but for
//!   those of an app granted [`Grant::Microphone`], to see its conduits end. A
//!   conduit is not an event: `Lagged` leaves it as it is.
//! - When B's run ends, A is sent nothing. A receive on A's socket says `Closed`
//!   once no copy of B's socket is open (a process B passed it to may hold one), and
//!   [`Event::Ended`] tells every app. When B runs again, both get a new conduit,
//!   which replaces the old one. The system does not revoke a socket: B could relay
//!   what it is sent anyway.
//! - One socket may go out without the other: when the system stops, or when B
//!   ends before A's socket goes out, which is then dropped. The one sent reads
//!   `Closed`.
//! - If the system cannot make the pair, it logs why, and makes none until A or B
//!   runs again.
//! - Once the system is stopping, it sends no `Update::Conduit`: `Stopping` is the
//!   last message.
//! - `SO_PEERCRED` on a conduit names the system, which made it, not the other app.

use std::{collections::BTreeMap, fmt};

use serde::{Deserialize, Serialize};

/// Where the image has its manifest.
pub const MANIFEST: &str = "/etc/qdos/apps";
/// Where the image has the apps' programs, each named as its app.
pub const DIR: &str = "/apps";
/// Where the image has its logo, a PNG, if it has one.
pub const LOGO: &str = "/usr/share/logo.png";
/// Where the image has the sounds of what its apps say that were made ahead, if it has some: for the app that speaks,
/// which knows the name of each (`speaker::name`).
pub const SOUNDS: &str = "/usr/share/sounds";
/// The most bytes of a sound that is kept or brought: 15 seconds of 24,000 samples each, of two bytes.
pub const SOUND_MAX: usize = 15 * 24_000 * 2;

/// Whether a file of so many bytes can be a sound: what packs or writes one refuses any that the app that speaks would.
pub fn is_sound(bytes: u64) -> bool {
    (1..=SOUND_MAX as u64).contains(&bytes) && bytes.is_multiple_of(2)
}

/// An app in the manifest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct App {
    pub name: Name,
    pub grants: Vec<Grant>,
    /// A trial waits for the app unless it is optional: it commits only once the app
    /// is ready, and rolls back if the app fails before.
    pub optional: bool,
    /// The apps it has a conduit to ("Conduits").
    pub conduits: Vec<Name>,
}

/// How an app runs. Every app gets these, its own included: they carry no
/// authority. The state holds the last of each app.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Event {
    /// It was started.
    Running(Name),
    /// It ended, broke the protocol or did not start: it is started again after a
    /// wait, unless the system stops first.
    Ended(Name),
}

/// The grants one app at most may hold: a lease takes every CRTC of the card, and
/// a second open of it is not its master; an input device one app grabs, the
/// others do not hear; a render node is one user's; an interface one file claims;
/// most sound streams open once; the user stands in one world at a time; and one app is
/// enough to be told the passwords of networks, and to set how loud it is. Until the system shares them (#13).
pub const EXCLUSIVE: [Grant; 9] = [
    Grant::Display,
    Grant::Input,
    Grant::Gpu,
    Grant::Glasses,
    Grant::Microphone,
    Grant::Speaker,
    Grant::World,
    Grant::Wifi,
    Grant::Loudness,
];

/// Why apps are not ones a system runs.
#[derive(Debug, PartialEq)]
pub enum Invalid {
    /// Not after the app before it in name order, or named twice.
    Unordered(Name),
    /// One of `EXCLUSIVE`, held by these apps.
    Shared(Grant, Vec<Name>),
    /// The app names a conduit to one that is no app.
    UnknownConduit(Name, Name),
    /// The app names a conduit to itself.
    OwnConduit(Name),
    /// The two would run as one user ([`Name::id`]).
    SameUser(Name, Name),
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Invalid::Unordered(name) => write!(f, "app {name} is out of name order, or named twice"),
            Invalid::Shared(grant, holders) => {
                let holders: Vec<_> = holders.iter().map(|name| &**name).collect();
                write!(f, "apps {} hold `{grant}`: one app at most may hold it, until #13", holders.join(", "))
            }
            Invalid::UnknownConduit(app, other) => write!(f, "app {app} names a conduit to {other}, which is no app"),
            Invalid::OwnConduit(app) => write!(f, "app {app} names a conduit to itself"),
            Invalid::SameUser(one, other) => {
                write!(f, "apps {one} and {other} would both run as user {}: rename the newer one", one.id())?;
                write!(f, ", as what an app kept stays under its name")
            }
        }
    }
}

impl std::error::Error for Invalid {}

/// Whether `apps` are ones a system runs: in strict name order, so each named
/// once, each a user of its own, each of `EXCLUSIVE` held by one at most, and each
/// conduit to another app.
pub fn check(apps: &[App]) -> Result<(), Invalid> {
    for pair in apps.windows(2) {
        if let [before, app] = pair
            && before.name >= app.name
        {
            return Err(Invalid::Unordered(app.name.clone()));
        }
    }
    let mut users = BTreeMap::new();
    for app in apps {
        if let Some(other) = users.insert(app.name.id(), &app.name) {
            return Err(Invalid::SameUser(other.clone(), app.name.clone()));
        }
    }
    for grant in EXCLUSIVE {
        let holders: Vec<_> =
            apps.iter().filter(|app| app.grants.contains(&grant)).map(|app| app.name.clone()).collect();
        if holders.len() > 1 {
            return Err(Invalid::Shared(grant, holders));
        }
    }
    for app in apps {
        for other in &app.conduits {
            if *other == app.name {
                return Err(Invalid::OwnConduit(app.name.clone()));
            }
            if apps.binary_search_by(|known| known.name.cmp(other)).is_err() {
                return Err(Invalid::UnknownConduit(app.name.clone(), other.clone()));
            }
        }
    }
    Ok(())
}

/// What an app may use. A fixed set the system implements: a distro cannot add one.
/// An app gets the events that carry no authority, the system's, storage's, the
/// network's and the apps', whatever it was granted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Grant {
    /// The display events, and a lease of each card ([`Update::Display`](crate::Update::Display)).
    Display,
    /// The input events, and a descriptor of each device ([`Update::Input`](crate::Update::Input)).
    Input,
    /// Shutdown and Reboot: without it they are `Refused`. The app is also told how the battery is
    /// ([`battery::Event`](crate::battery::Event)).
    Power,
    /// The system's network. An app without it has a network namespace of its own, with
    /// nothing in it but a loopback interface that is down: it has no address, and reaches
    /// neither the abstract sockets of others nor the system's network by netlink. A socket
    /// that it is handed is of the network it was made in. The network's events reach every app.
    Network,
    /// The GPUs' render nodes, `/dev/dri/renderD*`, which a driver such as Mesa's
    /// opens by path: at each of the app's starts they are its user's alone, mode
    /// 0600. No card's node: a display comes only as a lease.
    Gpu,
    /// The glasses' events, and a usbfs file of each one's device, which holds the
    /// model's interfaces ([`Update::Glasses`](crate::Update::Glasses)).
    Glasses,
    /// The sound streams that record, of every card, and their events
    /// ([`Update::Sound`](crate::Update::Sound)). No card's controls, which reach all of
    /// its streams: its volume and its switches are the system's. The holder is ended, at once, as soon
    /// as one of its conduits ends, and started again: it can't be told from outside that it closed the
    /// microphone, and nobody shows the user any more that it is open.
    Microphone,
    /// The sound streams that play, in the same way. What it plays the shell knows nothing of.
    Speaker,
    /// To have the shell say texts aloud. The system gives nothing for it, but tells each app that has a
    /// conduit to a holder ([`Update::Conduit`](crate::Update::Conduit)). It opens no sound stream: the shell
    /// says a text only while no microphone is open. So an app is to have this one, and not
    /// [`Speaker`](Grant::Speaker), which plays past that.
    Say,
    /// To fill all that the user sees around the panels. The system gives nothing for it, but
    /// tells each app that has a conduit to the holder ([`Update::Conduit`](crate::Update::Conduit)):
    /// one of them draws it.
    World,
    /// A folder of the app's own on the root, for its files from one start to the next
    /// ([`Update::Folder`](crate::Update::Folder)).
    Keep,
    /// To list the Wi-Fi networks, join one and forget it ([`wifi`](crate::wifi)): without it that is
    /// `Refused`. It is the shell's, so that no other app is told a password.
    Wifi,
    /// To set how loud all is that plays, and to mute it ([`sound::Request`](crate::sound::Request)):
    /// without it that is `Refused`, and the app isn't told either. It is the shell's.
    Loudness,
}

impl fmt::Display for Grant {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let name = match self {
            Grant::Display => "display",
            Grant::Input => "input",
            Grant::Power => "power",
            Grant::Network => "network",
            Grant::Gpu => "gpu",
            Grant::Glasses => "glasses",
            Grant::Microphone => "microphone",
            Grant::Speaker => "speaker",
            Grant::Say => "say",
            Grant::World => "world",
            Grant::Keep => "keep",
            Grant::Wifi => "wifi",
            Grant::Loudness => "loudness",
        };
        f.write_str(name)
    }
}

/// An app's name: one to `MAX_NAME` lowercase ASCII letters, digits and dashes,
/// starting with a letter. It names a file and a cgroup, so it is never a path
/// of more than one component, nor one of a cgroup's own files, which have a dot.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Name(String);

pub const MAX_NAME: usize = 32;

impl Name {
    /// The app's uid and gid, 10000 to 59999: above the system's own, and among the 65536 that a
    /// container has. It follows from the name alone (FNV-1a), as what the app keeps on the root
    /// is this user's: it stays the same whatever apps come and go, and may never be made
    /// another way. [`check`] refuses two apps with one number.
    pub fn id(&self) -> u32 {
        let hash = self.bytes().fold(0x811c_9dc5, |hash: u32, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193));
        10_000 + hash % 50_000
    }
}

impl TryFrom<String> for Name {
    type Error = String;

    fn try_from(name: String) -> Result<Self, String> {
        let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        let first = |c: char| c.is_ascii_lowercase();
        match name.len() <= MAX_NAME && name.starts_with(first) && name.chars().all(allowed) {
            true => Ok(Name(name)),
            false => Err(format!("{name:?} is not an app name: up to {MAX_NAME} of a-z, 0-9 and -, from a letter")),
        }
    }
}

impl std::ops::Deref for Name {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conduits::{decode, encode};

    #[test]
    fn only_a_single_short_safe_component_is_a_name() {
        for good in ["a", "ui", "vos-node", "app2", &"a".repeat(MAX_NAME)] {
            assert_eq!(Name::try_from(good.to_string()).as_deref(), Ok(good));
        }
        let long = "a".repeat(MAX_NAME + 1);
        for bad in ["", ".", "..", "a/b", "a.b", "cgroup.procs", "A", "1a", "-a", "a b", "a\0", "é", &long] {
            assert!(Name::try_from(bad.to_string()).is_err(), "{bad:?}");
        }
    }

    /// The manifest is checked as it is decoded: a name that is not one fails it.
    #[test]
    fn a_manifest_decodes_only_with_valid_names() {
        let grants = vec![Grant::Display, Grant::Power];
        let app = |name: &str, optional, conduits: &[&str]| App {
            name: Name(name.into()),
            grants: grants.clone(),
            optional,
            conduits: conduits.iter().map(|other| Name(other.to_string())).collect(),
        };
        let manifest = vec![app("test", false, &["ui"]), app("ui", true, &[])];
        assert_eq!(decode::<Vec<App>>(&encode(&manifest).unwrap()), Ok(manifest));
        assert!(decode::<Vec<App>>(&encode(&vec![app("../init", false, &[])]).unwrap()).is_err());
        assert!(decode::<Vec<App>>(&encode(&vec![app("test", false, &["../init"])]).unwrap()).is_err());
    }

    /// Apps in strict name order, none of `EXCLUSIVE` held twice, pass; the first
    /// failure is told.
    #[test]
    fn apps_are_checked_for_order_and_exclusive_grants() {
        use Grant::*;
        let app = |name: &str, grants: &[Grant]| App {
            name: Name(name.into()),
            grants: grants.to_vec(),
            optional: false,
            conduits: vec![],
        };
        let name = |name: &str| Name(name.into());
        let cases = [
            (vec![], Ok(())),
            (vec![app("a", &[Display, Input, Power])], Ok(())),
            (vec![app("a", &[Display, Power]), app("b", &[Input, Power])], Ok(())),
            (vec![app("b", &[]), app("a", &[])], Err(Invalid::Unordered(name("a")))),
            (vec![app("a", &[]), app("a", &[])], Err(Invalid::Unordered(name("a")))),
            (
                vec![app("a", &[Display]), app("b", &[]), app("c", &[Display])],
                Err(Invalid::Shared(Display, vec![name("a"), name("c")])),
            ),
            (vec![app("a", &[Input]), app("b", &[Input])], Err(Invalid::Shared(Input, vec![name("a"), name("b")]))),
            (vec![app("a", &[Gpu]), app("b", &[Gpu])], Err(Invalid::Shared(Gpu, vec![name("a"), name("b")]))),
            (vec![app("a", &[Glasses]), app("b", &[Glasses])], Err(Invalid::Shared(Glasses, vec![name("a"), name("b")]))),
            (vec![app("a", &[Microphone]), app("b", &[Speaker])], Ok(())),
            (
                vec![app("a", &[Microphone]), app("b", &[Microphone])],
                Err(Invalid::Shared(Microphone, vec![name("a"), name("b")])),
            ),
            (
                vec![app("a", &[Speaker]), app("b", &[Speaker])],
                Err(Invalid::Shared(Speaker, vec![name("a"), name("b")])),
            ),
            (vec![app("a", &[World]), app("b", &[World])], Err(Invalid::Shared(World, vec![name("a"), name("b")]))),
        ];
        for (apps, expected) in cases {
            assert_eq!(check(&apps), expected, "{apps:?}");
        }
    }

    /// The numbers are for good: a card holds files by them.
    #[test]
    fn an_apps_user_follows_from_its_name_and_is_its_own() {
        let name = |name: &str| Name(name.into());
        assert_eq!(["shell", "voice", "speaker"].map(|app| name(app).id()), [32785, 26217, 17154]);
        let app = |app: &str| App { name: name(app), grants: vec![], optional: false, conduits: vec![] };
        let apps = ["glides", "ui", "world"].map(app);
        assert_eq!(check(&apps), Err(Invalid::SameUser(name("glides"), name("world"))));
    }

    /// Each conduit is to another app, named from either side or both; the first
    /// failure is told.
    #[test]
    fn each_conduit_is_to_another_app() {
        let name = |name: &str| Name(name.into());
        let app = |app: &str, conduits: &[&str]| App {
            name: name(app),
            grants: vec![],
            optional: false,
            conduits: conduits.iter().map(|other| name(other)).collect(),
        };
        let cases = [
            ("one side", vec![app("ui", &["vos"]), app("vos", &[])], Ok(())),
            ("the other side", vec![app("ui", &[]), app("vos", &["ui"])], Ok(())),
            ("both sides", vec![app("ui", &["vos"]), app("vos", &["ui"])], Ok(())),
            ("two pairs", vec![app("a", &["b", "c"]), app("b", &["c"]), app("c", &[])], Ok(())),
            ("no such app", vec![app("ui", &["vos"])], Err(Invalid::UnknownConduit(name("ui"), name("vos")))),
            ("itself", vec![app("ui", &["ui"])], Err(Invalid::OwnConduit(name("ui")))),
        ];
        for (case, apps, expected) in cases {
            assert_eq!(check(&apps), expected, "{case}");
        }
    }
}
