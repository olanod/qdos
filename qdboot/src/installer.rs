use color_eyre::{Result, eyre::eyre};
use cpio::{
    NewcBuilder,
    newc::{ModeFileType, Writer, trailer},
};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use object::{
    LittleEndian, elf,
    read::elf::{FileHeader, ProgramHeader},
};
use qdos::{apps, conduits::encode};
use structured_zstd::{
    decoding::StreamingDecoder,
    encoding::{CompressionLevel, compress_slice_to_vec},
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Read, Write},
    iter::{once, successors},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use crate::{
    apk::{self, Package},
    board::{Board, Boot, BuiltFile, FlashMib, PackageFile, RelativePath},
    distro::{self, Distro},
    lock::{ALPINE, DEBIAN, Lock, Mirror, PMOS},
    image::{self, SlotImage},
    licences,
    models::List,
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
/// Where each app's licences go, in a directory of its name.
const LICENCES_DIR: &str = "usr/share/licenses";

/// Where the justfile's `firmware` recipe leaves the merged image of a firmware (its
/// `fw`).
const FIRMWARE_DIR: &str = "firmware/target/xtensa-esp32s3-none-elf/release";

/// The programs an image carries and where each is, from the repository's root: the
/// daemon at `/init`, then each app the distro names at `/apps/<name>`, and the
/// companion process at `/companion`, the Wi-Fi process at `/wifi` and the merged image
/// of the MCU's firmware if the board does. `just binaries` builds them there, but a
/// program built elsewhere is where its distro says.
pub struct Programs {
    pub init: PathBuf,
    /// Each with its path in the image.
    pub apps: Vec<(String, PathBuf)>,
    pub companion: Option<PathBuf>,
    pub wifi: Option<PathBuf>,
    pub firmware: Option<PathBuf>,
}

impl Programs {
    /// Those of `board` and `distro`, built with cargo's `profile`; an app with
    /// `musl` for the board's musl target. A program built elsewhere must be there, and
    /// run on the board.
    pub fn of(board: &Board, distro: &Distro, profile: &str) -> Result<Programs> {
        let target = board.rust_target.as_ref().ok_or_else(|| eyre!("no `rust_target` to build for"))?;
        let in_target = |target: &str, package: &str| Path::new("target").join(target).join(profile).join(package);
        let built = |package: &str| in_target(target, package);
        let dir = apps::DIR.trim_start_matches('/');
        let app = |(name, app): (&apps::Name, &distro::App)| {
            let path = || {
                let target: &str = if app.musl { &musl_target(board)? } else { target };
                match (&app.package, &app.program) {
                    (Some(package), None) => Ok(in_target(target, package)),
                    (None, Some(program)) => check_program(program, &board.arch, app.musl).map(|()| program.clone()),
                    _ => Err(eyre!("it needs either a `package` or a `program`")),
                }
            };
            Ok((format!("{dir}/{name}"), path().map_err(|e| eyre!("app {name}: {e}"))?))
        };
        Ok(Programs {
            init: built("qdos-system"),
            apps: distro.app.iter().map(app).collect::<Result<_>>()?,
            companion: board.companion.as_ref().map(|_| built("qdos-companion")),
            wifi: board.wifi.then(|| built("qdos-wifi")),
            firmware: board.companion_firmware.as_ref().map(|f| Path::new(FIRMWARE_DIR).join(format!("{}.merged.bin", f.bin))),
        })
    }

    /// The programs, each with its path in the image.
    pub fn programs(&self) -> impl Iterator<Item = (&str, &Path)> {
        let apps = self.apps.iter().map(|(at, path)| (at.as_str(), path.as_path()));
        let companion = self.companion.as_deref().map(|path| ("companion", path));
        let wifi = self.wifi.as_deref().map(|path| ("wifi", path));
        once(("init", self.init.as_path())).chain(apps).chain(companion).chain(wifi)
    }

    /// All of them, each with what it is.
    pub fn all(&self) -> impl Iterator<Item = (&str, &Path)> {
        self.programs().chain(self.firmware.as_deref().map(|path| ("MCU firmware", path)))
    }

    /// Fails unless all are built, saying how to build them.
    pub fn check(&self, board: &str, profile: &str, distro: &str) -> Result<()> {
        let missing: Vec<_> = self.all().filter(|(_, path)| !path.is_file()).map(|(_, path)| path.display().to_string()).collect();
        match missing.is_empty() {
            true => Ok(()),
            false => Err(eyre!("not built yet: {}; `just binaries {board} {profile} {distro}` builds them", missing.join(", "))),
        }
    }
}

/// Fails unless the file at `path` is a program for the architecture `arch` that the
/// image can start: linked statically, or, with `musl`, against Alpine's musl.
fn check_program(path: &Path, arch: &str, musl: bool) -> Result<()> {
    let bytes = fs::read(path).map_err(|e| eyre!("{}: {e}", path.display()))?;
    let machine = match arch {
        "aarch64" => elf::EM_AARCH64,
        "x86_64" => elf::EM_X86_64,
        _ => return Err(eyre!("{arch}: not an architecture qdboot can check a program for")),
    };
    let named = |e: object::read::Error| eyre!("{}: {e}", path.display());
    let header = elf::FileHeader64::<LittleEndian>::parse(&*bytes).ok().filter(|header| {
        header.e_machine.get(LittleEndian) == machine
            && [elf::ET_EXEC, elf::ET_DYN].contains(&header.e_type.get(LittleEndian))
    });
    let header = header.ok_or_else(|| eyre!("{}: not a program for {arch}", path.display()))?;
    // The loader of a program linked dynamically.
    let headers = header.program_headers(LittleEndian, &*bytes).map_err(named)?;
    let loader = headers.iter().find_map(|header| header.interpreter(LittleEndian, &*bytes).transpose());
    let loader = loader.transpose().map_err(named)?.map(String::from_utf8_lossy);
    match (loader.as_deref(), musl) {
        (None, false) => Ok(()),
        (Some(loader), true) if loader == format!("/lib/ld-musl-{arch}.so.1") => Ok(()),
        (None, true) => Err(eyre!("{}: linked statically, which `musl` says it is not", path.display())),
        (Some(loader), _) => Err(eyre!(
            "{}: needs {loader}: link it statically, or against Alpine's musl with `musl = true`",
            path.display()
        )),
    }
}

/// The 64 raw bytes of an SLH-DSA-SHA2-256s public key in the file at `path`: the key
/// an image's updater takes bundles signed with.
pub fn bundle_pub(path: &Path) -> Result<[u8; bundle::PUBLIC_KEY]> {
    let bytes = fs::read(path).map_err(|e| eyre!("{}: {e}", path.display()))?;
    bytes.try_into().map_err(|bytes: Vec<u8>| {
        eyre!("{}: a bundle public key is {} raw bytes, this file has {}", path.display(), bundle::PUBLIC_KEY, bytes.len())
    })
}

/// The musl target of `board`'s architecture, which an app linked against Alpine's
/// musl is built for; refused unless musl is among the board's `libraries`.
fn musl_target(board: &Board) -> Result<String> {
    match board.libraries.iter().any(|library| &**library == "musl") {
        true => Ok(format!("{}-unknown-linux-musl", board.arch)),
        false => Err(eyre!("linked against Alpine's musl, which the board's libraries lack")),
    }
}

/// Where `sysroot` unpacks the board `name`'s libraries, from the repository's root.
const SYSROOT: &str = "target/sysroot";

/// Unpacks the `libraries` of the board at `profile` into `target/sysroot/<board>`
/// and returns that directory: what an app linked against Alpine's musl is linked
/// with (`just build_musl`). Refused unless musl is among them.
pub fn sysroot(profile: &Path) -> Result<PathBuf> {
    let board = Board::load(profile)?;
    musl_target(&board).map_err(|e| eyre!("{}: {e}", profile.display()))?;
    let lock = Lock::load(profile, &board)?;
    let dir = Path::new(SYSROOT).join(board_name(profile)?);
    unpack_libraries(&board, &lock, &Mirror::default(), &dir)?;
    Ok(dir)
}

/// Unpacks the board's `libraries` into `dir`, emptied first, as the packages have them:
/// linking doesn't wait for a library file to be built.
fn unpack_libraries(board: &Board, lock: &Lock, mirror: &Mirror, dir: &Path) -> Result<()> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(eyre!("{}: {e}", dir.display())),
        _ => {}
    }
    pack_libraries(board, lock, mirror, HashMap::new(), &mut Output::Dir(dir.into()), &mut |_| Ok(()))
}

/// The board's library files, each checked against its pin, by the path it goes to.
fn library_files(board: &Board) -> io::Result<HashMap<&Path, Vec<u8>>> {
    board.library_files.iter().map(|(RelativePath(path), file)| Ok((&**path, file.read()?))).collect()
}

/// Packs the board's `libraries`, which its apps linked against Alpine's musl link
/// and load: of each package what is below `lib/` and `usr/lib/`, but dot-files. Each of
/// `library_files` goes in place of the file a package has at its path.
fn pack_libraries(
    board: &Board,
    lock: &Lock,
    mirror: &Mirror,
    mut library_files: HashMap<&Path, Vec<u8>>,
    output: &mut Output,
    report: Report,
) -> Result<()> {
    for name in &board.libraries {
        mirror.package(lock, name, ALPINE)?.process_entries(|path, entry| {
            let hidden = path.file_name().is_some_and(|name| name.as_encoded_bytes().starts_with(b"."));
            if hidden || !(path.starts_with("lib") || path.starts_with("usr/lib")) {
                return report(Update::Ignored(path));
            }
            match entry {
                apk::Entry::File(mut file) => {
                    let (mode, size) = (file.header().mode()?, file.size());
                    match library_files.remove(&*path) {
                        Some(built) => output.file(&path, mode, &mut &built[..], built.len() as u64)?,
                        None => output.file(&path, mode, &mut file, size)?,
                    }
                }
                apk::Entry::Symlink { target } => output.symlink(&path, &target)?,
            }
            report(Update::File(path))
        })?;
    }
    match library_files.keys().next() {
        Some(path) => Err(eyre!("{}: no package of `libraries` has this file to replace", path.display())),
        None => Ok(()),
    }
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

/// Changes the firmware in `out_dir` so that its first stage takes the memory to be `gib` GiB. Refused
/// unless the board's profile has the change for this size and this very firmware.
fn know_memory(board: &Board, gib: u32, out_dir: &Path) -> Result<()> {
    let boot = board.boot.as_ref();
    let Some((firmware, known)) = boot.and_then(|b| b.firmware.as_ref().zip(b.known_memory.as_ref())) else {
        return Err(eyre!("no first stage that can be given the memory's size is known for this board"));
    };
    if known.gib != gib {
        return Err(eyre!("on this board it was tested with {} GiB only", known.gib));
    }
    let name = firmware.file.0.display();
    let path = out_dir.join(&firmware.file.0);
    let mut blob = fs::read(&path).map_err(|e| eyre!("{name}: {e}"))?;
    known.sha256.check(&blob).map_err(|e| eyre!("{name} isn't the firmware it was tested with: {e}"))?;
    for &(offset, byte) in &known.bytes {
        *blob.get_mut(offset).ok_or_else(|| eyre!("{name} has no byte {offset:#x}"))? = byte;
    }
    Ok(fs::write(&path, blob)?)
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
    let kernel = if boot.compressed_kernel { gzip(&kernel)? } else { kernel };
    let initrd = zstd(&initrd)?;
    // Read by the boot script with `env import -t`.
    let cmdline = format!("bootargs={}\n", boot.cmdline);
    // The board's own, or the package's.
    let dtb = boot.dtb_file.clone().or_else(|| boot.dtb_output().map(|path| out_dir.join(path)));
    let dtb = dtb.map(|path| fs::read(&path).and_then(|dtb| check_dtb(&dtb).map(|()| dtb)).map_err(|e| eyre!("{}: {e}", path.display())));
    let dtb = dtb.transpose()?;
    let mut files = vec![("Image", &kernel[..]), ("initrd", &initrd[..]), ("cmdline", cmdline.as_bytes())];
    files.extend(dtb.as_deref().map(|dtb| ("dtb", dtb)));
    Ok(SlotImage::new(&files)?)
}

/// `kernel` as U-Boot unpacks it.
fn gzip(kernel: &[u8]) -> io::Result<Vec<u8>> {
    let mut gz = GzEncoder::new(Vec::new(), Compression::best());
    gz.write_all(kernel)?;
    let gz = gz.finish()?;
    unpacks(GzDecoder::new(&gz[..]), kernel)?;
    Ok(gz)
}

/// `initrd` as the kernel unpacks it. On the A7Z that takes 2 s less than from xz, which would save
/// 0.3 s of reading. The highest levels take off a tenth more, in eight times as long.
fn zstd(initrd: &[u8]) -> io::Result<Vec<u8>> {
    let zstd = compress_slice_to_vec(initrd, CompressionLevel::from_level(9));
    unpacks(StreamingDecoder::new(&zstd[..]), initrd)?;
    Ok(zstd)
}

/// Fails unless `packed` unpacks to `data`: a mistake here would leave a card with no slot that starts.
fn unpacks(mut packed: impl Read, data: &[u8]) -> io::Result<()> {
    let mut unpacked = Vec::with_capacity(data.len());
    packed.read_to_end(&mut unpacked)?;
    if unpacked == data { Ok(()) } else { Err(io::Error::other("what was compressed does not unpack to the same")) }
}

/// Fails unless `dtb` is a flattened device tree as long as its header says: it
/// starts with the magic number, then the total size, both big-endian.
fn check_dtb(dtb: &[u8]) -> io::Result<()> {
    let be32 = |at: usize| dtb.get(at..at + 4).and_then(|b| b.try_into().ok()).map(u32::from_be_bytes);
    match (be32(0), be32(4)) {
        (Some(0xd00d_feed), Some(size)) if size as usize == dtb.len() => Ok(()),
        (Some(0xd00d_feed), Some(size)) => {
            Err(io::Error::other(format!("the device tree says it is {size} bytes, the file has {}", dtb.len())))
        }
        _ => Err(io::Error::other("not a flattened device tree")),
    }
}

/// How to sign the update bundle written next to the image.
pub struct Signing {
    pub key: bundle::SigningKey,
    pub version: u64,
}

/// How to build an image.
pub struct Build {
    /// The cargo profile its programs were built with.
    pub cargo_profile: String,
    /// The key the image's updater takes bundles signed with; without it the image
    /// takes no update.
    pub bundle_pub: Option<[u8; bundle::PUBLIC_KEY]>,
    /// With it, the update bundle of the image's slot is written next to the image.
    pub signing: Option<Signing>,
    /// Takes what happens to each file pinned by its hash, which can be large, before it happens.
    pub say: fn(String),
}

/// What `install` has just done, for a progress display.
pub enum Update {
    BootFile(PathBuf),
    File(PathBuf),
    Ignored(PathBuf),
}

/// Takes each [`Update`].
pub type Report<'a> = &'a mut dyn FnMut(Update) -> io::Result<()>;

impl Build {
    /// Packs the board and distro of these profiles into `out_dir`, which it empties
    /// first, telling `report` each step.
    pub fn install(&self, board: &Path, distro: &Path, out_dir: &Path, report: Report) -> Result<()> {
        let (profile, board) = (board, Board::load(board)?);
        // The device names itself as its profile is named.
        let name = board_name(profile)?;
        let lock = Lock::load(profile, &board)?;
        let (distro_path, distro) = (distro, Distro::load(distro)?);
        let distro_profile = distro_path.display().to_string();
        let built = Programs::of(&board, &distro, &self.cargo_profile)
            .map_err(|e| eyre!("{} with {distro_profile}: {e}", profile.display()))?;
        built.check(name, &self.cargo_profile, &distro_profile)?;
        let firmware = match (&board.companion_firmware, &built.firmware) {
            (Some(firmware), Some(path)) => Some(companion_firmware(path, firmware.flash_mib)?),
            _ => None,
        };
        let of_apps = of_apps(distro_path, &distro)?;
        let logo = distro.logo().map_err(|e| eyre!("{distro_profile}: {e}"))?;
        let mut lists = Vec::new();
        for RelativePath(path) in distro.app.values().filter_map(|app| app.models.as_ref()) {
            let list = List::load(path)?;
            lists.push((licences::read(&list.licences, path, Path::new(""))?, list));
        }
        empty(out_dir)?;

        // The container is the directory itself; a board boots an initrd.
        let mut output = match board.boot {
            None => Output::Dir(out_dir.into()),
            Some(_) => Output::cpio(&out_dir.join("initrd.cpio"))?,
        };
        for (name, program) in built.programs() {
            let mut file = File::open(program).map_err(|e| eyre!("{}: {e}", program.display()))?;
            let size = file.metadata()?.size();
            output.file(Path::new(name), 0o100755, &mut file, size)?;
            report(Update::File(name.into()))?;
        }
        for (path, bytes) in of_apps {
            output.bytes(&path, &bytes)?;
            report(Update::File(path))?;
        }
        // What the updater checks a bundle against: the board it names and the key
        // that signed it. Without the key, the image takes no update. And the
        // device the companion is started on, and the apps' manifest; and the logo.
        let mcu = board.companion.as_ref().map(|device| device.to_string());
        let manifest = distro.manifest();
        let manifest = (!manifest.is_empty()).then(|| encode(&manifest)).transpose()?;
        let identity = [
            (BOARD_FILE, Some(name.as_bytes())),
            (BUNDLE_PUB_FILE, self.bundle_pub.as_ref().map(|k| &k[..])),
            (COMPANION_FILE, mcu.as_ref().map(String::as_bytes)),
            (apps::MANIFEST.trim_start_matches('/'), manifest.as_deref()),
            (apps::LOGO.trim_start_matches('/'), logo.as_deref()),
        ];
        for (path, bytes) in identity {
            if let Some(bytes) = bytes {
                output.bytes(Path::new(path), bytes)?;
                report(Update::File(path.into()))?;
            }
        }
        // The MCU firmware the daemon has the companion flash, and its flash size.
        for (path, bytes) in firmware.into_iter().flatten() {
            output.bytes(&path, &bytes)?;
            report(Update::File(path))?;
        }

        let mirror = Mirror::telling(&self.say);
        pack_packages(&board, profile, &lock, &mirror, &mut output, out_dir, report)?;
        if distro.app.values().any(|app| app.musl) {
            pack_libraries(&board, &lock, &mirror, library_files(&board)?, &mut output, report)?;
        }
        copy_bootloader(&board, &lock, &mirror, out_dir, report)?;
        output.finish()?;
        if let Some(gib) = distro.memory_gib {
            know_memory(&board, gib, out_dir).map_err(|e| eyre!("{distro_profile}: `memory_gib = {gib}`: {e}"))?;
            (self.say)(format!("This image is only for a board whose memory is known to be {gib} GiB: another starts wrongly or not at all"));
        }

        if let Some(boot) = &board.boot {
            let mut models = BTreeMap::new();
            for (licences, list) in lists {
                for (path, bytes) in licences.into_iter().chain(list.read(&mirror)?) {
                    if models.get(&path).is_some_and(|other| *other != bytes) {
                        return Err(eyre!("{path}: two lists of models have different files at this path"));
                    }
                    models.insert(path, bytes);
                }
            }
            models.keys().try_for_each(|path| report(Update::File(Path::new("models").join(path))))?;
            self.write_image(&board, boot, name, models, out_dir, report)?;
        }
        Ok(())
    }

    /// Writes the disk image of `board` from the files in `out_dir`, with `models`, the boot
    /// command line its direct boot needs and, with a key, the update bundle.
    fn write_image(
        &self,
        board: &Board,
        boot: &Boot,
        name: &str,
        models: BTreeMap<String, Vec<u8>>,
        out_dir: &Path,
        report: Report,
    ) -> Result<()> {
        report(Update::File((&*boot.image).into()))?;
        let firmware = boot.firmware.as_ref().map(|f| fs::read(out_dir.join(&f.file.0)).map(|data| (data, f.offset)));
        let firmware = firmware.transpose()?;
        let path = out_dir.join(&*boot.image);
        let slot = slot(out_dir, board, boot)?;
        let mut files = vec![("boot.scr", image::boot_scr(boot.after_dev.as_deref(), boot.before_booti.as_deref()))];
        // A profile with `uboot_env` and no `firmware` is refused.
        if let (Some(env), Some(f), Some((blob, _))) = (&boot.uboot_env, &boot.firmware, &firmware) {
            let env = image::uboot_env::build(blob, env).map_err(|e| eyre!("{}: {e}", f.file.0.display()))?;
            files.push(("uboot.env", env));
        }
        let root = image::create(&path, boot.first_partition, &slot, firmware, files, models)?;
        // What the boot script adds and QEMU's direct kernel boot does not.
        fs::write(out_dir.join(DIRECT_CMDLINE), format!("qd.root={root}\n"))?;
        report(Update::File(DIRECT_CMDLINE.into()))?;

        if let Some(Signing { key, version }) = &self.signing {
            let file = Path::new(&*boot.image).with_extension("bundle");
            let mut out = BufWriter::new(File::create(out_dir.join(&file))?);
            bundle::write(&mut out, name, *version, &slot.payload()?, key)?;
            out.flush()?;
            report(Update::File(file))?;
        }
        Ok(())
    }
}

/// The name of a board: its profile's, less `.toml`.
fn board_name(profile: &Path) -> Result<&str> {
    let name = profile.file_stem().and_then(|s| s.to_str());
    name.ok_or_else(|| eyre!("{}: no name", profile.display()))
}

/// The files that the apps of the `distro` in the file `profile` bring beside their programs, each by its path in the
/// image: licences and sounds.
fn of_apps(profile: &Path, distro: &Distro) -> Result<Vec<(PathBuf, Vec<u8>)>> {
    let mut files = Vec::new();
    for (name, app) in &distro.app {
        let dir = Path::new(LICENCES_DIR).join(name.to_string());
        let texts = licences::read(&app.licences, profile, Path::new(""))?;
        files.extend(texts.into_iter().map(|(file, text)| (dir.join(file), text)));
    }
    let dir = Path::new(apps::SOUNDS.trim_start_matches('/'));
    let sounds = distro.sounds().map_err(|e| eyre!("{}: {e}", profile.display()))?;
    files.extend(sounds.into_iter().map(|(name, sound)| (dir.join(name), sound)));
    Ok(files)
}

/// Fails unless `dir` is absent, empty or holds what qdboot wrote, which starts with
/// the initrd or the container's `/init`: what `install` may delete.
pub fn ours(dir: &Path) -> Result<()> {
    let others = fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
        && !["initrd.cpio", "init"].iter().any(|first| dir.join(first).exists());
    match others {
        true => Err(eyre!("{}: holds files qdboot did not write; empty it, or pack elsewhere", dir.display())),
        false => Ok(()),
    }
}

/// Makes `dir`, if it is [`ours`], an empty directory.
fn empty(dir: &Path) -> Result<()> {
    ours(dir)?;
    let emptied = match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => fs::create_dir_all(dir),
    };
    emptied.map_err(|e| eyre!("{}: {e}", dir.display()))
}

/// Packs the board's packages: an Alpine package whole, but for the kernel modules
/// not selected and its `boot/` files, which go to `out_dir`; of a Debian one or a
/// tarball only what the image is made of. Two that give the same file of `out_dir`
/// are an error. A module the board has a file for is packed from that file instead, as
/// is its kernel, and its extra modules are packed with the package's: all must be built
/// for the same kernel, that is, have the `vermagic` of the package's modules. The postmarketOS packages
/// go to `out_dir` whole. Then the board's files.
fn pack_packages(
    board: &Board,
    profile: &Path,
    lock: &Lock,
    mirror: &Mirror,
    output: &mut Output,
    out_dir: &Path,
    report: Report,
) -> Result<()> {
    // The module names in load order, one per line.
    let mut order = None::<String>;
    // The files given to `out_dir`.
    let mut boot_files = HashSet::new();
    let mut boot_file = |path: &Path| match boot_files.insert(path.to_path_buf()) {
        true => Ok(()),
        false => Err(io::Error::other(format!("{}: two packages give it", path.display()))),
    };
    // Each read and checked against its pin before any package is fetched.
    let kernel = board.boot.as_ref().and_then(|b| Some((Path::new(&*b.kernel), b.kernel_file.as_ref()?)));
    let kernel = kernel.map(|(name, file)| file.read().map(|built| (name, file, built))).transpose()?;
    let module_files = board.module_files.iter().map(|(name, m)| m.read().map(|ko| (&**name, (m, ko))));
    let mut module_files = module_files.collect::<io::Result<HashMap<_, _>>>()?;
    let extra = board.extra_modules.iter().map(|(name, m)| m.read().map(|ko| (&**name, ko)));
    let extra = extra.collect::<io::Result<BTreeMap<_, _>>>()?;
    // Each fetched as its turn comes, so that one is in memory at a time: its name,
    // and whether it is packed whole.
    let alpine = board.packages.iter().map(|p| (&**p, mirror.package(lock, p, ALPINE), true));
    let debian = board.debian.iter().flat_map(|d| &d.packages).map(|p| (&**p, mirror.package(lock, p, DEBIAN), false));
    let tarballs = board.tarballs.iter().map(|t| (&*t.url, mirror.download(&t.url, t.size, &t.sha256).map(Package::tarball), false));
    for (pkg, package, whole) in alpine.chain(debian).chain(tarballs) {
        let package = package?;
        let selection = match &board.modules {
            Some(wanted) => Selection::of(&package, wanted, &extra).map_err(|e| eyre!("{pkg}: {e}"))?,
            None => None,
        };
        let mut stored = HashSet::new();
        package.process_entries(|path, entry| {
            if path.file_name().is_some_and(|name| name.as_encoded_bytes().starts_with(b".")) {
                return report(Update::Ignored(path));
            }
            let pack = selection.as_ref().map_or(Pack::File, |s| s.pack(&path));
            let boot_output = board.boot.as_ref().and_then(|b| b.output(&path));
            match (entry, pack) {
                (_, Pack::Skip) => Ok(()),
                (apk::Entry::File(file), Pack::Module(name)) => {
                    let mut ko = modules::unpack(&path, file)?;
                    // Once: any module of the package has its `vermagic`.
                    if stored.is_empty() {
                        if let Some((_, file, built)) = &kernel {
                            modules::loaded_by(built, &ko).map_err(|e| wrong_kernel(file, &e))?;
                        }
                        for (name, m) in &board.extra_modules {
                            for_this_kernel(m, &extra[&**name], &ko)?;
                        }
                    }
                    if let Some((module_file, built)) = module_files.remove(name) {
                        for_this_kernel(module_file, &built, &ko)?;
                        ko = built;
                    }
                    stored.insert(name);
                    report(Update::File(output.module(name, &ko)?))
                }
                (apk::Entry::File(mut file), _) if let Some(boot_output) = boot_output => {
                    boot_file(&boot_output)?;
                    match &kernel {
                        Some((name, _, built)) if boot_output == *name => copy_into(out_dir, &boot_output, 0o644, &mut &built[..])?,
                        _ => copy_into(out_dir, &boot_output, 0o644, &mut file)?,
                    }
                    report(Update::BootFile(boot_output))
                }
                (_, _) if !whole => report(Update::Ignored(path)),
                (apk::Entry::File(mut file), _) => match path.strip_prefix("boot/") {
                    Ok(boot) if matches!(output, Output::Cpio { .. }) => {
                        boot_file(boot)?;
                        copy_into(out_dir, boot, 0o644, &mut file)?;
                        report(Update::BootFile(boot.into()))
                    }
                    _ => {
                        let (mode, size) = (file.header().mode()?, file.size());
                        output.file(&path, mode, &mut file, size)?;
                        report(Update::File(path))
                    }
                },
                (apk::Entry::Symlink { target }, _) => {
                    output.symlink(&path, &target)?;
                    report(Update::File(path))
                }
            }
        })?;
        if let Some(selection) = &selection {
            if stored.is_empty() && !extra.is_empty() {
                return Err(eyre!("{pkg}: no module of it is packed, to compare the extra ones with"));
            }
            let missing: Vec<_> = selection.names().filter(|m| !stored.contains(m) && !extra.contains_key(m)).collect();
            if !missing.is_empty() {
                return Err(eyre!("{pkg}: modules.dep names files it lacks: {}", missing.join(", ")));
            }
            let names = order.get_or_insert_default();
            names.extend(selection.names().flat_map(|m| [m, "\n"]));
            for (name, ko) in &extra {
                report(Update::File(output.module(name, ko)?))?;
            }
        }
    }
    match (&board.modules, order) {
        (Some(_), None) => {
            return Err(eyre!("{}: lists modules, but no package has a modules.dep", profile.display()));
        }
        (_, Some(order)) => output.bytes(Path::new("lib/modules/order"), order.as_bytes())?,
        (None, None) => {}
    }

    // Such as the Librem 5's U-Boot.
    for pkg in board.postmarketos.iter().flat_map(|p| &p.packages) {
        mirror.package(lock, pkg, PMOS)?.process_entries(|path, entry| match entry {
            apk::Entry::File(mut file) => {
                copy_into(out_dir, &path, 0o644, &mut file)?;
                report(Update::File(path))
            }
            apk::Entry::Symlink { .. } => Ok(()),
        })?;
    }
    for file in &board.files {
        output.bytes(&file.path.0, &mirror.download(&file.url, file.size, &file.sha256)?)?;
        report(Update::File(file.path.0.clone()))?;
    }
    Ok(())
}

/// Fails unless `built`, the contents of `file`, is for the kernel that `ko` is a module of.
fn for_this_kernel(file: &BuiltFile, built: &[u8], ko: &[u8]) -> io::Result<()> {
    modules::same_vermagic(built, ko).map_err(|e| wrong_kernel(file, &e))
}

fn wrong_kernel(file: &BuiltFile, why: &str) -> io::Error {
    let (file, recipe) = (file.file.display(), &file.recipe);
    io::Error::other(format!("{file}: {why}; rebuild it with `just {recipe}` for the profile's kernel"))
}

/// Copies the board's `bootloader` file, if it names one, to `out_dir`.
fn copy_bootloader(board: &Board, lock: &Lock, mirror: &Mirror, out_dir: &Path, report: Report) -> Result<()> {
    let Some(PackageFile { package, file }) = board.boot.as_ref().and_then(|b| b.bootloader.as_ref()) else {
        return Ok(());
    };
    let name = Path::new(file.0.file_name().ok_or_else(|| eyre!("{}: no file name", file.0.display()))?);
    let mut found = false;
    mirror.package(lock, package, ALPINE)?.process_entries(|path, entry| {
        if let apk::Entry::File(mut data) = entry
            && path == file.0
        {
            copy_into(out_dir, name, 0o644, &mut data)?;
            found = true;
        }
        Ok(())
    })?;
    if !found {
        return Err(eyre!("{package} has no {}", file.0.display()));
    }
    Ok(report(Update::BootFile(name.into()))?)
}

/// Where the root's files go: the initrd, or a directory.
enum Output {
    Cpio(Archive),
    Dir(PathBuf),
}

impl Output {
    fn cpio(path: &Path) -> io::Result<Output> {
        Ok(Output::Cpio(Archive { out: BufWriter::new(File::create(path)?), ino: 0, dirs: HashSet::new(), files: HashSet::new() }))
    }

    /// `size` bytes of `data` at `path`, with `mode`'s permissions.
    fn file(&mut self, path: &Path, mode: u32, data: &mut impl Read, size: u64) -> io::Result<()> {
        match self {
            Output::Cpio(archive) => {
                let size = u32::try_from(size).map_err(|_| io::Error::other(format!("{}: over 4 GiB", path.display())))?;
                let mut writer = archive.entry(path, mode, ModeFileType::Regular, size)?;
                io::copy(data, &mut writer)?;
                writer.finish().map(drop)
            }
            Output::Dir(dir) => copy_into(dir, path, mode, data),
        }
    }

    /// `bytes` at `path`, readable by all.
    fn bytes(&mut self, path: &Path, mut bytes: &[u8]) -> io::Result<()> {
        let size = bytes.len() as u64;
        self.file(path, 0o100644, &mut bytes, size)
    }

    /// The kernel module `ko`, without its debug information, and the path it is stored at.
    fn module(&mut self, name: &str, ko: &[u8]) -> io::Result<PathBuf> {
        let path = PathBuf::from(format!("lib/modules/{name}.ko"));
        let ko = modules::without_debug(ko).map_err(|e| io::Error::other(format!("{}: {e}", path.display())))?;
        self.bytes(&path, &ko)?;
        Ok(path)
    }

    fn symlink(&mut self, path: &Path, target: &Path) -> io::Result<()> {
        match self {
            Output::Cpio(archive) => {
                let target = target.as_os_str().as_encoded_bytes();
                let mut writer = archive.entry(path, 0o120777, ModeFileType::Symlink, target.len() as u32)?;
                writer.write_all(target)?;
                writer.finish().map(drop)
            }
            Output::Dir(dir) => {
                let dest = dir.join(path);
                refuse_symlinks(dir, path)?;
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent)?;
                }
                std::os::unix::fs::symlink(target, dest)
            }
        }
    }

    /// Ends the archive.
    fn finish(self) -> io::Result<()> {
        match self {
            Output::Cpio(archive) => trailer(archive.out)?.flush(),
            Output::Dir(_) => Ok(()),
        }
    }
}

/// A newc archive, which gets the directories each entry needs before it, and no
/// path twice.
struct Archive {
    out: BufWriter<File>,
    /// The next entry's inode number.
    ino: u32,
    /// The directories it has.
    dirs: HashSet<PathBuf>,
    /// The files and symlinks it has.
    files: HashSet<PathBuf>,
}

impl Archive {
    /// The entry for `path`, after the directories it needs. Fails if it has `path`
    /// already, or a file where a directory of it goes.
    fn entry(&mut self, path: &Path, mode: u32, kind: ModeFileType, size: u32) -> io::Result<Writer<&mut BufWriter<File>>> {
        if self.dirs.contains(path) || successors(Some(path), |p| p.parent()).any(|p| self.files.contains(p)) {
            return Err(io::Error::other(format!("{}: the initrd has it already", path.display())));
        }
        self.files.insert(path.to_path_buf());
        let parents: Vec<_> = successors(path.parent(), |p| p.parent())
            .take_while(|p| !p.as_os_str().is_empty())
            .take_while(|p| self.dirs.insert(p.to_path_buf()))
            .collect();
        for dir in parents.iter().rev() {
            self.header(dir, 0o40755, ModeFileType::Directory)?.write(&mut self.out, 0).finish()?;
        }
        Ok(self.header(path, mode, kind)?.write(&mut self.out, size))
    }

    fn header(&mut self, path: &Path, mode: u32, kind: ModeFileType) -> io::Result<NewcBuilder> {
        let name = path.to_str().ok_or_else(|| io::Error::other(format!("{}: not UTF-8", path.display())))?;
        let header = NewcBuilder::new(name).ino(self.ino).uid(0).gid(0).mode(mode).set_mode_file_type(kind);
        self.ino += 1;
        Ok(header)
    }
}

/// Writes `data` at `path` in `dir`, with `mode`'s permissions.
fn copy_into(dir: &Path, path: &Path, mode: u32, data: &mut impl Read) -> io::Result<()> {
    let dest = dir.join(path);
    refuse_symlinks(dir, path)?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = OpenOptions::new().write(true).create(true).truncate(true).mode(mode & 0o777).open(dest)?;
    let mut out = BufWriter::new(file);
    io::copy(data, &mut out)?;
    out.flush()
}

/// Fails unless `path` is a plain relative path none of whose parts is a symlink in
/// `dir`: a package's symlink is never written through.
fn refuse_symlinks(dir: &Path, path: &Path) -> io::Result<()> {
    RelativePath::try_from(path.to_path_buf()).map_err(io::Error::other)?;
    let mut at = dir.to_path_buf();
    for part in path {
        at.push(part);
        match fs::symlink_metadata(&at) {
            Ok(meta) if meta.is_symlink() => {
                return Err(io::Error::other(format!("{}: {} is a symlink", path.display(), at.display())));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/qdboot-test-output").join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// An output directory is emptied only if absent or qdboot's.
    #[test]
    fn only_what_qdboot_wrote_is_emptied() {
        let dir = scratch("empty");
        let out = dir.join("a/out");
        empty(&out).unwrap();
        fs::write(out.join("initrd.cpio"), b"").unwrap();
        fs::create_dir(out.join("usr")).unwrap();
        empty(&out).unwrap();
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
        fs::write(out.join("notes"), b"mine").unwrap();
        let err = empty(&out).unwrap_err().to_string();
        assert!(err.ends_with("out: holds files qdboot did not write; empty it, or pack elsewhere"), "{err}");
        assert_eq!(fs::read(out.join("notes")).unwrap(), b"mine");
    }

    #[test]
    fn an_app_brings_its_licences_and_sounds() {
        let dir = scratch("of-apps");
        let (profile, sound) = (dir.join("distro.toml"), "0a".repeat(32));
        let text = "[app.a]\npackage = \"p\"\ngrants = []\nlicences = [\"OFL.txt\"]\nsounds = \"said\"\n";
        fs::write(&profile, text).unwrap();
        fs::write(dir.join("OFL.txt"), "free").unwrap();
        fs::create_dir_all(dir.join("said")).unwrap();
        fs::write(dir.join("said").join(&sound), [1, 0]).unwrap();
        let files = of_apps(&profile, &Distro::load(&profile).unwrap()).unwrap();
        let sound = PathBuf::from("usr/share/sounds").join(sound);
        assert_eq!(files, [("usr/share/licenses/a/OFL.txt".into(), b"free".to_vec()), (sound, vec![1, 0])]);
    }

    /// The programs are where `just binaries` builds them, for the board's target and
    /// the cargo profile, and the firmware where `just firmware` leaves it.
    #[test]
    fn programs_are_where_just_builds_them() {
        let profile = "arch = \"aarch64\"\nrust_target = \"aarch64-unknown-linux-gnu\"\n\
                       companion = \"303a:1001\"\ncompanion_firmware = { bin = \"t4-s3\", flash_mib = 16 }\nwifi = true\n";
        let board: Board = toml::from_str(profile).unwrap();
        let apps =
            "[app.ui]\npackage = \"qdos-ui\"\ngrants = []\n[app.test]\npackage = \"qdos-user-test\"\ngrants = []\n";
        let distro: Distro = toml::from_str(apps).unwrap();
        let programs = Programs::of(&board, &distro, "quick").unwrap();
        let all: Vec<_> = programs.all().map(|(what, path)| (what, path.to_str().unwrap())).collect();
        assert_eq!(all, [
            ("init", "target/aarch64-unknown-linux-gnu/quick/qdos-system"),
            ("apps/test", "target/aarch64-unknown-linux-gnu/quick/qdos-user-test"),
            ("apps/ui", "target/aarch64-unknown-linux-gnu/quick/qdos-ui"),
            ("companion", "target/aarch64-unknown-linux-gnu/quick/qdos-companion"),
            ("wifi", "target/aarch64-unknown-linux-gnu/quick/qdos-wifi"),
            ("MCU firmware", "firmware/target/xtensa-esp32s3-none-elf/release/t4-s3.merged.bin"),
        ]);
        let err = programs.check("a7z", "quick", "dev").unwrap_err().to_string();
        assert!(err.ends_with("; `just binaries a7z quick dev` builds them"), "{err}");
        let bare: Board = toml::from_str("arch = \"aarch64\"\n").unwrap();
        assert!(Programs::of(&bare, &distro, "release").is_err());

        // An app linked against Alpine's musl, on a board that takes musl or not.
        let shell: Distro = toml::from_str("[app.shell]\npackage = \"qdos-shell\"\ngrants = []\nmusl = true\n").unwrap();
        let with_musl = format!("{profile}alpine = \"v3.24\"\nlibraries = [\"musl\"]\n");
        let with_musl: Board = toml::from_str(&with_musl).unwrap();
        let apps = Programs::of(&with_musl, &shell, "release").unwrap().apps;
        assert_eq!(apps, [("apps/shell".into(), "target/aarch64-unknown-linux-musl/release/qdos-shell".into())]);
        let err = Programs::of(&board, &shell, "release").err().unwrap().to_string();
        assert_eq!(err, "app shell: linked against Alpine's musl, which the board's libraries lack");
    }

    /// The firmware gets the board's change for a known memory, and nothing else, only if it is the one that
    /// the change was tested with, and so is the memory's size; else it stays as it is.
    #[test]
    fn a_firmware_is_told_the_memorys_size_only_as_it_was_tested() {
        let dir = scratch("memory");
        let tested = b"first stage, U-Boot";
        let table = |bytes: &str| {
            let sha256 = crate::apk::sha256_hex(tested);
            format!("[boot.known_memory]\ngib = 8\nsha256 = \"{sha256}\"\nbytes = [{bytes}]\n")
        };
        let known = table("[0, 0x46], [0xd, 0x55]");
        let know = |table: &str, gib, blob: &[u8]| {
            let boot = "image = \"a.img\"\nkernel = \"Image\"\ncmdline = \"\"\nfirst_partition = 32768\n\
                        firmware = { file = \"spl.bin\", offset = 131072 }";
            let board: Board = toml::from_str(&format!("arch = \"aarch64\"\n[boot]\n{boot}\n{table}")).unwrap();
            fs::write(dir.join("spl.bin"), blob).unwrap();
            let result = know_memory(&board, gib, &dir).map_err(|e| e.to_string());
            (result, fs::read(dir.join("spl.bin")).unwrap())
        };
        assert_eq!(know(&known, 8, tested), (Ok(()), b"First stage, U-Boot".to_vec()));
        for (table, gib, blob, error) in [
            (&known, 4, &tested[..], "tested with 8 GiB only"),
            (&known, 8, b"First stage, U-Boot", "spl.bin isn't the firmware it was tested with"),
            (&String::new(), 8, tested, "no first stage that can be given the memory's size"),
            (&table("[0, 0x46], [19, 0]"), 8, tested, "spl.bin has no byte 0x13"),
        ] {
            let (result, after) = know(table, gib, blob);
            assert!(result.as_ref().is_err_and(|e| e.contains(error)), "{result:?}");
            assert_eq!(after, blob, "{error}");
        }
    }

    /// An ELF file for `machine`, of `kind`, which `loader` loads unless it is empty: a
    /// header and one program header.
    fn elf_file(machine: u16, kind: u16, loader: &str) -> Vec<u8> {
        let interp = if loader.is_empty() { elf::PT_NULL } else { elf::PT_INTERP };
        let size = (loader.len() as u64 + 1).to_le_bytes();
        let numbers = |numbers: &[u16]| numbers.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
        [
            &b"\x7fELF\x02\x01\x01"[..],
            &[0; 9],
            &numbers(&[kind, machine, 1, 0]),
            &[0; 8],                          // The entry point.
            &64_u64.to_le_bytes(),            // Where the program header is.
            &[0; 12],                         // No sections, no flags.
            &numbers(&[64, 56, 1, 64, 0, 0]), // The headers' sizes and counts.
            &interp.to_le_bytes(),
            &[0; 4],
            &120_u64.to_le_bytes(),
            &[0; 16],
            &size,
            &size,
            &[0; 8],
            loader.as_bytes(),
            &[0],
        ]
        .concat()
    }

    /// A program built elsewhere is packed from its file, beside the distro's profile, if
    /// the board can start it.
    #[test]
    fn a_program_built_elsewhere_is_where_the_distro_says() {
        let dir = scratch("program");
        let (arm, x86) = (elf::EM_AARCH64, elf::EM_X86_64);
        let files = [
            ("static", elf_file(arm, elf::ET_EXEC, "")),
            ("static-pie", elf_file(arm, elf::ET_DYN, "")),
            ("alpine", elf_file(arm, elf::ET_DYN, "/lib/ld-musl-aarch64.so.1")),
            ("glibc", elf_file(arm, elf::ET_DYN, "/lib/ld-linux-aarch64.so.1")),
            ("object", elf_file(arm, elf::ET_REL, "")),
            ("x86", elf_file(x86, elf::ET_EXEC, "")),
            ("short", b"\x7fELF".to_vec()),
        ];
        for (name, bytes) in files {
            fs::write(dir.join(name), bytes).unwrap();
        }
        let board = "arch = \"aarch64\"\nrust_target = \"aarch64-unknown-linux-gnu\"\nlibraries = [\"musl\"]\n";
        let board: Board = toml::from_str(board).unwrap();
        let apps = |keys: &str| {
            let profile = dir.join("distro.toml");
            fs::write(&profile, format!("[app.ui]\ngrants = []\n{keys}")).unwrap();
            Programs::of(&board, &Distro::load(&profile).unwrap(), "release").map(|programs| programs.apps)
        };
        for (keys, program) in [
            ("program = \"static\"\n", "static"),
            ("program = \"static-pie\"\n", "static-pie"),
            ("program = \"alpine\"\nmusl = true\n", "alpine"),
        ] {
            assert_eq!(apps(keys).unwrap(), [("apps/ui".into(), dir.join(program))]);
        }
        for (keys, error) in [
            ("program = \"alpine\"\n", "needs /lib/ld-musl-aarch64.so.1"),
            ("program = \"glibc\"\n", "needs /lib/ld-linux-aarch64.so.1"),
            ("program = \"glibc\"\nmusl = true\n", "needs /lib/ld-linux-aarch64.so.1"),
            ("program = \"static\"\nmusl = true\n", "static: linked statically"),
            ("program = \"object\"\n", "object: not a program for aarch64"),
            ("program = \"x86\"\n", "x86: not a program for aarch64"),
            ("program = \"short\"\n", "short: not a program for aarch64"),
            ("program = \"none\"\n", "none: No such file or directory"),
            ("program = \"static\"\npackage = \"p\"\n", "either a `package` or a `program`"),
            ("", "either a `package` or a `program`"),
        ] {
            let e = apps(keys).unwrap_err().to_string();
            assert!(e.starts_with("app ui: ") && e.contains(error), "{keys}: {e}");
        }
    }

    /// Of a library, only what is below `lib/` and `usr/lib/` is unpacked, but
    /// dot-files, into a directory emptied first.
    #[test]
    fn a_sysroot_has_the_libraries_alone() {
        use crate::{apk::testing::package_of, lock::testing::{Files, lock_of, mirror}};
        let files: [(&str, &[u8]); 6] = [
            ("lib/ld-musl-x86_64.so.1", b"musl"),
            ("usr/lib/libgcc_s.so.1", b"gcc"),
            ("usr/lib/.keep", b""),
            ("usr/bin/tool", b"tool"),
            ("usr/share/doc/README", b"doc"),
            ("libexec/helper", b"helper"),
        ];
        let (bytes, _) = package_of("musl", &files);
        let board: Board = toml::from_str("arch = \"x86_64\"\nalpine = \"v3.24\"\nlibraries = [\"musl\"]\n").unwrap();
        let (lock, url) = lock_of(&board, "musl", &bytes);
        let dir = scratch("sysroot");
        let sysroot = dir.join("root");
        fs::create_dir_all(sysroot.join("usr/lib")).unwrap();
        fs::write(sysroot.join("usr/lib/stale.so"), b"stale").unwrap();
        let unpack = |mirror: &Mirror| unpack_libraries(&board, &lock, mirror, &sysroot);
        mirror(Files::from([(url, bytes)]), &dir.join("cache"), unpack).unwrap();
        let relative = |path: PathBuf| path.strip_prefix(&sysroot).unwrap().to_owned();
        let mut found: Vec<_> = walk(&sysroot).into_iter().map(relative).collect();
        found.sort();
        assert_eq!(found, [PathBuf::from("lib/ld-musl-x86_64.so.1"), "usr/lib/libgcc_s.so.1".into()]);
        assert_eq!(fs::read(sysroot.join("usr/lib/libgcc_s.so.1")).unwrap(), b"gcc");
    }

    /// A library file goes in place of the package's if it matches its pin, and one that no
    /// package has is refused.
    #[test]
    fn a_library_file_takes_the_place_of_the_packages_file() {
        use crate::{apk::testing::package_of, lock::testing::{Files, lock_of, mirror}};
        let (bytes, _) = package_of("musl", &[("lib/ld-musl-x86_64.so.1", b"musl"), ("usr/lib/libgpu.so", b"theirs")]);
        let dir = scratch("library-file");
        fs::write(dir.join("ours.so"), b"our build").unwrap();
        let pack = |path: &str, pinned: &[u8]| {
            let (file, sha256) = (dir.join("ours.so"), apk::sha256_hex(pinned));
            let board: Board = toml::from_str(&format!(
                "arch = \"x86_64\"\nalpine = \"v3.24\"\nlibraries = [\"musl\"]\n\
                 [library_file.\"{path}\"]\nfile = \"{}\"\nsha256 = \"{sha256}\"\nrecipe = \"gpu\"\n",
                file.display()
            ))
            .unwrap();
            let (lock, url) = lock_of(&board, "musl", &bytes);
            let mut output = Output::Dir(dir.join("root"));
            mirror(Files::from([(url, bytes.clone())]), &dir.join("cache"), |mirror| {
                pack_libraries(&board, &lock, mirror, library_files(&board)?, &mut output, &mut |_| Ok(()))
            })
        };
        pack("usr/lib/libgpu.so", b"our build").unwrap();
        assert_eq!(fs::read(dir.join("root/usr/lib/libgpu.so")).unwrap(), b"our build");
        assert_eq!(fs::read(dir.join("root/lib/ld-musl-x86_64.so.1")).unwrap(), b"musl");
        let err = pack("usr/lib/libother.so", b"our build").unwrap_err().to_string();
        assert_eq!(err, "usr/lib/libother.so: no package of `libraries` has this file to replace");
        let err = pack("usr/lib/libgpu.so", b"another").unwrap_err().to_string();
        assert!(err.contains("; rebuild it with `just gpu`"), "{err}");
    }

    /// The files below `dir`.
    fn walk(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir)
            .unwrap()
            .flatten()
            .flat_map(|entry| match entry.path() {
                path if path.is_dir() => walk(&path),
                path => vec![path],
            })
            .collect()
    }

    /// Whatever its caller passes, a path that leaves the directory is refused, and a
    /// package's symlink in it is never written through: not by a file beneath it, nor
    /// by one at its own path.
    #[test]
    fn a_directory_is_never_written_outside_or_through_a_symlink() {
        let dir = scratch("symlinks");
        let outside = scratch("symlinks-outside");
        let mut output = Output::Dir(dir.join("root"));
        for path in ["../evil", "/evil", "a/../../evil", "./evil"] {
            let err = output.bytes(Path::new(path), b"evil").unwrap_err().to_string();
            assert!(err.ends_with(" is not a plain relative path"), "{path}: {err}");
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        output.symlink(Path::new("usr/lib"), &outside).unwrap();
        output.symlink(Path::new("etc/passwd"), &outside.join("passwd")).unwrap();
        for path in ["usr/lib/evil", "etc/passwd", "usr/lib/a/b"] {
            let err = output.bytes(Path::new(path), b"evil").unwrap_err().to_string();
            assert!(err.ends_with(" is a symlink"), "{path}: {err}");
            let err = output.symlink(Path::new(path), Path::new("/")).unwrap_err().to_string();
            assert!(err.ends_with(" is a symlink"), "{path}: {err}");
        }
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        output.bytes(Path::new("usr/bin/ok"), b"ok").unwrap();
        assert_eq!(fs::read(dir.join("root/usr/bin/ok")).unwrap(), b"ok");
    }

    /// The archive has each directory once, before what is in it, then the files and
    /// symlinks with their modes, numbered in order.
    #[test]
    fn the_archive_adds_each_directory_once() {
        let dir = scratch("cpio");
        let path = dir.join("initrd.cpio");
        let mut output = Output::cpio(&path).unwrap();
        output.file(Path::new("init"), 0o100755, &mut &b"daemon"[..], 6).unwrap();
        output.bytes(Path::new("etc/qdos/board"), b"a7z").unwrap();
        output.symlink(Path::new("etc/qdos/link"), Path::new("board")).unwrap();
        // Nothing at a path it has, nor below a file.
        for twice in ["init", "etc/qdos", "etc/qdos/link", "init/x"] {
            let err = output.bytes(Path::new(twice), b"again").unwrap_err().to_string();
            assert_eq!(err, format!("{twice}: the initrd has it already"));
        }
        output.finish().unwrap();
        let expected = [
            ("init", 0, 0o100755, &b"daemon"[..]),
            ("etc", 1, 0o40755, b""),
            ("etc/qdos", 2, 0o40755, b""),
            ("etc/qdos/board", 3, 0o100644, b"a7z"),
            ("etc/qdos/link", 4, 0o120777, b"board"),
        ];
        let entries = entries(&path);
        assert!(entries.iter().map(|(n, i, m, d)| (n.as_str(), *i, *m, &d[..])).eq(expected), "{entries:?}");
    }

    /// Each entry of the archive at `path`: its name, inode, mode and data.
    fn entries(path: &Path) -> Vec<(String, u32, u32, Vec<u8>)> {
        let bytes = fs::read(path).unwrap();
        let mut entries = vec![];
        let mut rest = &bytes[..];
        loop {
            let mut reader = cpio::NewcReader::new(rest).unwrap();
            if reader.entry().is_trailer() {
                return entries;
            }
            let entry = reader.entry();
            let (name, ino, mode) = (entry.name().to_owned(), entry.ino(), entry.mode());
            let mut data = vec![];
            reader.read_to_end(&mut data).unwrap();
            entries.push((name, ino, mode, data));
            rest = reader.finish().unwrap();
        }
    }

    /// A kernel tarball whose btrfs.ko is `btrfs`.
    fn kernel_tarball(btrfs: &[u8]) -> Vec<u8> {
        let dep = b"kernel/fs/btrfs/btrfs.ko:\nkernel/other.ko:\n";
        let files: [(&str, &[u8]); 5] = [
            ("k-1/Image", b"kernel"),
            ("k-1/lib/modules/1/modules.dep", dep),
            ("k-1/lib/modules/1/kernel/fs/btrfs/btrfs.ko", btrfs),
            ("k-1/lib/modules/1/kernel/other.ko", b"\x7fELF other"),
            ("k-1/config", b"CONFIG_BTRFS_FS=m\n"),
        ];
        crate::apk::testing::member(&files)
    }

    /// The `url`, `size` and `sha256` lines of a profile that pin `bytes` at `url` of the test
    /// mirror.
    fn pin(url: &str, bytes: &[u8]) -> String {
        format!("url = \"{}{url}\"\nsize = {}\nsha256 = \"{}\"\n", crate::lock::testing::PINNED, bytes.len(), apk::sha256_hex(bytes))
    }

    /// A board that loads btrfs, with `rest`.
    fn board(rest: &str) -> Board {
        let profile = format!(
            "arch = \"aarch64\"\nmodules = [\"btrfs\"]\n{rest}\
             [boot]\nimage = \"a.img\"\nkernel = \"Image\"\ncmdline = \"\"\nfirst_partition = 2048\n"
        );
        toml::from_str(&profile).unwrap()
    }

    /// The initrd's files, each with its contents, and the kernel.
    type Packed = (Vec<(String, Vec<u8>)>, Vec<u8>);

    /// `board`'s packages packed, in the scratch directory `name`, from a mirror that
    /// serves `served`.
    fn pack(name: &str, board: &Board, served: &crate::lock::testing::Files) -> Result<Packed> {
        use crate::lock::testing::{empty_lock, mirror};
        let dir = scratch(name);
        let path = dir.join("initrd.cpio");
        let mut output = Output::cpio(&path).unwrap();
        mirror(served.clone(), &dir.join("cache"), |mirror| {
            pack_packages(board, Path::new("b.toml"), &empty_lock(board), mirror, &mut output, &dir, &mut |_| Ok(()))
        })?;
        output.finish()?;
        let files = entries(&path).into_iter().filter(|(_, _, mode, _)| mode & 0o170000 != 0o040000);
        Ok((files.map(|(name, _, _, data)| (name, data)).collect(), fs::read(dir.join("Image"))?))
    }

    /// Of a tarball, only the kernel, to the output directory, and the selected
    /// modules, with their order, go into the image; a board's file goes into the
    /// initrd. Two tarballs that give one kernel, and a file at a path the initrd has,
    /// are refused.
    #[test]
    fn a_tarball_and_a_file_are_packed() {
        use crate::{
            lock::testing::{Files, PINNED},
            modules::testing::module,
        };
        let btrfs = module(&[]);
        let (tarball, firmware) = (kernel_tarball(&btrfs), b"firmware".to_vec());
        let profile = |rest: &str| {
            let (tarball, firmware) = (pin("k.tar.gz", &tarball), pin("fw.bin", &firmware));
            board(&format!("[[tarball]]\n{tarball}[[file]]\n{firmware}path = \"lib/firmware/fw.bin\"\n{rest}"))
        };
        let served = Files::from([(format!("{PINNED}k.tar.gz"), tarball.clone()), (format!("{PINNED}fw.bin"), firmware.clone())]);

        let (files, kernel) = pack("pack", &profile(""), &served).unwrap();
        let files: Vec<_> = files.iter().map(|(name, data)| (name.as_str(), &data[..])).collect();
        assert_eq!(files, [("lib/modules/btrfs.ko", &*btrfs), ("lib/modules/order", b"btrfs\n"), ("lib/firmware/fw.bin", b"firmware")]);
        assert_eq!(kernel, b"kernel");

        let twice = profile(&format!("[[tarball]]\n{}", pin("k.tar.gz", &tarball)));
        assert_eq!(pack("pack", &twice, &served).err().unwrap().to_string(), "Image: two packages give it");
        let order = profile(&format!("[[file]]\n{}path = \"lib/modules/order\"\n", pin("fw.bin", &firmware)));
        assert_eq!(pack("pack", &order, &served).err().unwrap().to_string(), "lib/modules/order: the initrd has it already");
    }

    /// A kernel file goes in place of the package's kernel, if the package's modules load in it.
    #[test]
    fn a_kernel_file_takes_the_place_of_the_packages_kernel() {
        use crate::{
            lock::testing::{Files, PINNED},
            modules::testing::module,
        };
        let tarball = kernel_tarball(&module(&[(".modinfo", b"\0vermagic=1.0-k SMP\0")]));
        let served = Files::from([(format!("{PINNED}k.tar.gz"), tarball.clone())]);
        let file = scratch("kernel-file").join("Image");
        let pack = |built: &[u8]| {
            fs::write(&file, built).unwrap();
            let mut board = board(&format!("[[tarball]]\n{}", pin("k.tar.gz", &tarball)));
            let sha256 = apk::sha256_hex(built).try_into().unwrap();
            board.boot.as_mut().unwrap().kernel_file = Some(BuiltFile { file: file.clone(), sha256, recipe: "kernel".into() });
            pack("pack-kernel", &board, &served)
        };
        let ours = b"ours\x001.0-k SMP\0";
        assert_eq!(pack(ours).unwrap().1, ours);
        let error = format!(
            "{}: it hasn't the vermagic of the package's modules, \"1.0-k SMP\"; rebuild it with `just kernel` for the profile's kernel",
            file.display()
        );
        assert_eq!(pack(b"1.0-j SMP\0").err().unwrap().to_string(), error);
    }

    /// A module file goes in place of the package's module, and an extra module with them, if
    /// it matches its pin and is built for the same kernel; if not, the error names the file
    /// and what to do. Both go without their debug information.
    #[test]
    fn a_module_file_takes_the_place_of_the_packages_module_and_an_extra_one_comes_with_them() {
        use crate::{
            lock::testing::{Files, PINNED},
            modules::testing::module,
        };
        let btrfs = module(&[(".modinfo", b"\0license=GPL\0vermagic=1.0-k SMP\0")]);
        let ours = module(&[(".modinfo", b"\0depends=\0vermagic=1.0-k SMP\0"), (".debug_info", b"types")]);
        let others = module(&[(".modinfo", b"\0depends=\0vermagic=1.0-j SMP\0")]);
        let packed = modules::without_debug(&ours).unwrap();
        assert_ne!(packed, ours);
        let tarball = kernel_tarball(&btrfs);
        let served = Files::from([(format!("{PINNED}k.tar.gz"), tarball.clone())]);
        let module_file = |file: &Path, bytes: &[u8]| {
            let (file, sha256) = (file.display(), apk::sha256_hex(bytes));
            let module = format!("[module_file.btrfs]\nfile = \"{file}\"\nsha256 = \"{sha256}\"\nrecipe = \"btrfs_ko\"\n");
            board(&format!("[[tarball]]\n{}{module}", pin("k.tar.gz", &tarball)))
        };
        let extra = |file: &Path, bytes: &[u8]| {
            let mut board = module_file(file, bytes);
            let wlan = || "wlan".to_owned().try_into().unwrap();
            board.modules.as_mut().unwrap().push(wlan());
            board.extra_modules = std::mem::take(&mut board.module_files).into_values().map(|file| (wlan(), file)).collect();
            board
        };
        let dir = scratch("module-file");
        let (built, other, missing) = (dir.join("built.ko"), dir.join("other.ko"), dir.join("missing.ko"));
        fs::write(&built, &ours).unwrap();
        fs::write(&other, &others).unwrap();

        let (files, _) = pack("pack-module", &module_file(&built, &ours), &served).unwrap();
        let file = |name: &str| files.iter().find(|(n, _)| n == name).map(|(_, data)| &data[..]);
        assert_eq!((file("lib/modules/btrfs.ko"), file("lib/modules/order")), (Some(&*packed), Some(&b"btrfs\n"[..])));
        let (files, _) = pack("pack-module", &extra(&built, &ours), &served).unwrap();
        let files: Vec<_> = files.iter().map(|(name, data)| (name.as_str(), &data[..])).collect();
        assert_eq!(files, [("lib/modules/btrfs.ko", &*btrfs), ("lib/modules/wlan.ko", &*packed), ("lib/modules/order", b"btrfs\nwlan\n")]);

        let wrong_kernel = "its vermagic is \"1.0-j SMP\", that of the package's modules \"1.0-k SMP\"; \
                            rebuild it with `just btrfs_ko` for the profile's kernel";
        for (board, file, hint) in [
            (module_file(&missing, &ours), &missing, "; `just btrfs_ko` builds it"),
            (module_file(&built, &others), &built, "; rebuild it with `just btrfs_ko`, or update the pin if the recipe or its inputs changed"),
            (module_file(&other, &others), &other, wrong_kernel),
            (extra(&other, &others), &other, wrong_kernel),
        ] {
            let err = pack("pack-module", &board, &served).err().unwrap().to_string();
            assert!(err.starts_with(&format!("{}: ", file.display())) && err.ends_with(hint), "{err}");
        }
    }
}

