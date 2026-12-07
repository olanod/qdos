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
    apk,
    lock::{ALPINE, DEBIAN, Lock, Mirror, PMOS},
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
    updater: Sender<Update>,
}

impl QDboot {
    pub fn new(
        init_binary: PathBuf,
        user: Option<PathBuf>,
        companion: Companion,
    ) -> io::Result<(Self, Receiver<Update>)> {
        let (tx, rx) = mpsc::channel();
        Ok((
            Self {
                init_binary,
                user,
                companion,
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

        // Process packages
        let mirror = Mirror::default();
        // The module names in load order, one per line.
        let mut order = None::<String>;
        // An Alpine package is packed whole; of a Debian one, only what the image is
        // made of.
        let debian = board.debian.iter().flat_map(|d| &d.packages).map(|p| (p, DEBIAN));
        for (pkg, repos) in board.packages.iter().map(|p| (p, ALPINE)).chain(debian) {
            let package = mirror.package(&lock, pkg, repos)?;
            let selection = match &board.modules {
                Some(wanted) => {
                    Selection::of(&package, wanted).map_err(|e| eyre!("{pkg}: {e}"))?
                }
                None => None,
            };
            let mut stored = HashSet::new();
            package.process_entries(|path, entry| {
                if let Some(fname) = path.file_name()
                    && fname.as_encoded_bytes().starts_with(b".")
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
                    (_, _) if repos == DEBIAN => {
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
            let package = mirror.package(&lock, pkg, PMOS)?;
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
            mirror.package(&lock, package, ALPINE)?.process_entries(|path, entry| {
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
