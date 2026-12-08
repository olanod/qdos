//! Distro profiles, `distros/<name>.toml`: which programs an image runs. An image is
//! a board and a distro.

use crate::apk::Name;
use serde::Deserialize;
use std::{fs, io, path::Path};

/// A distro profile. A key it does not know is an error, as in a board profile.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Distro {
    /// The cargo package of the user process, packed at `/user`.
    pub user: Option<Name>,
}

impl Distro {
    pub fn load(profile: &Path) -> io::Result<Distro> {
        let text = fs::read_to_string(profile)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", profile.display())))?;
        toml::from_str(&text).map_err(|e| io::Error::other(format!("{}: {e}", profile.display())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn committed_distros_load() {
        let distros = Path::new(env!("CARGO_MANIFEST_DIR")).join("../distros");
        let names = crate::board::names(&distros).unwrap();
        assert!(names.contains(&"dev".to_string()), "{names:?}");
        for name in names {
            Distro::load(&distros.join(format!("{name}.toml"))).unwrap();
        }
    }
}
