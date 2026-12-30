//! The Wi-Fi networks, for the app granted [`wifi`](crate::apps::Grant::Wifi): which there are, to
//! join one, and to forget it ([`Request::Wifi`](crate::Request::Wifi)). Which networks are heard
//! tells where the device is, so only the app that asks gets them.

use std::fmt;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// What the app may ask for. An answer may take minutes, some five at the worst: the radio listens for some
/// seconds, and then each of three access points with WPA3, and of three with WPA2, has up to 30 s to let us in.
/// Those that didn't answer are tried once more, after it has listened again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Request {
    /// Has the radio listen, for some seconds. Answered [`Networks`](crate::Reply::Networks).
    List,
    /// Leaves the network that we are in, and joins this one: with `password`, which is kept once it
    /// has let us in, or else with the one that is kept. Answered `Ok` once we are in. An address may
    /// take a moment more: [`Connected`](crate::network::Event::Connected) tells. If it fails the
    /// known networks are joined again. Unless it fails at once, as with [`Failure::NoPassword`],
    /// it ends the `Join` before if that is not answered yet, which is `Refused` then.
    ///
    /// Of a network that hides its name the user has to type that: then it is `hidden`, which is kept
    /// with the password until a `Forget`: to join it again without it changes nothing. The radio asks for
    /// it by its name, aloud, wherever it hears a network with a password that hides its own. Who hears that
    /// can pretend to be this network, and test passwords on our tries. So say it only of one that does hide.
    Join { name: Name, password: Option<Password>, hidden: bool },
    /// Deletes the password that is kept, and leaves the network if we are in it. Answered `Ok` once
    /// we are out of it.
    Forget(Name),
    /// After [`Failure::Damaged`]: begins with no password kept. The damaged file is put aside, and
    /// deleted at the next `StartOver` or `Forget`. Answered `Ok`.
    StartOver,
}

/// Told to the app granted [`wifi`](crate::apps::Grant::Wifi) alone, as the name tells where the device is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Event {
    /// This interface is in the network of this `name`: that has let us in, so the password was right, and
    /// is kept, if it could be. An address may take a moment more, or be there already:
    /// [`Connected`](crate::network::Event::Connected) tells.
    Joined { interface: String, name: Name },
    /// It is not in it any more. If it joins the same one again at once it may stay
    /// [`Connected`](crate::network::Event::Connected) all the while.
    Left { interface: String },
}

/// Why it was not done.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Failure {
    /// There is no radio, or it doesn't work.
    NoRadio,
    /// The network is not heard, in two looks. It may hide its name, but wasn't said to be `hidden`; or it is, and
    /// has no password that we can join by.
    NotHeard,
    /// It is secured in a way that we can't join yet, or not at all: told after two looks, but after one if only our
    /// radio can't do it.
    Unsupported,
    /// It was joined by WPA3 before, and is heard only with WPA2 now, in two looks. Somebody may pretend to be it, to
    /// get at its password; or its access point was changed. Only if the user says so, `Forget` it, and
    /// `Join` it anew, with its password and whether it is `hidden`.
    OnlyWpa2,
    /// None was given, and none is kept.
    NoPassword,
    /// The strongest access point didn't take it, or lacks it itself, or so it was with at least half of those that
    /// were tried.
    WrongPassword,
    /// No access point has let us in: they don't answer, or refuse us. A weaker one of several may not have
    /// taken the password, which says little.
    NoAnswer,
    /// What is kept can't be read, as it is damaged: [`Request::StartOver`] is the way out.
    Damaged,
    /// The passwords can't be read or written. After a `Join` with a password we may be in the
    /// network all the same.
    Store,
}

/// A network that is heard, or known. Access points that agree in name and security are one. One
/// that hides its name is there only if it is known, or has just told its name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Network {
    pub name: Name,
    /// `Wpa2` if it isn't heard, though it may have WPA3.
    pub security: Security,
    /// Of its strongest access point, from 1, hardly there, to 4. None if it isn't heard.
    pub strength: Option<u8>,
    /// Its password is kept.
    pub known: bool,
    /// We are in it.
    pub joined: bool,
}

/// How a network is secured.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Security {
    /// Not at all.
    Open,
    /// By a password, as WPA2 has it, with AES-CCMP for every frame. It may have WPA3 too, in a way
    /// that we or the radio can't join by.
    Wpa2,
    /// By a password, as WPA3 has it. It may have WPA2 too, which isn't tried.
    Wpa3,
    /// In a way that we don't know: by accounts, by the broken WEP and TKIP, or by WPA3 with only
    /// its older way to use the password.
    Other,
}

/// The longest name of a network.
pub const NAME_MAX: usize = 32;

/// A network's name: 1 to 32 bytes, not all zero. Any bytes, so not always text, and as text
/// not always fit to be shown or logged: whoever is in reach can choose one, and it tells where the
/// device is. So `Debug` doesn't show it.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Name")
    }
}

impl AsRef<[u8]> for Name {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

/// A password that a network can have: 8 to 63 characters of ASCII. It is wiped from memory when it
/// is dropped, and `Debug` doesn't show it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Password(Zeroizing<String>);

impl Password {
    /// The password itself, not to be copied or shown.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Password {
    type Error = &'static str;

    fn try_from(password: String) -> Result<Self, Self::Error> {
        let password = Zeroizing::new(password);
        match (8..=63).contains(&password.len()) && password.bytes().all(|c| (b' '..=b'~').contains(&c)) {
            true => Ok(Self(password)),
            false => Err("no password of a network"),
        }
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Password")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_not_shown() {
        assert_eq!(format!("{:?}", Name::try_from(b"Upstairs".to_vec()).unwrap()), "Name");
    }

    #[test]
    fn a_password_is_8_to_63_characters_of_ascii_and_not_shown() {
        for good in ["12345678", " ~ with spaces ", &"p".repeat(63)] {
            let password = Password::try_from(good.to_owned()).unwrap();
            assert_eq!((password.expose(), &*format!("{password:?}")), (good, "Password"));
        }
        for bad in ["", "1234567", &"p".repeat(64), "with\ttab", "contrase\u{f1}a"] {
            assert!(Password::try_from(bad.to_owned()).is_err(), "{bad:?}");
        }
    }
}
