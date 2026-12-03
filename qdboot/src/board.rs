//! Board profiles, `boards/<name>.toml`.

use crate::apk::{Branch, Name};
use serde::{Deserialize, de::IgnoredAny};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

/// A board profile. A key it does not know is an error, so a misspelt one is not
/// silently left out of the image.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Board {
    /// Read by the justfile, which builds the daemon.
    #[serde(default, rename = "rust_target")]
    _rust_target: IgnoredAny,
    #[serde(default, rename = "features")]
    _features: IgnoredAny,
    pub arch: Name,
    /// The Alpine release branch the packages come from.
    pub alpine: Branch,
    pub packages: Vec<Name>,
    /// None for the container, which is packed as a directory instead of an image.
    pub boot: Option<Boot>,
    pub postmarketos: Option<Postmarketos>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Boot {
    /// The image's file name in the output directory.
    pub image: Name,
    /// The kernel's file name in the package's `boot/`.
    pub kernel: Name,
    /// Relative to the boot partition.
    pub dtb: Option<RelativePath>,
    pub cmdline: String,
    /// In 512-byte sectors.
    pub first_partition: u64,
    pub firmware: Option<Firmware>,
}

/// A blob written raw before the first partition.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Firmware {
    /// Its path in a package.
    pub file: RelativePath,
    /// In bytes from the start of the image.
    pub offset: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Postmarketos {
    pub branch: Branch,
    pub packages: Vec<Name>,
}

/// A path that stays below the directory it is joined to.
#[derive(Deserialize)]
#[serde(try_from = "PathBuf")]
pub struct RelativePath(pub PathBuf);

impl TryFrom<PathBuf> for RelativePath {
    type Error = String;

    fn try_from(path: PathBuf) -> Result<Self, String> {
        let mut components = path.components().peekable();
        if components.peek().is_some() && components.all(|c| matches!(c, Component::Normal(_))) {
            Ok(RelativePath(path))
        } else {
            Err(format!("{} is not a plain relative path", path.display()))
        }
    }
}

impl Board {
    pub fn load(profile: &Path) -> io::Result<Board> {
        let text = fs::read_to_string(profile)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", profile.display())))?;
        toml::from_str(&text).map_err(|e| io::Error::other(format!("{}: {e}", profile.display())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{apk::Lock, target::Target};
    use strum::VariantArray;

    #[test]
    fn committed_profiles_and_locks() {
        let boards = Path::new(env!("CARGO_MANIFEST_DIR")).join("../boards");
        for target in Target::VARIANTS {
            let profile = boards.join(format!("{}.toml", target.as_ref()));
            let board = Board::load(&profile).unwrap();
            if profile.with_extension("lock").exists() {
                Lock::load(&profile, &board).unwrap();
            }
        }
    }

    #[test]
    fn misspelt_key() {
        let profile = "arch = \"x86_64\"\nalpine = \"v3.24\"\npackages = []\npostmarketOS = {}\n";
        let err = toml::from_str::<Board>(profile).err().unwrap().to_string();
        assert!(err.contains("unknown field `postmarketOS`"), "{err}");
    }

    #[test]
    fn bad_paths() {
        for bad in ["", "/boot/x", "../x", "a/../../x", "./x"] {
            assert!(
                RelativePath::try_from(PathBuf::from(bad)).is_err(),
                "{bad:?}"
            );
        }
        assert!(RelativePath::try_from(PathBuf::from("dtbs/a/b.dtb")).is_ok());
    }
}
