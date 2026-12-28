use color_eyre::{Result, eyre::eyre};
use std::{
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

mod apk;
mod board;
mod card;
mod deb;
mod distro;
pub mod image;
mod installer;
mod licences;
mod lock;
mod models;
mod modules;
mod openpgp;
mod tui;

const USAGE: &str = "usage, from the repository's root:
  qdboot                  pick a board and pack its image, guided
  qdboot build --board <profile> --distro <profile> [--out <dir>] [--cargo-profile <name>]
               [--bundle-pub <file>] [--bundle-key <file> --bundle-version <n>]
                          pack what `just binaries <board> <cargo profile> <distro>` built
  qdboot write [--empty] <image> [<disk>]
                          write an image to a card, such as sdb, and read it back: a card
                          laid out as the image is keeps its `data`, unless told --empty.
                          It shows what is on the card, and asks first
  qdboot lock --board <profile>
  qdboot sysroot --board <profile>
                          unpack the board's Alpine packages into target/sysroot/<board>,
                          to link an app against their musl, and print its path
  qdboot fetch <list> <folder>
                          put the files that a list pins (voice/models.toml is one)
                          into the folder, unless they are there
  qdboot keygen <path>    write a bundle key pair: <path>.key and <path>.pub";

fn main() -> Result<ExitCode> {
    color_eyre::install()?;
    let mut args = pico_args::Arguments::from_env();
    if args.contains(["-h", "--help"]) {
        println!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    }
    match args.subcommand()?.as_deref() {
        None => {
            finish(args)?;
            return tui::run();
        }
        Some("build") => {
            let board: PathBuf = args.value_from_str("--board")?;
            let distro: PathBuf = args.value_from_str("--distro")?;
            let out: PathBuf = args.opt_value_from_str("--out")?.unwrap_or_else(|| "out".into());
            let cargo_profile = args.opt_value_from_str("--cargo-profile")?.unwrap_or_else(|| "release".into());
            let bundle_pub: Option<PathBuf> = args.opt_value_from_str("--bundle-pub")?;
            let bundle_pub = bundle_pub.map(|path| installer::bundle_pub(&path)).transpose()?;
            let signing = signing(&mut args)?;
            finish(args)?;
            let build = installer::Build { cargo_profile, bundle_pub, signing, say: |line| println!("{line}") };
            build.install(&board, &distro, &out, &mut |_| Ok(()))?;
            println!("{} with {}: packed into {}", board.display(), distro.display(), out.display());
        }
        Some("write") => {
            let empty = args.contains("--empty");
            let image: PathBuf = args.free_from_str()?;
            let disk: Option<String> = args.opt_free_from_str()?;
            finish(args)?;
            if !card::run(&image, disk.as_deref(), empty)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Some("lock") => {
            let profile: PathBuf = args.value_from_str("--board")?;
            finish(args)?;
            lock(&profile)?;
        }
        Some("sysroot") => {
            let profile: PathBuf = args.value_from_str("--board")?;
            finish(args)?;
            println!("{}", installer::sysroot(&profile)?.display());
        }
        Some("fetch") => {
            let (list, folder): (PathBuf, PathBuf) = (args.free_from_str()?, args.free_from_str()?);
            finish(args)?;
            fetch(&list, &folder)?;
        }
        Some("keygen") => {
            let path: PathBuf = args.free_from_str()?;
            finish(args)?;
            keygen(&path)?;
        }
        Some(other) => return Err(eyre!("{other}: no such command\n{USAGE}")),
    }
    Ok(ExitCode::SUCCESS)
}

/// Fails if anything is left of the command line.
fn finish(args: pico_args::Arguments) -> Result<()> {
    let rest = args.finish();
    match rest.is_empty() {
        true => Ok(()),
        false => Err(eyre!("{}: not understood\n{USAGE}", rest.join(" ".as_ref()).display())),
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

/// Puts the files that `list` pins into `folder`.
fn fetch(list: &Path, folder: &Path) -> Result<()> {
    let mirror = lock::Mirror::telling(&|line| println!("{line}"));
    for file in models::List::load(list)?.files {
        mirror.place(&file.url, file.size, &file.sha256, &folder.join(&file.path.0))?;
    }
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

/// Images as `just firmware` writes them, with their identities.
#[cfg(test)]
#[path = "../../support/esprom/tests/common/image.rs"]
mod esp_image;

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsString, io::Read};
    use structured_zstd::decoding::StreamingDecoder;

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

    /// The slot's `dtb` is the package's, which `install` put in the output directory,
    /// or the board's own file; either must be a whole flattened device tree.
    #[test]
    fn the_slot_takes_the_device_tree_of_the_package_or_the_board() {
        let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/qdboot-test-slot");
        fs::create_dir_all(&out).unwrap();
        let tree = b"\xd0\x0d\xfe\xed\0\0\0\x0ctree";
        let files: [(&str, &[u8]); 6] = [
            ("vmlinuz", b"kernel"),
            ("initrd.cpio", b"initrd"),
            ("a.dtb", tree),
            ("long.dtb", &[&tree[..], b"!"].concat()),
            ("not.dtb", b"\xd0\x0d\xfe\xee\0\0\0\x0ctree"),
            ("short.dtb", b"\xd0\x0d\xfe\xed\0\0"),
        ];
        for (name, bytes) in files {
            fs::write(out.join(name), bytes).unwrap();
        }
        let slot = |dtb: &str| {
            let profile = format!(
                "arch = \"x86_64\"\n[boot]\nimage = \"a.img\"\nkernel = \"vmlinuz\"\ncmdline = \"\"\nfirst_partition = 2048\n{dtb}\n"
            );
            let board: board::Board = toml::from_str(&profile).unwrap();
            installer::slot(&out, &board, board.boot.as_ref().unwrap()).map(drop)
        };
        slot("dtb = \"usr/a.dtb\"").unwrap();
        slot(&format!("dtb_file = \"{}\"", out.join("a.dtb").display())).unwrap();
        for (file, expected) in [
            ("b.dtb", "b.dtb: No such file or directory (os error 2)"),
            ("long.dtb", "long.dtb: the device tree says it is 12 bytes, the file has 13"),
            ("not.dtb", "not.dtb: not a flattened device tree"),
            ("short.dtb", "short.dtb: not a flattened device tree"),
        ] {
            let err = slot(&format!("dtb_file = \"{}\"", out.join(file).display())).unwrap_err().to_string();
            assert!(err.ends_with(&format!("qdboot-test-slot/{expected}")), "{err}");
        }
    }

    /// A slot has its initrd in zstd, and its kernel as it is, or in gzip if the board says so.
    #[test]
    fn a_slot_has_its_initrd_compressed_and_its_kernel_if_the_board_says_so() {
        let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/qdboot-test-compressed");
        fs::create_dir_all(&out).unwrap();
        let (kernel, initrd) = (b"kernel ".repeat(3000), b"initrd ".repeat(3000));
        fs::write(out.join("vmlinuz"), &kernel).unwrap();
        fs::write(out.join("initrd.cpio"), &initrd).unwrap();
        for (more, compressed) in [("", false), ("compressed_kernel = true", true)] {
            let profile = format!(
                "arch = \"x86_64\"\n[boot]\nimage = \"a.img\"\nkernel = \"vmlinuz\"\ncmdline = \"\"\nfirst_partition = 2048\n{more}\n"
            );
            let board: board::Board = toml::from_str(&profile).unwrap();
            let slot = installer::slot(&out, &board, board.boot.as_ref().unwrap()).unwrap().payload().unwrap();
            let file = |magic: &[u8]| &slot[slot.windows(magic.len()).position(|bytes| bytes == magic).unwrap()..];
            // Zeros follow each file in the slot: no more is read than was compressed.
            let (mut image, mut cpio) = (vec![0; kernel.len()], vec![0; initrd.len()]);
            if compressed {
                flate2::read::GzDecoder::new(file(b"\x1f\x8b\x08")).read_exact(&mut image).unwrap();
            } else {
                image.copy_from_slice(&file(b"kernel ")[..kernel.len()]);
            }
            StreamingDecoder::new(file(b"\x28\xb5\x2f\xfd")).read_exact(&mut cpio).unwrap();
            assert!(image == kernel && cpio == initrd, "{more:?}");
        }
    }

    fn parse(args: &[&str]) -> Result<Option<installer::Signing>> {
        signing(&mut pico_args::Arguments::from_vec(args.iter().map(OsString::from).collect()))
    }

    fn key_file(name: &str, bytes: &[u8]) -> PathBuf {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target").join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    /// A secret key, as `keygen` writes one.
    fn secret() -> Vec<u8> {
        bundle::key_pair(&[7; bundle::SEEDS]).to_bytes().to_vec()
    }

    /// A bundle is signed with a key and a version, given together or not at all.
    #[test]
    fn a_key_and_a_version_go_together() {
        assert!(parse(&["--board", "b.toml"]).unwrap().is_none());
        let key = key_file("qdboot-test-key", &secret());
        let signing = parse(&["--bundle-key", key.to_str().unwrap(), "--bundle-version", "42"]).unwrap().unwrap();
        assert_eq!((signing.version, &signing.key.to_bytes()[..]), (42, &secret()[..]));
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
            installer::bundle_pub(&path)
        };
        let public: [u8; bundle::PUBLIC_KEY] = secret()[bundle::SECRET_KEY - bundle::PUBLIC_KEY..].try_into().unwrap();
        assert_eq!(parse(&public).unwrap(), public);
        let error = parse(&public[..63]).err().unwrap().to_string();
        assert!(error.ends_with(": a bundle public key is 64 raw bytes, this file has 63"), "{error}");
        assert!(parse(&[public, public].concat()).is_err());
        // An Ed25519 public key, as the image took before.
        assert!(parse(&[7; 32]).is_err());
    }

    #[test]
    fn a_bad_key_file_is_a_clear_error() {
        let in_hex = secret().iter().map(|b| format!("{b:02x}")).collect::<String>();
        let mut other_public = secret();
        other_public[bundle::SECRET_KEY - 1] ^= 1;
        for (bytes, expected) in [
            (in_hex.as_bytes(), "a bundle key is 128 raw bytes, this file has 256"),
            // An Ed25519 seed, as qdboot took before.
            (&[7; 32], "a bundle key is 128 raw bytes, this file has 32"),
            (&other_public, "not a bundle key, its public half is not its seeds'"),
        ] {
            let path = key_file("qdboot-test-key-refused", bytes);
            let error = parse(&["--bundle-key", path.to_str().unwrap(), "--bundle-version", "1"]).err().unwrap();
            assert_eq!(error.to_string(), format!("{}: {expected}", path.display()));
        }
        let error = parse(&["--bundle-key", "/nonexistent/key", "--bundle-version", "1"]).err().unwrap();
        assert!(error.to_string().starts_with("/nonexistent/key: "), "{error}");
        let key = key_file("qdboot-test-key-version", &secret());
        assert!(parse(&["--bundle-key", key.to_str().unwrap(), "--bundle-version", "-1"]).is_err());
    }
}
