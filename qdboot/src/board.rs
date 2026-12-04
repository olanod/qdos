//! Board profiles, `boards/<name>.toml`.

use crate::apk::{Branch, Name};
use serde::{Deserialize, de::IgnoredAny};
use std::{
    fmt, fs, io,
    ops::Deref,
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
    /// The cargo package of the user process, packed at `/user`.
    #[serde(default, rename = "user")]
    _user: IgnoredAny,
    /// The companion MCU's serial device: the image gets the companion process,
    /// which the daemon starts on it.
    pub companion: Option<Companion>,
    /// The firmware the image carries for the companion MCU, which the daemon has
    /// it flashed with. Without it the MCU is never flashed.
    pub companion_firmware: Option<CompanionFirmware>,
    pub arch: Name,
    /// The Alpine release branch the packages come from.
    pub alpine: Branch,
    pub packages: Vec<Name>,
    /// The kernel modules the daemon loads, in this order after what they depend
    /// on. Required with `boot`: no others are packed.
    pub modules: Option<Vec<Module>>,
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
    /// Its path in the kernel package's `boot/`; it becomes the slot's `dtb`.
    pub dtb: Option<RelativePath>,
    pub cmdline: String,
    /// In 512-byte sectors.
    pub first_partition: u64,
    pub firmware: Option<Firmware>,
    /// Copied next to the image and kept out of the initrd: the U-Boot that
    /// `just bootchain` starts the image with.
    pub bootloader: Option<PackageFile>,
}

/// One file of an Alpine package.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageFile {
    pub package: Name,
    /// Its path in the package.
    pub file: RelativePath,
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

/// A tty's name, or a USB device's `vendor:product`.
#[derive(Deserialize)]
#[serde(try_from = "String")]
pub struct Companion(companion::Device);

impl TryFrom<String> for Companion {
    type Error = String;

    fn try_from(device: String) -> Result<Self, String> {
        device.parse().map(Companion)
    }
}

impl fmt::Display for Companion {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The companion MCU's firmware: the `just firmware` binary whose merged image the
/// image carries, and the MCU's flash size.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompanionFirmware {
    /// Read by the justfile, which builds it.
    #[serde(rename = "bin")]
    _bin: IgnoredAny,
    pub flash_mib: FlashMib,
}

/// A flash size in MiB, up to the 16 the ESP32-S3 maps.
#[derive(Clone, Copy, Deserialize)]
#[serde(try_from = "u32")]
pub struct FlashMib(u32);

impl TryFrom<u32> for FlashMib {
    type Error = String;

    fn try_from(mib: u32) -> Result<Self, String> {
        match mib {
            1..=16 => Ok(FlashMib(mib)),
            _ => Err(format!("a flash of {mib} MiB: from 1 to 16")),
        }
    }
}

impl FlashMib {
    pub fn bytes(self) -> u32 {
        self.0 << 20
    }
}

/// A kernel module name, with `-` read as `_` as the kernel does.
#[derive(Deserialize)]
#[serde(try_from = "String")]
pub struct Module(String);

impl TryFrom<String> for Module {
    type Error = String;

    fn try_from(name: String) -> Result<Self, String> {
        let allowed = |b: u8| b.is_ascii_alphanumeric() || b"_-".contains(&b);
        if !name.is_empty() && name.bytes().all(allowed) {
            Ok(Module(name.replace('-', "_")))
        } else {
            Err(format!("{name:?} is not a module name"))
        }
    }
}

impl Deref for Module {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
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
        let board: Board = toml::from_str(&text)
            .map_err(|e| io::Error::other(format!("{}: {e}", profile.display())))?;
        if board.companion_firmware.is_some() && board.companion.is_none() {
            return Err(io::Error::other(format!(
                "{}: `companion_firmware` without a `companion` to flash it into",
                profile.display()
            )));
        }
        if board.boot.is_some() && board.modules.is_none() {
            return Err(io::Error::other(format!(
                "{}: no `modules`; a board with [boot] must list the kernel modules it loads",
                profile.display()
            )));
        }
        Ok(board)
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
    fn companion_devices() {
        let profile = |device: &str| format!("arch = \"x86_64\"\nalpine = \"v3.24\"\npackages = []\ncompanion = \"{device}\"\n");
        for good in ["hvc0", "303a:1001"] {
            let board = toml::from_str::<Board>(&profile(good)).unwrap();
            assert_eq!(board.companion.unwrap().to_string(), good);
        }
        let err = toml::from_str::<Board>(&profile("../sda")).err().unwrap().to_string();
        assert!(err.contains("is neither a tty's name nor a USB vendor:product"), "{err}");
    }

    #[test]
    fn companion_firmware() {
        let profile = |rest: &str| format!("arch = \"x86_64\"\nalpine = \"v3.24\"\npackages = []\n{rest}\n");
        let t4s3 = "companion = \"303a:1001\"\ncompanion_firmware = { bin = \"t4-s3\", flash_mib = 16 }";
        let board = toml::from_str::<Board>(&profile(t4s3)).unwrap();
        assert_eq!(board.companion_firmware.unwrap().flash_mib.bytes(), 16 << 20);
        for (bad, expected) in [
            ("companion_firmware = { bin = \"t4-s3\", flash_mib = 32 }", "a flash of 32 MiB: from 1 to 16"),
            ("companion_firmware = { bin = \"t4-s3\", flash_mib = 0 }", "a flash of 0 MiB: from 1 to 16"),
            ("companion_firmware = { flash_mib = 16 }", "missing field `bin`"),
            ("companion_firmware = { bin = \"t4-s3\" }", "missing field `flash_mib`"),
        ] {
            let err = toml::from_str::<Board>(&profile(bad)).err().unwrap().to_string();
            assert!(err.contains(expected), "{bad}: {err}");
        }
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/test-qdboot");
        fs::create_dir_all(&dir).unwrap();
        let alone = dir.join("firmware-alone.toml");
        fs::write(&alone, profile("companion_firmware = { bin = \"t4-s3\", flash_mib = 16 }")).unwrap();
        let err = Board::load(&alone).err().unwrap().to_string();
        assert!(err.contains("without a `companion`"), "{err}");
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

    #[test]
    fn module_names() {
        for bad in ["", "virtio gpu", "../btrfs", "kernel/btrfs", "btrfs.ko"] {
            assert!(Module::try_from(bad.to_string()).is_err(), "{bad:?}");
        }
        assert_eq!(
            &*Module::try_from("usb-storage".to_string()).unwrap(),
            "usb_storage"
        );
    }
}
