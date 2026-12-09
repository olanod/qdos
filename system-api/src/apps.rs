//! The apps an image runs, as its distro declares them, and what each may use. The
//! image carries them in a manifest, a `Vec<App>` that `check` passes, encoded as
//! the messages are, at `MANIFEST`, and each app's program at `/apps/<name>`, and
//! the events that tell every app how each app runs.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Where the image has its manifest.
pub const MANIFEST: &str = "/etc/qdos/apps";
/// Where the image has the apps' programs, each named as its app.
pub const DIR: &str = "/apps";

/// An app in the manifest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct App {
    pub name: Name,
    pub grants: Vec<Grant>,
    /// A trial waits for the app unless it is optional: it commits only once the app
    /// is ready, and rolls back if the app fails before.
    pub optional: bool,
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
/// others do not hear. Until the system shares them (#13).
pub const EXCLUSIVE: [Grant; 2] = [Grant::Display, Grant::Input];

/// Why apps are not ones a system runs.
#[derive(Debug, PartialEq)]
pub enum Invalid {
    /// Not after the app before it in name order, or named twice.
    Unordered(Name),
    /// One of `EXCLUSIVE`, held by these apps.
    Shared(Grant, Vec<Name>),
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Invalid::Unordered(name) => write!(f, "app {name} is out of name order, or named twice"),
            Invalid::Shared(grant, holders) => {
                let holders: Vec<_> = holders.iter().map(|name| &**name).collect();
                write!(f, "apps {} hold `{grant}`: one app at most may hold it, until #13", holders.join(", "))
            }
        }
    }
}

impl std::error::Error for Invalid {}

/// Whether `apps` are ones a system runs: in strict name order, so each named
/// once, and each of `EXCLUSIVE` held by one at most.
pub fn check(apps: &[App]) -> Result<(), Invalid> {
    for pair in apps.windows(2) {
        if let [before, app] = pair
            && before.name >= app.name
        {
            return Err(Invalid::Unordered(app.name.clone()));
        }
    }
    for grant in EXCLUSIVE {
        let holders: Vec<_> =
            apps.iter().filter(|app| app.grants.contains(&grant)).map(|app| app.name.clone()).collect();
        if holders.len() > 1 {
            return Err(Invalid::Shared(grant, holders));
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
    /// The display events, and a lease of each card with its `Ready`.
    Display,
    /// The input events, and a descriptor of each device with its `DeviceAdded`.
    Input,
    /// Shutdown and Reboot: without it they are `Refused`.
    Power,
}

impl fmt::Display for Grant {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let name = match self {
            Grant::Display => "display",
            Grant::Input => "input",
            Grant::Power => "power",
        };
        f.write_str(name)
    }
}

/// An app's name: one to `MAX_NAME` lowercase ASCII letters, digits and dashes,
/// starting with a letter. It names a file and a cgroup, so it is never a path
/// of more than one component, nor one of a cgroup's own files, which have a dot.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Name(String);

pub const MAX_NAME: usize = 32;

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
    use crate::{decode, encode};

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
        let app = |name: &str, optional| App { name: Name(name.into()), grants: grants.clone(), optional };
        let manifest = vec![app("test", false), app("ui", true)];
        assert_eq!(decode::<Vec<App>>(&encode(&manifest).unwrap()), Ok(manifest));
        assert!(decode::<Vec<App>>(&encode(&vec![app("../init", false)]).unwrap()).is_err());
    }

    /// Apps in strict name order, none of `EXCLUSIVE` held twice, pass; the first
    /// failure is told.
    #[test]
    fn apps_are_checked_for_order_and_exclusive_grants() {
        use Grant::*;
        let app =
            |name: &str, grants: &[Grant]| App { name: Name(name.into()), grants: grants.to_vec(), optional: false };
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
        ];
        for (apps, expected) in cases {
            assert_eq!(check(&apps), expected, "{apps:?}");
        }
    }
}
