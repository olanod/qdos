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
mod modules;
mod openpgp;
mod tui;

const USAGE: &str = "usage:
  qdboot --board <profile> [--out <dir>] [--user <path>] [--companion <path>] [--companion-firmware <image>]
         [--bundle-pub <file>] [--bundle-key <file> --bundle-version <n>] [--bin <path>]... [--dir <src>:<dest>]... <init>
  qdboot lock --board <profile>
  qdboot keygen <path>    (writes <path>.key and <path>.pub)
  qdboot --patch <initrd.cpio> --board <profile> [--bin <path>]... [--dir <src>:<dest>]...
  qdboot [--user <path>] [--companion <path>] [--companion-firmware <image>] [--bin <path>]... [--dir <src>:<dest>]... <init>
         (interactive)";

fn main() -> Result<()> {
    color_eyre::install()?;
    let mut args = pico_args::Arguments::from_env();

    let profile: Option<PathBuf> = args.opt_value_from_str("--board")?;
    let out_dir: PathBuf = args.opt_value_from_str("--out")?.unwrap_or_else(|| "out".into());
    let patch_path: Option<PathBuf> = args.opt_value_from_str("--patch")?;
    let user: Option<PathBuf> = args.opt_value_from_str("--user")?;
    let companion: Option<PathBuf> = args.opt_value_from_str("--companion")?;
    let companion_firmware: Option<PathBuf> = args.opt_value_from_str("--companion-firmware")?;
    let signing = signing(&mut args)?;
    let bundle_pub = bundle_pub(&mut args)?;
    let extra_bins: Vec<PathBuf> = args
        .values_from_str("--bin")
        .unwrap_or_default();
    let extra_dirs: Vec<String> = args
        .values_from_str("--dir")
        .unwrap_or_default();

    match (&args.finish()[..], profile, patch_path) {
        ([command], Some(profile), None) if command == "lock" => lock(&profile),
        ([command, path], None, None) if command == "keygen" => keygen(Path::new(path)),
        ([], Some(profile), Some(cpio_path))
            if user.is_none()
                && companion.is_none()
                && companion_firmware.is_none()
                && signing.is_none()
                && bundle_pub.is_none() =>
        {
            let board = board::Board::load(&profile)?;
            installer::patch_initrd(&cpio_path, extra_bins, extra_dirs)?;
            // After patching the cpio, rewrite the slots of the image next to it.
            match (cpio_path.parent(), &board.boot) {
                (Some(out_dir), Some(boot)) => {
                    let slot = installer::slot(out_dir, &board, boot)?;
                    let path = out_dir.join(&*boot.image);
                    image::write_slots(&path, boot.first_partition, &slot)?;
                    eprintln!("  updated the slots of {}", path.display());
                    Ok(())
                }
                _ => Ok(()),
            }
        }
        ([init_path], Some(profile), None) => {
            let companion = installer::Companion { program: companion, firmware: companion_firmware };
            let (qboot, _) = installer::QDboot::new(init_path.into(), user, companion, extra_bins, extra_dirs)?;
            qboot.install(&profile, &out_dir, bundle_pub, signing.as_ref())
        }
        ([init_path], None, None) if signing.is_none() && bundle_pub.is_none() => {
            let companion = installer::Companion { program: companion, firmware: companion_firmware };
            run_interactive(init_path.into(), user, companion, extra_bins, extra_dirs)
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
    let lock = apk::Mirror::default().lock(&board)?;
    let text = lock.to_toml();
    if old.as_deref() == Some(&text) {
        println!("{}: unchanged", path.display());
        return Ok(());
    }
    let old = old.and_then(|old| toml::from_str(&old).ok());
    for change in lock.changes(old.as_ref()) {
        println!("  {change}");
    }
    apk::store(&path, text.as_bytes())?;
    println!("{}: written", path.display());
    Ok(())
}

fn run_interactive(
    init_path: PathBuf,
    user: Option<PathBuf>,
    companion: installer::Companion,
    extra_bins: Vec<PathBuf>,
    extra_dirs: Vec<String>,
) -> Result<()> {
    use tui::Field;
    let (qboot, updates) = installer::QDboot::new(init_path, user, companion, extra_bins, extra_dirs)?;

    let (mut app, start) = tui::App::new(updates);
    let _ = spawn(move || {
        let config = start.recv().expect("UI start");
        let profile = Path::new("boards").join(format!("{}.toml", config[&Field::Target]));
        qboot.install(&profile, Path::new(&config[&Field::OutDir]), None, None).expect("ok")
    });

    let code = match ratatui::run(|terminal| app.run(terminal))? {
        tui::ExitStatus::Cancelled => 130,
        tui::ExitStatus::Done => 0,
    };
    exit(code)
}

pub mod installer {
    use color_eyre::{Result, eyre::eyre};
    use cpio::{
        NewcBuilder,
        newc::{ModeFileType, trailer},
    };
    use std::{
        collections::HashSet,
        fs::{self, File},
        io::{self, BufWriter, Read, Write},
        iter::successors,
        os::unix::fs::MetadataExt,
        path::{Path, PathBuf},
        sync::mpsc::{self, Receiver, Sender},
    };

    use crate::{
        apk::{self, Lock, Mirror},
        board::{Board, Boot, FlashMib, PackageFile},
        image::{self, SlotImage},
        modules::{self, Pack, Selection},
    };

    /// The kernel arguments a boot without `boot.scr` needs, for `just run` and the
    /// smoke tests.
    const DIRECT_CMDLINE: &str = "direct.cmdline";
    /// The board's name, in the image.
    const BOARD_FILE: &str = "etc/qdos/board";
    /// The public key of the bundles the image takes, in the image.
    const BUNDLE_PUB_FILE: &str = "etc/qdos/bundle.pub";
    /// The board's companion MCU device, in an image with a companion.
    const COMPANION_FILE: &str = "etc/qdos/companion";

    /// The companion process, and the MCU firmware the image carries for it to
    /// flash, each if the board names one.
    pub struct Companion {
        pub program: Option<PathBuf>,
        pub firmware: Option<PathBuf>,
    }

    /// The files of the MCU firmware the image carries: the merged image at `path`,
    /// and the flash size. Refused unless the daemon would flash it: an image no
    /// larger than the companion takes, that fits the flash, with an identity.
    pub fn companion_firmware(path: &Path, flash: FlashMib) -> Result<[(PathBuf, Vec<u8>); 2]> {
        let image = fs::read(path).map_err(|e| eyre!("{}: {e}", path.display()))?;
        let refused = |e: &dyn std::fmt::Display| eyre!("{}: not an MCU firmware the daemon flashes: {e}", path.display());
        if image.len() > companion::IMAGE_MAX {
            return Err(refused(&format_args!("{} bytes, over {}", image.len(), companion::IMAGE_MAX)));
        }
        esprom::check(flash.bytes(), &[esprom::Region { offset: 0, data: &image }]).map_err(|e| refused(&e))?;
        esprom::identity(&image).map_err(|e| refused(&e))?;
        let file = |path: &str| PathBuf::from(path.trim_start_matches('/'));
        let size = format!("{}\n", flash.bytes()).into_bytes();
        Ok([(file(companion::FIRMWARE), image), (file(companion::FLASH_SIZE), size)])
    }

    /// The slot image, from the files `install` put in `out_dir`.
    pub fn slot(out_dir: &Path, board: &Board, boot: &Boot) -> Result<SlotImage> {
        let read = |path: &Path| fs::read(out_dir.join(path)).map_err(|e| eyre!("{}: {e}", path.display()));
        let kernel = read(Path::new(&*boot.kernel))?;
        // U-Boot reads the slots of arm64 boards only; QEMU starts the x86 kernel itself.
        let kernel = match &*board.arch {
            "aarch64" => image::kernel::arm64_image(&kernel).map_err(|e| eyre!("{}: {e}", boot.kernel))?,
            _ => kernel,
        };
        let initrd = read(Path::new("initrd.cpio"))?;
        // Read by the boot script with `env import -t`.
        let cmdline = format!("bootargs={}\n", boot.cmdline);
        // The package's, less the properties the board removes, if any.
        let dtb = match boot.dtb_output() {
            Some(path) => {
                let mut dtb = read(path)?;
                if !boot.dtb_remove.is_empty() {
                    image::fdt::remove_properties(&mut dtb, &boot.dtb_remove).map_err(|e| eyre!("{}: {e}", path.display()))?;
                }
                Some(dtb)
            }
            None => None,
        };
        let mut files = vec![("Image", &kernel[..]), ("initrd", &initrd[..]), ("cmdline", cmdline.as_bytes())];
        files.extend(dtb.as_deref().map(|dtb| ("dtb", dtb)));
        Ok(SlotImage::new(&files)?)
    }

    /// How to sign the update bundle written next to the image.
    pub struct Signing {
        pub key: bundle::SigningKey,
        pub version: u64,
    }

    pub struct QDboot {
        init_binary: PathBuf,
        user: Option<PathBuf>,
        companion: Companion,
        extra_bins: Vec<PathBuf>,
        extra_dirs: Vec<(PathBuf, PathBuf)>,
        updater: Sender<Update>,
    }

    impl QDboot {
        pub fn new(
            init_binary: PathBuf,
            user: Option<PathBuf>,
            companion: Companion,
            extra_bins: Vec<PathBuf>,
            extra_dirs: Vec<String>,
        ) -> io::Result<(Self, Receiver<Update>)> {
            let (tx, rx) = mpsc::channel();
            let extra_dirs = extra_dirs
                .into_iter()
                .map(|s| {
                    let (src, dest) = s.split_once(':').expect("--dir requires src:dest format");
                    (PathBuf::from(src), PathBuf::from(dest))
                })
                .collect();
            Ok((
                Self {
                    init_binary,
                    user,
                    companion,
                    extra_bins,
                    extra_dirs,
                    updater: tx,
                },
                rx,
            ))
        }

        /// Packs the board of `profile` into `out_dir`, with `bundle_pub` as the key the
        /// updater takes bundles signed with, and with `signing` the update bundle of its
        /// slot next to the image.
        pub fn install(
            self,
            profile: &Path,
            out_dir: &Path,
            bundle_pub: Option<[u8; bundle::PUBLIC_KEY]>,
            signing: Option<&Signing>,
        ) -> Result<()> {
            let board = Board::load(profile)?;
            // The device names itself as its profile is named.
            let name = profile.file_stem().and_then(|s| s.to_str());
            let name = name.ok_or_else(|| eyre!("{}: no board name", profile.display()))?;
            let lock = Lock::load(profile, &board)?;
            if out_dir.exists() {
                fs::remove_dir_all(out_dir)?;
            }
            fs::create_dir(out_dir)?;
            let container = board.boot.is_none();
            let mcu = match (&board.companion, &self.companion.program) {
                (Some(device), Some(_)) => Some(device.to_string()),
                (None, None) => None,
                (Some(_), None) => return Err(eyre!("{}: names a companion, and no --companion", profile.display())),
                (None, Some(_)) => return Err(eyre!("--companion: {} names no companion", profile.display())),
            };
            let firmware = match (&board.companion_firmware, &self.companion.firmware) {
                (Some(firmware), Some(path)) => Some(companion_firmware(path, firmware.flash_mib)?),
                (None, None) => None,
                (Some(_), None) => {
                    return Err(eyre!("{}: names a companion firmware, and no --companion-firmware", profile.display()));
                }
                (None, Some(_)) => {
                    return Err(eyre!("--companion-firmware: {} names no companion firmware", profile.display()));
                }
            };

            let mut archive = match container {
                true => None,
                false => Some((BufWriter::new(File::create(out_dir.join("initrd.cpio"))?), 0u32, HashSet::new())),
            };
            // The daemon at /init, the user process, if any, at /user and the companion,
            // if any, at /companion: copied to the directory or added to the archive.
            let programs = [
                Some(("init", &self.init_binary)),
                self.user.as_ref().map(|user| ("user", user)),
                self.companion.program.as_ref().map(|companion| ("companion", companion)),
            ];
            for (name, path) in programs.into_iter().flatten() {
                match &mut archive {
                    Some((out, ino, _)) => {
                        let mut file = File::open(path)?;
                        let size = file.metadata()?.size();
                        Self::save_file_to_archive(out, Path::new(name), ino, 0o100755, &mut file, size)?;
                    }
                    None => {
                        fs::copy(path, out_dir.join(name))?;
                    }
                }
                let _ = self.updater.send(Update::File(name.into()));
            }

            // What the updater checks a bundle against: the board it names and the key
            // that signed it. Without the key, the image takes no update. And the
            // device the companion is started on.
            let identity = [
                (BOARD_FILE, Some(name.as_bytes())),
                (BUNDLE_PUB_FILE, bundle_pub.as_ref().map(|k| &k[..])),
                (COMPANION_FILE, mcu.as_ref().map(String::as_bytes)),
            ];
            for (path, bytes) in identity {
                if let Some(bytes) = bytes {
                    Self::put(&mut archive, out_dir, Path::new(path), 0o100644, bytes)?;
                    let _ = self.updater.send(Update::File(path.into()));
                }
            }
            // The MCU firmware the daemon has the companion flash, and its flash size.
            for (path, bytes) in firmware.into_iter().flatten() {
                Self::put(&mut archive, out_dir, &path, 0o100644, &bytes)?;
                let _ = self.updater.send(Update::File(path));
            }

            // Install extra binaries at /bin/<name>
            for bin_path in &self.extra_bins {
                let name = bin_path
                    .file_name()
                    .expect("extra bin must have a filename");
                let archive_path = Path::new("bin").join(name);
                if let Some((ref mut out, ref mut ino, ref mut parents)) = archive {
                    let mut file = File::open(bin_path)?;
                    let size = file.metadata()?.size();
                    Self::create_parent_dirs(out, &archive_path, ino, 0o40755, parents)?;
                    Self::save_file_to_archive(out, &archive_path, ino, 0o100755, &mut file, size)?;
                } else {
                    let dest = out_dir.join(&archive_path);
                    if let Some(parent) = dest.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::copy(bin_path, &dest)?;
                }
                let _ = self.updater.send(Update::File(archive_path));
            }

            // Install extra directories recursively
            for (src, dest) in &self.extra_dirs {
                for entry in walkdir::WalkDir::new(src) {
                    let entry = entry?;
                    let rel = entry.path().strip_prefix(src).unwrap();
                    let archive_path = dest.join(rel);
                    if entry.file_type().is_dir() {
                        if let Some((ref mut out, ref mut ino, ref mut parents)) = archive {
                            Self::create_parent_dirs(out, &archive_path.join("_"), ino, 0o40755, parents)?;
                        } else {
                            fs::create_dir_all(out_dir.join(&archive_path))?;
                        }
                    } else if entry.file_type().is_file() {
                        let mut file = File::open(entry.path())?;
                        let size = entry.metadata()?.len();
                        if let Some((ref mut out, ref mut ino, ref mut parents)) = archive {
                            Self::create_parent_dirs(out, &archive_path, ino, 0o40755, parents)?;
                            Self::save_file_to_archive(out, &archive_path, ino, 0o100644, &mut file, size)?;
                        } else {
                            Self::copy_to_dir(out_dir, &archive_path, &mut file)?;
                        }
                        let _ = self.updater.send(Update::File(archive_path));
                    }
                }
            }

            // Process packages
            let mirror = Mirror::default();
            // The module names in load order, one per line.
            let mut order = None::<String>;
            // An Alpine package is packed whole; of a Debian one, only what the image is
            // made of.
            let debian = board.debian.iter().flat_map(|d| &d.packages).map(|p| (p, true));
            for (pkg, only_named) in board.packages.iter().map(|p| (p, false)).chain(debian) {
                let package = mirror.package(&lock, pkg)?;
                let selection = match &board.modules {
                    Some(wanted) => {
                        Selection::of(&package, wanted).map_err(|e| eyre!("{pkg}: {e}"))?
                    }
                    None => None,
                };
                let mut stored = HashSet::new();
                package.process_entries(|path, entry| {
                    if let Some(fname) = path.file_name()
                        && fname.to_str().unwrap().starts_with('.')
                    {
                        let _ = self.updater.send(Update::Ignored(path));
                        return Ok(());
                    }
                    let pack = selection.as_ref().map_or(Pack::File, |s| s.pack(&path));
                    let output = board.boot.as_ref().and_then(|b| b.output(&path));
                    match (entry, pack) {
                        (_, Pack::Skip) => {}
                        (apk::Entry::File(file), Pack::Module(name)) => {
                            let ko = modules::unpack(&path, file)?;
                            let path = PathBuf::from(format!("lib/modules/{name}.ko"));
                            Self::put(&mut archive, out_dir, &path, 0o100644, &ko)?;
                            stored.insert(name);
                            let _ = self.updater.send(Update::File(path));
                        }
                        (apk::Entry::File(mut file), _) if let Some(output) = output => {
                            Self::copy_to_dir(out_dir, &output, &mut file)?;
                            let _ = self.updater.send(Update::BootFile(output));
                        }
                        (_, _) if only_named => {
                            let _ = self.updater.send(Update::Ignored(path));
                        }
                        (apk::Entry::File(mut file), _) => {
                            let mode = file.header().mode()?;
                            let size = file.size();
                            if let Some((ref mut out, ref mut ino, ref mut parents)) = archive {
                                if let Ok(boot_file) = path.strip_prefix("boot/") {
                                    Self::copy_to_dir(out_dir, boot_file, &mut file)?;
                                    let _ = self.updater.send(Update::BootFile(boot_file.into()));
                                } else {
                                    Self::create_parent_dirs(out, &path, ino, 0o40755, parents)?;
                                    Self::save_file_to_archive(out, &path, ino, mode, &mut file, size)?;
                                    let _ = self.updater.send(Update::File(path));
                                }
                            } else {
                                Self::copy_to_dir(out_dir, &path, &mut file)?;
                                let _ = self.updater.send(Update::File(path));
                            }
                        }
                        (apk::Entry::Symlink { target }, _) => {
                            if let Some((ref mut out, ref mut ino, ref mut parents)) = archive {
                                Self::create_parent_dirs(out, &path, ino, 0o40755, parents)?;
                                Self::save_symlink_to_archive(out, &path, &target, ino)?;
                                let _ = self.updater.send(Update::File(path));
                            } else {
                                let dest = out_dir.join(&path);
                                if let Some(parent) = dest.parent() {
                                    fs::create_dir_all(parent)?;
                                }
                                std::os::unix::fs::symlink(&target, &dest)?;
                                let _ = self.updater.send(Update::File(path));
                            }
                        }
                    }
                    Ok(())
                })?;
                if let Some(selection) = &selection {
                    let missing: Vec<_> = selection.names().filter(|m| !stored.contains(m)).collect();
                    if !missing.is_empty() {
                        return Err(eyre!("{pkg}: modules.dep names files it lacks: {}", missing.join(", ")));
                    }
                    let names = order.get_or_insert_default();
                    names.extend(selection.names().flat_map(|m| [m, "\n"]));
                }
            }
            match (&board.modules, order) {
                (Some(_), None) => {
                    let profile = profile.display();
                    return Err(eyre!("{profile}: lists modules, but no package has a modules.dep"));
                }
                (_, Some(order)) => {
                    Self::put(&mut archive, out_dir, Path::new("lib/modules/order"), 0o100644, order.as_bytes())?;
                }
                (None, None) => {}
            }

            // Fetch postmarketOS packages (e.g. u-boot firmware)
            for pkg in board.postmarketos.iter().flat_map(|p| &p.packages) {
                let package = mirror.package(&lock, pkg)?;
                package.process_entries(|path, entry| {
                    if let apk::Entry::File(mut file) = entry {
                        // Extract firmware files directly to out_dir
                        Self::copy_to_dir(out_dir, &path, &mut file)?;
                        let _ = self.updater.send(Update::File(path));
                    }
                    Ok(())
                })?;
            }

            if let Some(bootloader) = board.boot.as_ref().and_then(|b| b.bootloader.as_ref()) {
                let PackageFile { package, file } = bootloader;
                let name = Path::new(file.0.file_name().expect("a relative path has a file name"));
                let mut found = false;
                mirror.package(&lock, package)?.process_entries(|path, entry| {
                    if let apk::Entry::File(mut data) = entry
                        && path == file.0
                    {
                        Self::copy_to_dir(out_dir, name, &mut data)?;
                        found = true;
                    }
                    Ok(())
                })?;
                if !found {
                    return Err(eyre!("{package} has no {}", file.0.display()));
                }
                let _ = self.updater.send(Update::BootFile(name.into()));
            }

            if let Some((out, _, _)) = archive {
                trailer(out)?;
            }

            if let Some(boot) = &board.boot {
                let _ = self.updater.send(Update::File((&*boot.image).into()));
                let firmware = boot.firmware.as_ref().map(|f| {
                    fs::read(out_dir.join(&f.file.0)).map(|data| (data, f.offset))
                });
                let firmware = firmware.transpose()?;
                let path = out_dir.join(&*boot.image);
                let slot = slot(out_dir, &board, boot)?;
                let mut files = vec![("boot.scr", image::boot_scr(boot.before_booti.as_deref()))];
                // A profile with `uboot_env` and no `firmware` is refused.
                if let (Some(env), Some(f), Some((blob, _))) = (&boot.uboot_env, &boot.firmware, &firmware) {
                    let env = image::uboot_env::build(blob, env).map_err(|e| eyre!("{}: {e}", f.file.0.display()))?;
                    files.push(("uboot.env", env));
                }
                let root = image::create(&path, boot.first_partition, &slot, firmware, &files)?;
                // What the boot script adds and QEMU's direct kernel boot does not.
                fs::write(out_dir.join(DIRECT_CMDLINE), format!("qd.root={root}\n"))?;
                let _ = self.updater.send(Update::File(DIRECT_CMDLINE.into()));

                if let Some(Signing { key, version }) = signing {
                    let file = Path::new(&*boot.image).with_extension("bundle");
                    let mut out = BufWriter::new(File::create(out_dir.join(&file))?);
                    bundle::write(&mut out, name, *version, &slot.payload()?, key)?;
                    out.flush()?;
                    let _ = self.updater.send(Update::File(file));
                }
            }

            Ok(())
        }

        fn save_symlink_to_archive(
            output: &mut impl Write,
            path: &Path,
            target: &Path,
            ino: &mut u32,
        ) -> Result<(), io::Error> {
            let target_bytes = target.to_string_lossy();
            let builder = NewcBuilder::new(&path.to_string_lossy())
                .ino(*ino)
                .uid(0)
                .gid(0)
                .mode(0o120777)
                .set_mode_file_type(ModeFileType::Symlink);
            *ino += 1;

            let mut writer = builder.write(output, target_bytes.len() as u32);
            writer.write_all(target_bytes.as_bytes())?;
            writer.finish()?;
            Ok(())
        }

        fn save_file_to_archive(
            output: &mut impl Write,
            path: &Path,
            ino: &mut u32,
            mode: u32,
            file: &mut impl Read,
            size: u64,
        ) -> Result<(), io::Error> {
            let builder = NewcBuilder::new(&path.to_string_lossy())
                .ino(*ino)
                .uid(0)
                .gid(0)
                .mode(mode)
                .set_mode_file_type(ModeFileType::Regular);
            *ino += 1;

            let mut writer = builder.write(output, size as u32);
            io::copy(file, &mut writer)?;
            writer.finish()?;
            Ok(())
        }

        /// Writes `bytes` at `path` in the archive, or in `out_dir` without one.
        fn put(
            archive: &mut Option<(BufWriter<File>, u32, HashSet<PathBuf>)>,
            out_dir: &Path,
            path: &Path,
            mode: u32,
            mut bytes: &[u8],
        ) -> Result<(), io::Error> {
            match archive {
                Some((out, ino, parents)) => {
                    Self::create_parent_dirs(out, path, ino, 0o40755, parents)?;
                    let size = bytes.len() as u64;
                    Self::save_file_to_archive(out, path, ino, mode, &mut bytes, size)
                }
                None => Self::copy_to_dir(out_dir, path, &mut bytes),
            }
        }

        fn copy_to_dir(
            dest_dir: &Path,
            path: &Path,
            file: &mut impl Read,
        ) -> Result<(), io::Error> {
            let dest = dest_dir.join(path);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out = BufWriter::new(File::create(dest)?);
            io::copy(file, &mut out)?;
            Ok(())
        }

        fn create_parent_dirs(
            output: &mut impl Write,
            path: &Path,
            ino: &mut u32,
            mode: u32,
            created_dirs: &mut HashSet<PathBuf>,
        ) -> Result<(), io::Error> {
            let dirs_to_create = successors(path.parent(), |p| p.parent())
                .take_while(|p| !p.as_os_str().is_empty())
                .take_while(|p| created_dirs.insert(p.to_path_buf()))
                .collect::<Vec<_>>();

            for dir in dirs_to_create.iter().rev() {
                let writer = NewcBuilder::new(&dir.to_string_lossy())
                    .ino(*ino)
                    .uid(0)
                    .gid(0)
                    .mode(mode)
                    .set_mode_file_type(ModeFileType::Directory)
                    .write(&mut *output, 0);
                *ino += 1;
                writer.finish()?;
            }
            Ok(())
        }
    }

    pub enum Update {
        BootFile(PathBuf),
        File(PathBuf),
        Ignored(PathBuf),
    }

    /// Append updated binaries/dirs to an existing initrd cpio.
    /// The kernel uses the last entry for duplicate paths.
    pub fn patch_initrd(
        cpio_path: &Path,
        extra_bins: Vec<PathBuf>,
        extra_dirs: Vec<String>,
    ) -> Result<()> {
        let extra_dirs: Vec<(PathBuf, PathBuf)> = extra_dirs
            .into_iter()
            .map(|s| {
                let (src, dest) = s.split_once(':').expect("--dir requires src:dest format");
                (PathBuf::from(src), PathBuf::from(dest))
            })
            .collect();

        // Read existing archive, strip its trailer (last 124+ bytes = TRAILER!!! entry)
        let existing = fs::read(cpio_path)?;
        let trailer_marker = b"TRAILER!!!";
        let trailer_pos = existing
            .windows(trailer_marker.len())
            .rposition(|w| w == trailer_marker)
            .expect("no TRAILER found in existing cpio");
        // The newc header is 110 bytes before the name field; search backwards for "070701"
        let header_pos = existing[..trailer_pos]
            .windows(6)
            .rposition(|w| w == b"070701")
            .expect("no newc header for trailer");

        let mut out = BufWriter::new(File::create(cpio_path)?);
        out.write_all(&existing[..header_pos])?;

        let mut ino = 10000u32; // high base to avoid collisions
        let mut parents = HashSet::new();

        for bin_path in &extra_bins {
            let name = bin_path.file_name().expect("bin must have filename");
            let archive_path = Path::new("bin").join(name);
            let mut file = File::open(bin_path)?;
            let size = file.metadata()?.size();
            QDboot::create_parent_dirs(&mut out, &archive_path, &mut ino, 0o40755, &mut parents)?;
            QDboot::save_file_to_archive(&mut out, &archive_path, &mut ino, 0o100755, &mut file, size)?;
            eprintln!("  patched {}", archive_path.display());
        }

        for (src, dest) in &extra_dirs {
            for entry in walkdir::WalkDir::new(src) {
                let entry = entry?;
                let rel = entry.path().strip_prefix(src).unwrap();
                let archive_path = dest.join(rel);
                if entry.file_type().is_dir() {
                    QDboot::create_parent_dirs(&mut out, &archive_path.join("_"), &mut ino, 0o40755, &mut parents)?;
                } else if entry.file_type().is_file() {
                    let mut file = File::open(entry.path())?;
                    let size = entry.metadata()?.len();
                    QDboot::create_parent_dirs(&mut out, &archive_path, &mut ino, 0o40755, &mut parents)?;
                    QDboot::save_file_to_archive(&mut out, &archive_path, &mut ino, 0o100644, &mut file, size)?;
                }
            }
            eprintln!("  patched {}/", dest.display());
        }

        trailer(out)?;
        eprintln!("initrd patched: {}", cpio_path.display());
        Ok(())
    }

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
        let accept = bundle::Accept { key: &key, board: "b", versions: bundle::Versions::Any };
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
