use color_eyre::{Result, eyre::eyre};
use std::{
    fs,
    path::{Path, PathBuf},
    process::exit,
    thread::spawn,
};

mod apk;
mod board;
mod deb;
pub mod image;
mod installer;
mod lock;
mod modules;
mod openpgp;
mod tui;

const USAGE: &str = "usage:
  qdboot --board <profile> [--out <dir>] [--user <path>] [--companion <path>] [--companion-firmware <image>]
         [--bundle-pub <file>] [--bundle-key <file> --bundle-version <n>] <init>
  qdboot lock --board <profile>
  qdboot keygen <path>    (writes <path>.key and <path>.pub)
  qdboot [--user <path>] [--companion <path>] [--companion-firmware <image>] <init>
         (interactive)";

fn main() -> Result<()> {
    color_eyre::install()?;
    let mut args = pico_args::Arguments::from_env();

    let profile: Option<PathBuf> = args.opt_value_from_str("--board")?;
    let out_dir: PathBuf = args.opt_value_from_str("--out")?.unwrap_or_else(|| "out".into());
    let user: Option<PathBuf> = args.opt_value_from_str("--user")?;
    let companion: Option<PathBuf> = args.opt_value_from_str("--companion")?;
    let companion_firmware: Option<PathBuf> = args.opt_value_from_str("--companion-firmware")?;
    let signing = signing(&mut args)?;
    let bundle_pub = bundle_pub(&mut args)?;

    match (&args.finish()[..], profile) {
        ([command], Some(profile)) if command == "lock" => lock(&profile),
        ([command, path], None) if command == "keygen" => keygen(Path::new(path)),
        ([init_path], Some(profile)) => {
            let companion = installer::Companion { program: companion, firmware: companion_firmware };
            let build = installer::Build { init: init_path.into(), user, companion, bundle_pub, signing };
            build.install(&profile, &out_dir, &mut |_| Ok(()))
        }
        ([init_path], None) if signing.is_none() && bundle_pub.is_none() => {
            let companion = installer::Companion { program: companion, firmware: companion_firmware };
            run_interactive(init_path.into(), user, companion)
        }
        _ => Err(eyre!(USAGE)),
    }
}

/// `--bundle-key <file>` and `--bundle-version <n>`, which go together. The file holds
/// the 128 raw bytes of an SLH-DSA-SHA2-256s secret key, as `keygen` writes it.
fn signing(args: &mut pico_args::Arguments) -> Result<Option<installer::Signing>> {
    let key: Option<PathBuf> = args.opt_value_from_str("--bundle-key")?;
    let version: Option<u64> = args.opt_value_from_str("--bundle-version")?;
    let (key, version) = match (key, version) {
        (None, None) => return Ok(None),
        (Some(key), Some(version)) => (key, version),
        _ => return Err(eyre!("--bundle-key and --bundle-version go together")),
    };
    let bytes = fs::read(&key).map_err(|e| eyre!("{}: {e}", key.display()))?;
    let secret = bundle::secret_key(&bytes).ok_or_else(|| match bytes.len() {
        bundle::SECRET_KEY => eyre!("{}: not a bundle key, its public half is not its seeds'", key.display()),
        n => eyre!("{}: a bundle key is {} raw bytes, this file has {n}", key.display(), bundle::SECRET_KEY),
    })?;
    Ok(Some(installer::Signing { key: secret, version }))
}

/// `--bundle-pub <file>`: the 64 raw bytes of the SLH-DSA-SHA2-256s public key the
/// image's updater takes bundles signed with.
fn bundle_pub(args: &mut pico_args::Arguments) -> Result<Option<[u8; bundle::PUBLIC_KEY]>> {
    let Some(path) = args.opt_value_from_str::<_, PathBuf>("--bundle-pub")? else {
        return Ok(None);
    };
    let bytes = fs::read(&path).map_err(|e| eyre!("{}: {e}", path.display()))?;
    let key = bytes.try_into().map_err(|bytes: Vec<u8>| {
        eyre!("{}: a bundle public key is {} raw bytes, this file has {}", path.display(), bundle::PUBLIC_KEY, bytes.len())
    })?;
    Ok(Some(key))
}

/// Writes a new key pair for signing bundles: `<path>.key`, the secret key, readable
/// by its owner only and never overwritten, then `<path>.pub`, the public key, which
/// is replaced so that the two always belong together.
fn keygen(path: &Path) -> Result<()> {
    use bundle::Keypair;
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let with = |extension: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(extension);
        PathBuf::from(name)
    };
    let (secret, public) = (with(".key"), with(".pub"));
    let mut seeds = [0; bundle::SEEDS];
    getrandom::fill(&mut seeds).map_err(|e| eyre!("no randomness for a key: {e}"))?;
    let key = bundle::key_pair(&seeds);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&secret)
        .map_err(|e| eyre!("{}: {e}", secret.display()))?;
    file.write_all(&key.to_bytes())?;
    file.sync_all()?;
    fs::write(&public, key.verifying_key().to_bytes())?;
    println!("{}: written, keep it out of git\n{}: written", secret.display(), public.display());
    Ok(())
}

/// Resolves the board's packages in the signed index and writes its lock file.
fn lock(profile: &Path) -> Result<()> {
    let board = board::Board::load(profile)?;
    let path = profile.with_extension("lock");
    let old = fs::read_to_string(&path).ok();
    let lock = lock::Mirror::default().lock(&board)?;
    let text = lock.to_toml();
    if old.as_deref() == Some(&text) {
        println!("{}: unchanged", path.display());
        return Ok(());
    }
    let old = old.and_then(|old| toml::from_str(&old).ok());
    for change in lock.changes(old.as_ref()) {
        println!("  {change}");
    }
    lock::store(&path, text.as_bytes())?;
    println!("{}: written", path.display());
    Ok(())
}

fn run_interactive(
    init_path: PathBuf,
    user: Option<PathBuf>,
    companion: installer::Companion,
) -> Result<()> {
    use tui::Field;
    let build = installer::Build { init: init_path, user, companion, bundle_pub: None, signing: None };
    let (tx, updates) = std::sync::mpsc::channel();

    let (mut app, start) = tui::App::new(updates);
    let _ = spawn(move || {
        let config = start.recv().expect("UI start");
        let profile = Path::new("boards").join(format!("{}.toml", config[&Field::Target]));
        build.install(&profile, Path::new(&config[&Field::OutDir]), &mut |u| Ok(drop(tx.send(u)))).expect("ok")
    });

    let code = match ratatui::run(|terminal| app.run(terminal))? {
        tui::ExitStatus::Cancelled => 130,
        tui::ExitStatus::Done => 0,
    };
    exit(code)
}

/// The boards the interactive installer offers, by profile name in `boards/`.
mod target {
    use strum::{AsRefStr, VariantArray};

    #[derive(Default, Clone, Copy, VariantArray, AsRefStr)]
    pub enum Target {
        #[default]
        #[strum(serialize = "container")]
        Container,
        #[strum(serialize = "qemu-aarch64")]
        QemuAarch64,
        #[strum(serialize = "qemu-x86")]
        QemuX86,
        #[strum(serialize = "rpi-zero2w")]
        RpiZero2W,
        #[strum(serialize = "librem5")]
        Librem5,
        #[strum(serialize = "a7z")]
        A7z,
    }
}

/// Images as `just firmware` writes them, with their identities.
#[cfg(test)]
#[path = "../../support/esprom/tests/common/image.rs"]
mod esp_image;

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    /// The firmware is packed where the daemon reads it, with the flash's size, and
    /// only if the daemon would flash it.
    #[test]
    fn a_companion_firmware_is_packed_once_checked() {
        let (image, _) = esp_image::image(1, 100);
        let path = key_file("qdboot-test-firmware", &image);
        let mib = |n| board::FlashMib::try_from(n).unwrap();
        let [(firmware, bytes), (flash, size)] = installer::companion_firmware(&path, mib(16)).unwrap();
        assert_eq!((Path::new("/").join(firmware), bytes), (PathBuf::from(companion::FIRMWARE), image.clone()));
        assert_eq!((Path::new("/").join(flash), size), (PathBuf::from(companion::FLASH_SIZE), b"16777216\n".to_vec()));

        let mut broken = image.clone();
        *broken.last_mut().unwrap() ^= 1;
        let (large, _) = esp_image::image(1, 1 << 20);
        let refusals = [
            (broken, 16, "the app's appended hash does not match it"),
            (vec![], 16, "an empty region"),
            (large, 1, "a region past the end of the flash"),
            (vec![0; companion::IMAGE_MAX + 1], 16, "4194305 bytes, over 4194304"),
        ];
        for (image, n, expected) in refusals {
            let path = key_file("qdboot-test-firmware-refused", &image);
            let error = installer::companion_firmware(&path, mib(n)).err().unwrap().to_string();
            assert!(error.ends_with(&format!("not an MCU firmware the daemon flashes: {expected}")), "{error}");
        }
    }

    /// The slot's `dtb` goes through the board's `dtb_remove`, and is taken as it is
    /// without one.
    #[test]
    fn the_slot_device_tree_goes_through_dtb_remove() {
        let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/qdboot-test-slot");
        fs::create_dir_all(&out).unwrap();
        for (name, bytes) in [("vmlinuz", &b"kernel"[..]), ("initrd.cpio", b"initrd"), ("a.dtb", b"not a tree")] {
            fs::write(out.join(name), bytes).unwrap();
        }
        let slot = |remove: &str| {
            let profile = format!(
                "arch = \"x86_64\"\n[boot]\nimage = \"a.img\"\nkernel = \"vmlinuz\"\ncmdline = \"\"\nfirst_partition = 2048\n\
                 dtb = \"usr/a.dtb\"\ndtb_remove = [{remove}]\n"
            );
            let board: board::Board = toml::from_str(&profile).unwrap();
            installer::slot(&out, &board, board.boot.as_ref().unwrap()).map(drop)
        };
        slot("").unwrap();
        let err = slot("\"/soc/mmc/uhs\"").unwrap_err().to_string();
        assert!(err.starts_with("a.dtb: not a flattened device tree: "), "{err}");
    }

    fn parse(args: &[&str]) -> Result<Option<installer::Signing>> {
        signing(&mut pico_args::Arguments::from_vec(args.iter().map(OsString::from).collect()))
    }

    fn key_file(name: &str, bytes: &[u8]) -> PathBuf {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target").join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn no_bundle_options_no_bundle() {
        assert!(parse(&["--board", "b.toml", "init"]).unwrap().is_none());
    }

    /// A secret key, as `keygen` writes one.
    fn secret() -> Vec<u8> {
        bundle::key_pair(&[7; bundle::SEEDS]).to_bytes().to_vec()
    }

    #[test]
    fn a_key_and_a_version() {
        let key = key_file("qdboot-test-key", &secret());
        let signing = parse(&["--bundle-key", key.to_str().unwrap(), "--bundle-version", "42"]).unwrap().unwrap();
        assert_eq!(signing.version, 42);
        assert_eq!(signing.key.to_bytes()[..], secret());
    }

    #[test]
    fn one_without_the_other_is_an_error() {
        let key = key_file("qdboot-test-key-alone", &secret());
        for args in [&["--bundle-key", key.to_str().unwrap()][..], &["--bundle-version", "1"]] {
            let error = parse(args).err().unwrap().to_string();
            assert_eq!(error, "--bundle-key and --bundle-version go together");
        }
    }

    /// The pair signs and checks a bundle, and the secret half is its owner's alone.
    #[test]
    fn keygen_writes_a_pair_and_never_overwrites_the_secret() {
        use std::os::unix::fs::PermissionsExt;
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/qdboot-keygen");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dev");
        keygen(&path).unwrap();
        let (secret, public) = (fs::read(dir.join("dev.key")).unwrap(), fs::read(dir.join("dev.pub")).unwrap());
        assert_eq!((secret.len(), public.len()), (bundle::SECRET_KEY, bundle::PUBLIC_KEY));
        let mut signed = vec![];
        bundle::write(&mut signed, "b", 1, &[1; bundle::BLOCK as usize], &bundle::secret_key(&secret).unwrap()).unwrap();
        let key = bundle::VerifyingKey::try_from(&public[..]).unwrap();
        let accept = bundle::Accept { key: &key, board: "b" };
        bundle::read_header(&mut &signed[..], &accept).unwrap();
        assert_eq!(fs::metadata(dir.join("dev.key")).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(keygen(&path).is_err());
        assert_eq!(fs::read(dir.join("dev.key")).unwrap(), secret, "the secret was overwritten");
        assert_eq!(fs::read(dir.join("dev.pub")).unwrap(), public);
    }

    #[test]
    fn a_public_key_is_64_bytes() {
        let parse = |bytes: &[u8]| {
            let path = key_file("qdboot-test-pub", bytes);
            bundle_pub(&mut pico_args::Arguments::from_vec(vec!["--bundle-pub".into(), path.into()]))
        };
        let public: [u8; bundle::PUBLIC_KEY] = secret()[bundle::SECRET_KEY - bundle::PUBLIC_KEY..].try_into().unwrap();
        assert_eq!(parse(&public).unwrap(), Some(public));
        let error = parse(&public[..63]).err().unwrap().to_string();
        assert!(error.ends_with(": a bundle public key is 64 raw bytes, this file has 63"), "{error}");
        assert!(parse(&[public, public].concat()).is_err());
        // An Ed25519 public key, as the image took before.
        assert!(parse(&[7; 32]).is_err());
    }

    #[test]
    fn a_bad_key_file_is_a_clear_error() {
        let refused = |name, bytes: &[u8]| {
            let path = key_file(name, bytes);
            let error = parse(&["--bundle-key", path.to_str().unwrap(), "--bundle-version", "1"]).err().unwrap();
            error.to_string().strip_prefix(&format!("{}: ", path.display())).unwrap().to_owned()
        };
        let in_hex = secret().iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(refused("qdboot-test-key-hex", in_hex.as_bytes()), "a bundle key is 128 raw bytes, this file has 256");
        // An Ed25519 seed, as qdboot took before.
        assert_eq!(refused("qdboot-test-key-ed25519", &[7; 32]), "a bundle key is 128 raw bytes, this file has 32");
        let mut other_public = secret();
        other_public[bundle::SECRET_KEY - 1] ^= 1;
        let error = refused("qdboot-test-key-other-public", &other_public);
        assert_eq!(error, "not a bundle key, its public half is not its seeds'");
        let error = parse(&["--bundle-key", "/nonexistent/key", "--bundle-version", "1"]).err().unwrap();
        assert!(error.to_string().starts_with("/nonexistent/key: "), "{error}");
        let key = key_file("qdboot-test-key-version", &secret());
        assert!(parse(&["--bundle-key", key.to_str().unwrap(), "--bundle-version", "-1"]).is_err());
    }
}
