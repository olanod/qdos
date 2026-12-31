//! Board profiles, `boards/<name>.toml`: what the hardware needs.

use crate::{
    apk::{Branch, Name, Url, sha256_hex},
    openpgp,
};
use serde::{
    Deserialize, Deserializer,
    de::{self, IgnoredAny},
};
use std::{
    collections::BTreeMap,
    fmt, fs, io,
    ops::Deref,
    path::{Component, Path, PathBuf},
};

/// A board profile. A key it does not know is an error, so a misspelt one is not
/// silently left out of the image.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Board {
    /// The Rust target the daemon and the processes the image carries are built for,
    /// by `just binaries`, and so where qdboot finds them.
    pub rust_target: Option<Name>,
    /// The daemon's features, read by the justfile.
    #[serde(default, rename = "features")]
    _features: IgnoredAny,
    /// The companion MCU's serial device: the image gets the companion process,
    /// which the daemon starts on it.
    pub companion: Option<Companion>,
    /// The firmware the image carries for the companion MCU, which the daemon has
    /// it flashed with. Without it the MCU is never flashed.
    pub companion_firmware: Option<CompanionFirmware>,
    /// It has Wi-Fi: the image gets the process that reads what access points send, and
    /// without it the daemon leaves the wireless interfaces alone.
    #[serde(default)]
    pub wifi: bool,
    pub arch: Name,
    /// The Alpine release branch `packages` come from.
    pub alpine: Option<Branch>,
    /// Alpine packages: all their files are packed but for the modules not selected.
    #[serde(default)]
    pub packages: Vec<Name>,
    /// Alpine packages that apps linked against Alpine's musl link and load, musl
    /// itself among them: packed, their `lib/` and `usr/lib/` alone, only for a distro
    /// with such an app.
    #[serde(default)]
    pub libraries: Vec<Name>,
    /// The kernel modules the daemon loads, in this order after what they depend
    /// on. Required with `boot`: no others are packed.
    pub modules: Option<Vec<Module>>,
    /// None for the container, which is packed as a directory instead of an image.
    pub boot: Option<Boot>,
    pub postmarketos: Option<Postmarketos>,
    pub debian: Option<Debian>,
    /// Tarballs, each taken as a Debian package is.
    #[serde(default, rename = "tarball")]
    pub tarballs: Vec<Tarball>,
    /// Files the initrd carries as they are.
    #[serde(default, rename = "file")]
    pub files: Vec<File>,
    /// Modules packed from a file instead of the kernel package's, by name: each one
    /// of `modules`.
    #[serde(default, rename = "module_file", deserialize_with = "module_files")]
    pub module_files: BTreeMap<Module, BuiltFile>,
    /// Modules packed from a file that the kernel's package hasn't, by name: each one of
    /// `modules`.
    #[serde(default, rename = "extra_module", deserialize_with = "module_files")]
    pub extra_modules: BTreeMap<Module, BuiltFile>,
    /// Files packed in place of those the `libraries` have at these paths.
    #[serde(default, rename = "library_file")]
    pub library_files: BTreeMap<RelativePath, BuiltFile>,
}

/// A file that a justfile recipe builds apart, pinned by its hash: `just binaries` runs
/// the recipe when the file is missing.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuiltFile {
    /// Relative to the profile's directory.
    pub file: PathBuf,
    pub sha256: Sha256,
    pub recipe: String,
}

impl BuiltFile {
    /// The file, once checked against its pin.
    pub fn read(&self) -> io::Result<Vec<u8>> {
        self.sha256.read(&self.file).map_err(|e| {
            let (file, recipe) = (self.file.display(), &self.recipe);
            io::Error::other(match e.kind() {
                io::ErrorKind::NotFound => format!("{file}: {e}; `just {recipe}` builds it"),
                _ => format!("{file}: {e}; rebuild it with `just {recipe}`, or update the pin if the recipe or its inputs changed"),
            })
        })
    }
}

/// The `module_file` or the `extra_module` table, whose names are module names: two that
/// the kernel reads as one are an error.
fn module_files<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<Module, BuiltFile>, D::Error> {
    let mut files = BTreeMap::new();
    for (name, file) in BTreeMap::<String, BuiltFile>::deserialize(deserializer)? {
        let module = Module::try_from(name).map_err(de::Error::custom)?;
        if files.contains_key(&module) {
            return Err(de::Error::custom(format!("two module files for {}", &*module)));
        }
        files.insert(module, file);
    }
    Ok(files)
}

/// A gzip tar at `url` whose files are below one top directory, such as a kernel
/// release's `Image` and `lib/modules/`. It is taken as a Debian package is, as if
/// its top directory were its root: only what the image is made of is packed, the
/// kernel, the device tree and the selected modules.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tarball {
    pub url: Url,
    /// In bytes.
    pub size: u64,
    pub sha256: Sha256,
}

/// The file at `url`, at `path` in the initrd, or in the folder of `qdboot fetch`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    pub url: Url,
    /// In bytes.
    pub size: u64,
    pub sha256: Sha256,
    pub path: RelativePath,
}

/// A SHA-256 in lower-case hex that a file is pinned by.
#[derive(Clone, Deserialize)]
#[serde(try_from = "String")]
pub struct Sha256(String);

impl Sha256 {
    /// Fails unless `bytes` hash to it.
    pub fn check(&self, bytes: &[u8]) -> io::Result<()> {
        match sha256_hex(bytes) {
            actual if actual == self.0 => Ok(()),
            actual => Err(io::Error::other(format!("SHA-256 is {actual}, the pin says {}", self.0))),
        }
    }

    /// The file at `path`, if it hashes to it.
    pub fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let bytes = fs::read(path)?;
        self.check(&bytes).map(|()| bytes)
    }
}

impl TryFrom<String> for Sha256 {
    type Error = String;

    fn try_from(hex: String) -> Result<Self, String> {
        match hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            true => Ok(Sha256(hex)),
            false => Err(format!("{hex:?} is not a SHA-256 in lower-case hex")),
        }
    }
}

impl Deref for Sha256 {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Boot {
    /// The image's file name in the output directory.
    pub image: Name,
    /// The kernel's file name in the package's `boot/`, or at a tarball's root.
    pub kernel: Name,
    /// A kernel packed in place of that one, uncompressed and of the same release, so that the
    /// package's modules load in it. That is only checked if the board loads one of them.
    pub kernel_file: Option<BuiltFile>,
    /// Its path in the kernel package; it becomes the slot's `dtb` as it is.
    pub dtb: Option<RelativePath>,
    /// Or a device tree beside the profile, relative to its directory, taken as it is.
    pub dtb_file: Option<PathBuf>,
    pub cmdline: String,
    /// Whether the slot's kernel is compressed too, as its initrd always is: fewer bytes to read at
    /// the start. The board's U-Boot must have `kernel_comp_addr_r` and `kernel_comp_size` in its
    /// environment, the room where `booti` unpacks a kernel.
    #[serde(default)]
    pub compressed_kernel: bool,
    /// In 512-byte sectors.
    pub first_partition: u64,
    pub firmware: Option<Firmware>,
    /// A line of U-Boot commands for a faster read, which `boot.scr` runs before it reads the slots. If
    /// the first slot fails, `<devtype> dev` undoes it, and that slot is tried once more.
    pub after_dev: Option<UbootCommand>,
    /// A line of U-Boot commands that `boot.scr` runs just before `booti`, when the slot's device
    /// tree is at `fdt_addr_r`.
    pub before_booti: Option<UbootCommand>,
    /// `uboot.env` in the boot partition, made from the default environment in `firmware`.
    pub uboot_env: Option<UbootEnv>,
    pub known_memory: Option<KnownMemory>,
    /// Copied next to the image and kept out of the initrd: the U-Boot that
    /// `just bootchain` starts the image with.
    pub bootloader: Option<PackageFile>,
}

impl Boot {
    /// Where the package file at `path` goes in the output directory if the image is
    /// made of it: the kernel and the device tree by file name, the firmware blob at
    /// its own path.
    pub fn output(&self, path: &Path) -> Option<PathBuf> {
        let kernel = path.strip_prefix("boot").unwrap_or(path) == Path::new(&*self.kernel);
        if kernel || self.dtb.as_ref().is_some_and(|dtb| dtb.0 == path) {
            path.file_name().map(PathBuf::from)
        } else if self.firmware.as_ref().is_some_and(|f| f.file.0 == path) {
            Some(path.into())
        } else {
            None
        }
    }

    /// The device tree's path in the output directory.
    pub fn dtb_output(&self) -> Option<&Path> {
        self.dtb.as_ref().and_then(|dtb| dtb.0.file_name()).map(Path::new)
    }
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

/// U-Boot's environment file: its default environment with some variables changed or
/// left out, each of which the default must have.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UbootEnv {
    /// In bytes, the 4-byte CRC included: U-Boot's `ENV_SIZE`.
    pub size: usize,
    /// Variables given another value.
    #[serde(default)]
    pub set: BTreeMap<String, String>,
    /// Variables left out.
    #[serde(default)]
    pub remove: Vec<String>,
}

/// What to change in `firmware` so that its first stage takes the memory's size as given: tested with this
/// one size and this one firmware. Only a distro with `memory_gib` has it changed.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KnownMemory {
    pub gib: u32,
    /// Of the whole firmware file, before the change.
    pub sha256: Sha256,
    /// Offsets in that file, and the new byte at each.
    pub bytes: Vec<(usize, u8)>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Postmarketos {
    pub branch: Branch,
    pub packages: Vec<Name>,
}

/// A Debian repository and the packages taken from it. Of a package only the files
/// the image is made of are packed: the kernel, the device tree, the firmware blob and
/// the selected modules.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Debian {
    /// The repository's root, which holds `dists/` and `pool/`.
    pub url: Url,
    pub suite: Name,
    pub component: Name,
    /// Debian's name for the architecture, such as `arm64`.
    pub arch: Name,
    /// The keys `InRelease` may be signed by, any one of them.
    pub keys: Vec<PinnedKey>,
    pub packages: Vec<Name>,
}

/// An OpenPGP key file, pinned by its hash and the key's fingerprint.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedKey {
    /// Relative to the profile's directory.
    pub file: PathBuf,
    /// Of the file.
    pub sha256: Sha256,
    /// In upper-case hex without spaces.
    pub fingerprint: String,
}

impl Debian {
    /// The pinned keys, each read and checked against its pins.
    pub fn keys(&self) -> io::Result<Vec<openpgp::Key>> {
        if self.keys.is_empty() {
            return Err(io::Error::other("no keys pinned for the Debian repository"));
        }
        let keys = self.keys.iter().map(|pin| {
            let at = |e: &dyn fmt::Display| io::Error::other(format!("{}: {e}", pin.file.display()));
            let bytes = pin.sha256.read(&pin.file).map_err(|e| at(&e))?;
            let key = openpgp::Key::parse(&bytes).map_err(|e| at(&e))?;
            if key.fingerprint() != pin.fingerprint {
                return Err(at(&format_args!("the key is {}, the profile pins {}", key.fingerprint(), pin.fingerprint)));
            }
            Ok(key)
        });
        keys.collect()
    }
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
    /// The firmware's binary, which `just binaries` builds.
    pub bin: Name,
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
#[derive(Deserialize, PartialEq, Eq, PartialOrd, Ord)]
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

/// A line of U-Boot commands, such as `mmc dev 1` or `if …; then …; fi`, that the boot script holds
/// between quotes: only letters, digits, spaces and `_.*=;`, so nothing in it is quoted or expanded.
#[derive(Deserialize)]
#[serde(try_from = "String")]
pub struct UbootCommand(String);

impl TryFrom<String> for UbootCommand {
    type Error = String;

    fn try_from(command: String) -> Result<Self, String> {
        let allowed = |b: u8| b.is_ascii_alphanumeric() || b" _.*=;".contains(&b);
        if !command.trim().is_empty() && command.bytes().all(allowed) {
            Ok(UbootCommand(command))
        } else {
            Err(format!("{command:?} is not a plain line of U-Boot commands"))
        }
    }
}

impl Deref for UbootCommand {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

/// A path that stays below the directory it is joined to.
#[derive(Deserialize, PartialEq, Eq, PartialOrd, Ord)]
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

/// The names of the profiles in `dir`, sorted.
pub fn names(dir: &Path) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", dir.display())))? {
        let path = entry?.path();
        if let (Some("toml"), Some(name)) = (path.extension().and_then(|e| e.to_str()), path.file_stem().and_then(|s| s.to_str())) {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

impl Board {
    pub fn load(profile: &Path) -> io::Result<Board> {
        let text = fs::read_to_string(profile)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", profile.display())))?;
        let mut board: Board = toml::from_str(&text)
            .map_err(|e| io::Error::other(format!("{}: {e}", profile.display())))?;
        let dir = profile.parent().unwrap_or(Path::new("."));
        for key in board.debian.iter_mut().flat_map(|d| &mut d.keys) {
            key.file = dir.join(&key.file);
        }
        for dtb in board.boot.iter_mut().flat_map(|b| &mut b.dtb_file) {
            *dtb = dir.join(&*dtb);
        }
        let kernel = board.boot.iter_mut().flat_map(|b| &mut b.kernel_file);
        let modules = board.module_files.values_mut().chain(board.extra_modules.values_mut());
        for built in kernel.chain(modules).chain(board.library_files.values_mut()) {
            built.file = normal(&dir.join(&built.file));
        }
        if board.boot.as_ref().is_some_and(|b| b.dtb.is_some() && b.dtb_file.is_some()) {
            return Err(io::Error::other(format!("{}: both a `dtb` and a `dtb_file`", profile.display())));
        }
        let alpine = board.boot.iter().flat_map(|b| &b.bootloader).next().is_some()
            || !board.packages.is_empty()
            || !board.libraries.is_empty();
        if alpine && board.alpine.is_none() {
            return Err(io::Error::other(format!(
                "{}: Alpine packages without an `alpine` release to take them from",
                profile.display()
            )));
        }
        if board.companion_firmware.is_some() && board.companion.is_none() {
            return Err(io::Error::other(format!(
                "{}: `companion_firmware` without a `companion` to flash it into",
                profile.display()
            )));
        }
        if board.boot.as_ref().is_some_and(|b| b.firmware.is_none() && b.uboot_env.is_some()) {
            return Err(io::Error::other(format!(
                "{}: `uboot_env` without a `firmware` to take the default environment from",
                profile.display()
            )));
        }
        if board.boot.is_some() && board.modules.is_none() {
            return Err(io::Error::other(format!(
                "{}: no `modules`; a board with [boot] must list the kernel modules it loads",
                profile.display()
            )));
        }
        let loads = |name: &Module| board.modules.iter().flatten().any(|m| m == name);
        if let Some(name) = board.module_files.keys().chain(board.extra_modules.keys()).find(|name| !loads(name)) {
            return Err(io::Error::other(format!(
                "{}: a module file for {}, which `modules` does not list",
                profile.display(),
                &**name
            )));
        }
        if let Some(name) = board.module_files.keys().find(|name| board.extra_modules.contains_key(name)) {
            return Err(io::Error::other(format!(
                "{}: {} is both a `module_file` and an `extra_module`",
                profile.display(),
                &**name
            )));
        }
        Ok(board)
    }
}

/// `path` without its `.` parts, and each `..` that follows a name taken out with the
/// name: `boards/../target/m.ko` is `target/m.ko`.
fn normal(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if matches!(normal.components().next_back(), Some(Component::Normal(_))) => {
                normal.pop();
            }
            part => normal.push(part),
        }
    }
    normal
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lock::Lock;

    const X86: &str = "arch = \"x86_64\"\nalpine = \"v3.24\"\npackages = []\n";
    const BOOT: &str = "arch = \"aarch64\"\nmodules = []\n[boot]\nimage = \"a.img\"\nkernel = \"k\"\ncmdline = \"\"\nfirst_partition = 32768\n";
    const UBOOT_ENV: &str = "[boot.uboot_env]\nsize = 0x10000\nset = { bootdelay = \"0\" }\nremove = [\"preboot\"]\n";
    const FIRMWARE: &str = "companion_firmware = { bin = \"t4-s3\", flash_mib = 16 }\n";
    const SHA256: &str = "0f053622851562dfa9b4ea7fe5f68264962943f882222299cfdbe497aaf1edb9";

    /// A `[[tarball]]` pinned by `sha256`, with `rest`.
    fn tarball(sha256: &str, rest: &str) -> String {
        format!("[[tarball]]\nurl = \"https://files.example/k.tar.gz\"\nsize = 1\nsha256 = \"{sha256}\"\n{rest}\n")
    }

    /// A board that loads usb-storage.
    const LOADS: &str = "arch = \"aarch64\"\nmodules = [\"usb-storage\"]\n";

    /// A `[module_file.<name>]` at `file`.
    fn module_file(name: &str, file: &str) -> String {
        format!("[module_file.\"{name}\"]\nfile = \"{file}\"\nsha256 = \"{SHA256}\"\nrecipe = \"u_ko\"\n")
    }

    /// `text` loaded as the profile `name` in `target/test-qdboot`.
    fn load(name: &str, text: &str) -> io::Result<Board> {
        let profile = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../target/test-qdboot/{name}.toml"));
        fs::create_dir_all(profile.parent().unwrap()).unwrap();
        fs::write(&profile, text).unwrap();
        Board::load(&profile)
    }

    /// Each profile loads, its Debian keys match their pins, its device tree is there,
    /// and its lock fits it and is written back byte for byte.
    #[test]
    fn committed_profiles_and_locks() {
        let boards = Path::new(env!("CARGO_MANIFEST_DIR")).join("../boards");
        let names = names(&boards).unwrap();
        assert!(names.len() > 1 && names.is_sorted(), "{names:?}");
        for name in names {
            let profile = boards.join(format!("{name}.toml"));
            let board = Board::load(&profile).unwrap();
            if let Some(debian) = &board.debian {
                debian.keys().unwrap();
            }
            if let Some(dtb) = board.boot.as_ref().and_then(|b| b.dtb_file.as_ref()) {
                assert!(dtb.is_file(), "{}", dtb.display());
            }
            let path = profile.with_extension("lock");
            if path.exists() {
                let lock = Lock::load(&profile, &board).unwrap();
                assert_eq!(lock.to_toml(), fs::read_to_string(&path).unwrap(), "{}", path.display());
            }
        }
    }

    /// Radxa's BL31 clears a bit of the word at 0x50005120 as `sunxi_boot_arisc` runs, with
    /// all of the slot in memory: the initrd, loaded last and highest, starts above it.
    #[test]
    fn the_a7z_loads_its_initrd_above_what_its_firmware_changes() {
        let profile = Path::new(env!("CARGO_MANIFEST_DIR")).join("../boards/a7z.toml");
        let env = Board::load(&profile).unwrap().boot.unwrap().uboot_env.unwrap();
        // U-Boot reads an address as hexadecimal.
        let at = &env.set["ramdisk_addr_r"];
        let at = u64::from_str_radix(at.trim_start_matches("0x"), 16).unwrap();
        assert!(at >= 0x5000_5124, "the initrd is loaded to {at:#x}");
    }

    /// A Debian kernel package keeps its device trees under `usr/lib`, not `boot/`; a
    /// tarball has its kernel at its root.
    #[test]
    fn files_the_image_is_made_of() {
        let boot: Boot = toml::from_str(
            "image = \"a.img\"\nkernel = \"vmlinuz-6.6\"\ncmdline = \"\"\nfirst_partition = 32768\n\
             dtb = \"usr/lib/linux-image-6.6/allwinner/a7z.dtb\"\nfirmware = { file = \"usr/lib/u-boot/a7s/spl.bin\", offset = 131072 }\n",
        )
        .unwrap();
        let output = |path: &str| boot.output(Path::new(path));
        assert_eq!(output("boot/vmlinuz-6.6"), Some("vmlinuz-6.6".into()));
        assert_eq!(output("vmlinuz-6.6"), Some("vmlinuz-6.6".into()));
        assert_eq!(output("usr/lib/linux-image-6.6/allwinner/a7z.dtb"), Some("a7z.dtb".into()));
        assert_eq!(boot.dtb_output(), Some(Path::new("a7z.dtb")));
        assert_eq!(output("usr/lib/u-boot/a7s/spl.bin"), Some("usr/lib/u-boot/a7s/spl.bin".into()));
        for other in ["usr/vmlinuz-6.6", "boot/config-6.6", "boot/a7z.dtb", "usr/lib/linux-image-6.6/allwinner/a7s.dtb", "usr/lib/u-boot/a7z/spl.bin"] {
            assert_eq!(output(other), None, "{other}");
        }
    }

    #[test]
    fn debian_keys_are_pinned() {
        let key = Path::new(env!("CARGO_MANIFEST_DIR")).join("../keys/radxa-archive-2024.gpg");
        let (sha256, fingerprint) = ("da8105278c323c26cd40fcf5958331ab056f09a16194d874e23e70672ef07f05", "EF181314AFE1834694A34CC65D93177D0752732A");
        let keys = |keys: &str| {
            let text = format!(
                "arch = \"aarch64\"\n[debian]\nurl = \"https://x/y\"\nsuite = \"s\"\ncomponent = \"main\"\narch = \"arm64\"\npackages = []\nkeys = [{keys}]\n"
            );
            load("debian-keys", &text).unwrap().debian.unwrap().keys()
        };
        let pin = |file: &Path, sha256: &str, fingerprint: &str| {
            format!("{{ file = \"{}\", sha256 = \"{sha256}\", fingerprint = \"{fingerprint}\" }}", file.display())
        };
        assert_eq!(keys(&pin(&key, sha256, fingerprint)).unwrap()[0].fingerprint(), fingerprint);
        // Relative to the profile's directory.
        keys(&pin(Path::new("../../keys/radxa-archive-2024.gpg"), sha256, fingerprint)).unwrap();
        for (keys_text, expected) in [
            (pin(&key, &sha256.replace('d', "e"), fingerprint), "the pin says"),
            (pin(&key, sha256, &fingerprint.replace('E', "F")), "the key is EF181314"),
            (String::new(), "no keys pinned"),
        ] {
            let err = keys(&keys_text).err().unwrap().to_string();
            assert!(err.contains(expected), "{err}");
        }
    }

    /// A profile with a misspelt key or a bad value, or that asks for what it gives
    /// nothing for, is refused.
    #[test]
    fn a_profile_that_does_not_hold_together_is_refused() {
        for (text, expected) in [
            (format!("{X86}postmarketOS = {{}}\n"), "unknown field `postmarketOS`"),
            // A distro's.
            (format!("{X86}user = \"qdos-user-test\"\n"), "unknown field `user`"),
            ("arch = \"aarch64\"\npackages = [\"linux-virt\"]\n".into(), "without an `alpine` release"),
            ("arch = \"aarch64\"\nlibraries = [\"musl\"]\n".into(), "without an `alpine` release"),
            (format!("{BOOT}dtb = \"a.dtb\"\ndtb_file = \"b.dtb\"\n"), "both a `dtb` and a `dtb_file`"),
            (format!("{X86}{}", tarball(&SHA256.to_uppercase(), "")), "is not a SHA-256 in lower-case hex"),
            (format!("{X86}{}", tarball(&SHA256[1..], "")), "is not a SHA-256 in lower-case hex"),
            (format!("{X86}{}", tarball(SHA256, "dir = \"k\"")), "unknown field `dir`"),
            (format!("{BOOT}{UBOOT_ENV}"), "`uboot_env` without a `firmware` to take the default environment from"),
            (format!("{X86}{FIRMWARE}"), "`companion_firmware` without a `companion`"),
            (format!("{X86}companion = \"../sda\"\n"), "is neither a tty's name nor a USB vendor:product"),
            (format!("{X86}companion_firmware = {{ bin = \"t4-s3\", flash_mib = 32 }}\n"), "a flash of 32 MiB: from 1 to 16"),
            (format!("{X86}companion_firmware = {{ bin = \"t4-s3\", flash_mib = 0 }}\n"), "a flash of 0 MiB: from 1 to 16"),
            (format!("{X86}companion_firmware = {{ flash_mib = 16 }}\n"), "missing field `bin`"),
            (format!("{X86}companion_firmware = {{ bin = \"t4-s3\" }}\n"), "missing field `flash_mib`"),
            (format!("{BOOT}{}", module_file("btrfs", "b.ko")), "a module file for btrfs, which `modules` does not list"),
            (format!("{LOADS}{}{}", module_file("usb-storage", "a.ko"), module_file("usb_storage", "b.ko")), "two module files for usb_storage"),
            (
                format!("{LOADS}{0}{1}", module_file("usb-storage", "a.ko"), module_file("usb_storage", "a.ko").replace("module_file", "extra_module")),
                "usb_storage is both a `module_file` and an `extra_module`",
            ),
            (format!("{LOADS}{}", module_file("usb/storage", "a.ko")), "\"usb/storage\" is not a module name"),
        ] {
            let err = load("refused", &text).err().unwrap().to_string();
            assert!(err.contains(expected), "{expected}: {err}");
        }
    }

    #[test]
    fn a_profile_gives_its_device_tree_environment_and_companion() {
        // Beside the profile, as its keys are.
        let boot = load("dtb-file", &format!("{BOOT}dtb_file = \"a7z.dtb\"\n")).unwrap().boot.unwrap();
        assert!(boot.dtb_file.unwrap().ends_with("target/test-qdboot/a7z.dtb"));
        let firmware = "firmware = { file = \"u-boot.bin\", offset = 131072 }\n";
        let env = load("uboot-env", &format!("{BOOT}{firmware}{UBOOT_ENV}")).unwrap().boot.unwrap().uboot_env.unwrap();
        assert_eq!((env.size, env.set["bootdelay"].as_str(), env.remove), (0x10000, "0", vec!["preboot".to_string()]));
        for good in ["hvc0", "303a:1001"] {
            let board = load("companion", &format!("{X86}companion = \"{good}\"\n{FIRMWARE}")).unwrap();
            assert_eq!(board.companion.unwrap().to_string(), good);
            assert_eq!(board.companion_firmware.unwrap().flash_mib.bytes(), 16 << 20);
        }
    }

    /// A module file is named as the kernel names the module, a library file by its path in
    /// the initrd, and each, as the kernel's, is found relative to the profile, without `..`
    /// where it can.
    #[test]
    fn a_profile_names_the_files_built_apart() {
        let library = module_file("usr/lib/l.so", "../a/l.so").replace("module_file", "library_file");
        let board = load("module-file", &format!("{LOADS}{}{library}", module_file("usb-storage", "../a/u.ko"))).unwrap();
        let [(path, library)] = &board.library_files.iter().collect::<Vec<_>>()[..] else { panic!("one library file") };
        assert_eq!(path.0, Path::new("usr/lib/l.so"));
        assert!(library.file.ends_with("target/a/l.so"), "{}", library.file.display());
        let [(name, module)] = &board.module_files.iter().collect::<Vec<_>>()[..] else { panic!("one module file") };
        assert_eq!((&***name, &*module.recipe), ("usb_storage", "u_ko"));
        assert!(module.file.ends_with("target/a/u.ko"), "{}", module.file.display());
        assert!(!module.file.components().any(|c| c == Component::ParentDir), "{}", module.file.display());
        assert_eq!(normal(Path::new("../a/./b/../c")), Path::new("../a/c"));
        let kernel = module_file("", "../a/Image").replace("module_file.\"\"", "boot.kernel_file");
        let kernel = load("kernel-file", &format!("{BOOT}{kernel}")).unwrap().boot.unwrap().kernel_file.unwrap();
        assert!(kernel.file.ends_with("target/a/Image"), "{}", kernel.file.display());
    }

    /// A kernel tarball and a file the initrd carries, each pinned by URL and hash.
    #[test]
    fn a_profile_takes_files_by_url() {
        let file = format!("[[file]]\nurl = \"https://files.example/fw.bin\"\nsize = 1\nsha256 = \"{SHA256}\"\npath = \"lib/firmware/fw.bin\"\n");
        let board = load("by-url", &format!("{X86}{}{file}", tarball(SHA256, ""))).unwrap();
        let ([tarball], [file]) = (&board.tarballs[..], &board.files[..]) else { panic!("one of each") };
        assert_eq!((&*tarball.url, &*tarball.sha256), ("https://files.example/k.tar.gz", SHA256));
        assert_eq!((&*file.url, &*file.sha256, &file.path.0), ("https://files.example/fw.bin", SHA256, &PathBuf::from("lib/firmware/fw.bin")));
    }

    #[test]
    fn before_booti() {
        let boot = |rest: &str| {
            let profile = format!("image = \"a.img\"\nkernel = \"k\"\ncmdline = \"\"\nfirst_partition = 2048\n{rest}");
            toml::from_str::<Boot>(&profile).map(|b| b.before_booti.map(|c| c.to_string()))
        };
        assert_eq!(boot("").unwrap(), None);
        for good in ["sunxi_boot_arisc", "mmc dev 1", "if itest.l *0x10 == 0x1; then mw 0x10 0x2; fi"] {
            assert_eq!(boot(&format!("before_booti = \"{good}\"\n")).unwrap().as_deref(), Some(good));
        }
        for bad in ["", " ", "echo \\\"x\\\"", "echo ${x}", "a\\nreset", "echo 'x'", "a && b", "a || b", "a | b"] {
            let err = boot(&format!("before_booti = \"{bad}\"\n")).err().unwrap().to_string();
            assert!(err.contains("is not a plain line of U-Boot commands"), "{bad:?}: {err}");
        }
    }

    #[test]
    fn bad_paths_and_module_names_are_refused() {
        for bad in ["", "/boot/x", "../x", "a/../../x", "./x"] {
            assert!(RelativePath::try_from(PathBuf::from(bad)).is_err(), "{bad:?}");
        }
        assert!(RelativePath::try_from(PathBuf::from("dtbs/a/b.dtb")).is_ok());
        for bad in ["", "virtio gpu", "../btrfs", "kernel/btrfs", "btrfs.ko"] {
            assert!(Module::try_from(bad.to_string()).is_err(), "{bad:?}");
        }
        assert_eq!(&*Module::try_from("usb-storage".to_string()).unwrap(), "usb_storage");
    }
}
