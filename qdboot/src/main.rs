use color_eyre::Result;
use std::{path::PathBuf, process::exit, str::FromStr, thread::spawn};

mod apk;
mod tui;

fn main() -> Result<()> {
    color_eyre::install()?;
    let mut args = pico_args::Arguments::from_env();

    let target: Option<String> = args.opt_value_from_str("--target")?;
    let patch_path: Option<PathBuf> = args.opt_value_from_str("--patch")?;
    let extra_bins: Vec<PathBuf> = args
        .values_from_str("--bin")
        .unwrap_or_default();
    let extra_dirs: Vec<String> = args
        .values_from_str("--dir")
        .unwrap_or_default();

    if let Some(cpio_path) = patch_path {
        return installer::patch_initrd(cpio_path, extra_bins, extra_dirs);
    }

    let init_path: PathBuf = args
        .free_from_str()
        .expect("Usage: qdboot [--target <Target>] [--bin <path>]... [--dir <src>:<dest>]... <init-binary>");

    if let Some(target_name) = target {
        run_headless(init_path, &target_name, extra_bins, extra_dirs)
    } else {
        run_interactive(init_path, extra_bins, extra_dirs)
    }
}

fn run_headless(init_path: PathBuf, target_name: &str, extra_bins: Vec<PathBuf>, extra_dirs: Vec<String>) -> Result<()> {
    use tui::Field;
    let target = target::Target::from_str(target_name)
        .unwrap_or_else(|_| panic!("Unknown target: {target_name}"));

    let config = tui::Fields::from([
        (Field::Target, target.as_ref().to_string()),
        (Field::OutDir, "./out".into()),
        (Field::User, "user".into()),
    ]);

    let (qboot, _) = installer::QDboot::new(init_path, extra_bins, extra_dirs)?;
    qboot.install(&config)
}

fn run_interactive(init_path: PathBuf, extra_bins: Vec<PathBuf>, extra_dirs: Vec<String>) -> Result<()> {
    let (qboot, updates) = installer::QDboot::new(init_path, extra_bins, extra_dirs)?;

    let (mut app, start) = tui::App::new(updates);
    let _ = spawn(move || {
        let config = start.recv().expect("UI start");
        qboot.install(&config).expect("ok")
    });

    let code = match ratatui::run(|terminal| app.run(terminal))? {
        tui::ExitStatus::Cancelled => 130,
        tui::ExitStatus::Done => 0,
    };
    exit(code)
}

pub mod installer {
    use color_eyre::Result;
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
        str::FromStr,
        sync::mpsc::{self, Receiver, Sender},
    };
    use strum::EnumProperty;

    use crate::{
        apk,
        target::Target,
        tui::{Field, Fields},
    };

    pub struct QDboot {
        init_binary: PathBuf,
        extra_bins: Vec<PathBuf>,
        extra_dirs: Vec<(PathBuf, PathBuf)>,
        updater: Sender<Update>,
    }

    impl QDboot {
        pub fn new(
            init_binary: PathBuf,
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
                    extra_bins,
                    extra_dirs,
                    updater: tx,
                },
                rx,
            ))
        }

        pub fn install(self, config: &Fields) -> Result<()> {
            let out_dir = config
                .get(&Field::OutDir)
                .map(PathBuf::from)
                .expect("outdir");
            if out_dir.exists() {
                fs::remove_dir_all(&out_dir)?;
            }
            fs::create_dir(&out_dir)?;

            let target = config
                .get(&Field::Target)
                .and_then(|t| Target::from_str(t).ok())
                .expect("target");
            let container = matches!(target, Target::Container);

            // Install init binary: copy to dir or add to archive
            let mut archive = if container {
                fs::copy(&self.init_binary, out_dir.join("init"))?;
                let _ = self.updater.send(Update::File("init".into()));
                None
            } else {
                let mut out = BufWriter::new(File::create(out_dir.join("initrd.cpio"))?);
                let mut ino = 0u32;
                let mut file = File::open(&self.init_binary)?;
                let size = file.metadata()?.size();
                Self::save_file_to_archive(
                    &mut out,
                    Path::new("init"),
                    &mut ino,
                    0o100755,
                    &mut file,
                    size,
                )?;
                let _ = self.updater.send(Update::File("init".into()));
                Some((out, ino, HashSet::new()))
            };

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
                            Self::copy_to_dir(&out_dir, &archive_path, &mut file)?;
                        }
                        let _ = self.updater.send(Update::File(archive_path));
                    }
                }
            }

            // Process packages
            let arch = target.get_str("arch").expect("target arch");
            for pkg in target.packages() {
                let mut package = apk::fetch_package(arch, pkg)?;
                package.process_entries(|path, entry| {
                    if let Some(fname) = path.file_name()
                        && fname.to_str().unwrap().starts_with('.')
                    {
                        let _ = self.updater.send(Update::Ignored(path));
                        return Ok(());
                    }
                    match entry {
                        apk::Entry::File(mut file) => {
                            if let Some((ref mut out, ref mut ino, ref mut parents)) = archive {
                                if let Ok(boot_file) = path.strip_prefix("boot/") {
                                    Self::copy_to_dir(&out_dir, boot_file, &mut file)?;
                                    let _ = self.updater.send(Update::BootFile(boot_file.into()));
                                } else {
                                    let mode = file.header().mode()?;
                                    let size = file.size();
                                    Self::create_parent_dirs(out, &path, ino, mode, parents)?;
                                    Self::save_file_to_archive(out, &path, ino, mode, &mut file, size)?;
                                    let _ = self.updater.send(Update::File(path));
                                }
                            } else {
                                Self::copy_to_dir(&out_dir, &path, &mut file)?;
                                let _ = self.updater.send(Update::File(path));
                            }
                        }
                        apk::Entry::Symlink { target } => {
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
            }

            // Fetch postmarketOS packages (e.g. u-boot firmware)
            for pkg in target.pmos_packages() {
                let mut package = apk::fetch_pmos_package(arch, pkg)?;
                package.process_entries(|path, entry| {
                    if let apk::Entry::File(mut file) = entry {
                        // Extract firmware files directly to out_dir
                        Self::copy_to_dir(&out_dir, &path, &mut file)?;
                        let _ = self.updater.send(Update::File(path));
                    }
                    Ok(())
                })?;
            }

            if let Some((out, _, _)) = archive {
                trailer(out)?;
            }

            if !container {
                Self::create_disk_image(&out_dir, target, &self.updater)?;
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

    impl QDboot {
        fn create_disk_image(out_dir: &Path, target: Target, updater: &Sender<Update>) -> Result<()> {
            use std::process::{Command, Stdio};

            let raw_path = out_dir.join("qdos.raw");

            fn run(cmd: &mut Command) -> Result<()> {
                let status = cmd.stdout(Stdio::null()).stderr(Stdio::null()).status()?;
                if !status.success() {
                    return Err(io::Error::other(format!("{cmd:?} failed")).into());
                }
                Ok(())
            }

            if target.is_qemu() {
                // Simple raw btrfs image converted to qcow2
                let disk_path = out_dir.join("qdos.qcow2");
                let _ = updater.send(Update::File("qdos.qcow2".into()));

                run(Command::new("truncate").args(["-s", "512M"]).arg(&raw_path))?;
                run(Command::new("mkfs.btrfs").args(["-f", "-L", "qdos"]).arg(&raw_path))?;
                run(Command::new("qemu-img")
                    .args(["convert", "-f", "raw", "-O", "qcow2"])
                    .arg(&raw_path)
                    .arg(&disk_path))?;
                fs::remove_file(&raw_path)?;
            } else {
                // Real hardware: GPT-partitioned raw image
                // Layout: [firmware gap] [boot partition (fat32)] [data partition (btrfs)]
                let disk_path = out_dir.join("qdos.img");
                let _ = updater.send(Update::File("qdos.img".into()));

                let boot_start = target.boot_part_start(); // sectors
                let boot_size_mb = 128u64;
                let boot_sectors = boot_size_mb * 1024 * 1024 / 512;
                let data_start = boot_start + boot_sectors;
                let total_mb = boot_size_mb + 512 + (boot_start * 512 / 1024 / 1024) + 1;

                // Create the raw image
                run(Command::new("truncate")
                    .args(["-s", &format!("{total_mb}M")])
                    .arg(&disk_path))?;

                // Embed firmware before partitioning (writes to gap before first partition)
                if let Some((firmware_path, offset)) = target.embed_firmware() {
                    let src = out_dir.join(firmware_path);
                    if src.exists() {
                        run(Command::new("dd")
                            .args([
                                &format!("if={}", src.display()),
                                &format!("of={}", disk_path.display()),
                                &format!("seek={offset}"),
                                "bs=1",
                                "conv=notrunc",
                            ]))?;
                    }
                }

                // Create GPT partition table with boot + data partitions
                let sgdisk_args = [
                    format!("-n1:{boot_start}:+{boot_size_mb}M"),
                    "-t1:EF00".into(), // EFI System / boot
                    "-c1:boot".into(),
                    format!("-n2:{data_start}:0"),
                    "-t2:8300".into(), // Linux filesystem
                    "-c2:qdos".into(),
                ];
                run(Command::new("sgdisk")
                    .args(sgdisk_args.iter().map(|s| s.as_str()))
                    .arg(&disk_path))?;

                // Format partitions via loop device
                let loop_out = std::process::Command::new("losetup")
                    .args(["--find", "--show", "--partscan"])
                    .arg(&disk_path)
                    .output()?;
                if !loop_out.status.success() {
                    return Err(io::Error::other("losetup failed").into());
                }
                let loop_dev = String::from_utf8_lossy(&loop_out.stdout).trim().to_string();

                let boot_part = format!("{loop_dev}p1");
                let data_part = format!("{loop_dev}p2");

                let cleanup = |loop_dev: &str| -> Result<()> {
                    run(Command::new("losetup").args(["-d", loop_dev]))?;
                    Ok(())
                };

                // Format boot as FAT32 and copy kernel + DTBs
                if let Err(e) = run(Command::new("mkfs.fat").args(["-F32", "-n", "BOOT", &boot_part])) {
                    let _ = cleanup(&loop_dev);
                    return Err(e);
                }

                // Mount boot partition, copy kernel + DTBs
                let boot_mount = out_dir.join("_boot_mount");
                fs::create_dir_all(&boot_mount)?;
                if let Err(e) = (|| -> Result<()> {
                    run(Command::new("mount").arg(&boot_part).arg(&boot_mount))?;

                    // Copy vmlinuz
                    for entry in fs::read_dir(out_dir)? {
                        let entry = entry?;
                        let name = entry.file_name();
                        let name_str = name.to_string_lossy();
                        if name_str.starts_with("vmlinuz") {
                            fs::copy(entry.path(), boot_mount.join(&name))?;
                        }
                    }
                    // Copy DTBs directory if present
                    let dtbs_dir = out_dir.join("dtbs-lts");
                    if !dtbs_dir.exists() {
                        // Try dtbs-virt, dtbs-rpi etc.
                        for entry in fs::read_dir(out_dir)? {
                            let entry = entry?;
                            let name = entry.file_name();
                            if name.to_string_lossy().starts_with("dtbs") && entry.path().is_dir() {
                                Self::copy_dir_recursive(&entry.path(), &boot_mount.join(&name))?;
                                break;
                            }
                        }
                    } else {
                        Self::copy_dir_recursive(&dtbs_dir, &boot_mount.join("dtbs-lts"))?;
                    }
                    // Copy initrd
                    let initrd = out_dir.join("initrd.cpio");
                    if initrd.exists() {
                        fs::copy(&initrd, boot_mount.join("initrd.cpio"))?;
                    }
                    // Generate extlinux.conf for u-boot
                    let extlinux_dir = boot_mount.join("extlinux");
                    fs::create_dir_all(&extlinux_dir)?;
                    let mut conf = format!(
                        "DEFAULT qdos\nLABEL qdos\n  KERNEL /{}\n  INITRD /initrd.cpio\n  APPEND {}\n",
                        target.kernel_filename(),
                        target.cmdline(),
                    );
                    if let Some(dtb) = target.dtb_path() {
                        conf.push_str(&format!("  FDT /{dtb}\n"));
                    }
                    fs::write(extlinux_dir.join("extlinux.conf"), conf)?;

                    run(Command::new("umount").arg(&boot_mount))?;
                    Ok(())
                })() {
                    let _ = run(Command::new("umount").arg(&boot_mount));
                    let _ = cleanup(&loop_dev);
                    fs::remove_dir_all(&boot_mount).ok();
                    return Err(e);
                }
                fs::remove_dir_all(&boot_mount).ok();

                // Format data partition as btrfs
                if let Err(e) = run(Command::new("mkfs.btrfs").args(["-f", "-L", "qdos", &data_part])) {
                    let _ = cleanup(&loop_dev);
                    return Err(e);
                }

                cleanup(&loop_dev)?;
            }

            Ok(())
        }

        fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), io::Error> {
            fs::create_dir_all(dst)?;
            for entry in fs::read_dir(src)? {
                let entry = entry?;
                let dest = dst.join(entry.file_name());
                if entry.path().is_dir() {
                    Self::copy_dir_recursive(&entry.path(), &dest)?;
                } else {
                    fs::copy(entry.path(), dest)?;
                }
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
        cpio_path: PathBuf,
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
        let existing = fs::read(&cpio_path)?;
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

        let mut out = BufWriter::new(File::create(&cpio_path)?);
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

// Supported targets and the alpine packages we need to install for each
mod target {
    use strum::{AsRefStr, EnumProperty, EnumString, VariantArray};

    #[derive(Default, Clone, Copy, EnumString, VariantArray, EnumProperty, AsRefStr)]
    pub enum Target {
        #[default]
        #[strum(props(arch = "x86_64"))]
        Container,
        #[strum(props(arch = "aarch64"))]
        Qemu,
        #[strum(props(arch = "x86_64"))]
        QemuX86,
        #[strum(props(arch = "aarch64"))]
        RpiZero2W,
        #[strum(props(arch = "aarch64"))]
        Librem5,
    }

    impl Target {
        pub fn is_qemu(self) -> bool {
            matches!(self, Target::Qemu | Target::QemuX86)
        }

        /// postmarketOS packages needed for this target (u-boot, device firmware).
        pub fn pmos_packages(&self) -> &'static [&'static str] {
            match self {
                Target::Librem5 => &["u-boot-librem5"],
                _ => &[],
            }
        }

        /// Firmware to embed raw into the disk image before the first partition.
        /// Returns (file_path_inside_package, offset_in_bytes).
        /// Based on postmarketOS deviceinfo `sd_embed_firmware` field.
        pub fn embed_firmware(&self) -> Option<(&'static str, u64)> {
            match self {
                // phone-boot.img at sector 33, step size 1024 bytes
                Target::Librem5 => Some(("usr/share/u-boot/librem5/phone-boot.img", 33 * 1024)),
                _ => None,
            }
        }

        /// Sector offset where the boot partition starts (512-byte sectors).
        /// postmarketOS deviceinfo `boot_part_start` field.
        pub fn boot_part_start(&self) -> u64 {
            match self {
                Target::Librem5 => 4096,  // 2MB
                _ => 2048,                // 1MB (default)
            }
        }

        /// Kernel filename as installed by the Alpine package.
        pub fn kernel_filename(&self) -> &'static str {
            match self {
                Target::RpiZero2W => "vmlinuz-rpi",
                Target::Librem5 => "vmlinuz-lts",
                _ => "vmlinuz-virt",
            }
        }

        /// DTB path relative to the boot partition root.
        pub fn dtb_path(&self) -> Option<&'static str> {
            match self {
                Target::Librem5 => Some("dtbs-lts/freescale/imx8mq-librem5-r4.dtb"),
                Target::RpiZero2W => Some("dtbs-rpi/broadcom/bcm2710-rpi-zero-2-w.dtb"),
                _ => None,
            }
        }

        /// Kernel command line arguments.
        pub fn cmdline(&self) -> &'static str {
            match self {
                Target::Librem5 => "quiet console=ttymxc0,115200 vt.global_cursor_default=0",
                Target::RpiZero2W => "quiet console=ttyS1,115200 vt.global_cursor_default=0",
                Target::Qemu => "quiet console=ttyAMA0 vt.global_cursor_default=0",
                Target::QemuX86 => "quiet console=ttyS0 vt.global_cursor_default=0",
                Target::Container => "",
            }
        }

        const COMMON: &[&str] = &[
            // "alpine-baselayout-data",
        ];

        /// Runtime libraries needed by qdos-ui-system (Slint linuxkms + femtovg)
        const UI_RUNTIME: &[&str] = &[
            "musl",               // dynamic linker
            "libstdc++",          // C++ runtime (mesa gallium)
            "libgcc",             // GCC runtime
            "libxkbcommon",       // keyboard maps
            "libinput-libs",      // input devices
            "eudev-libs",         // libudev
            "libevdev",           // evdev (libinput dep)
            "mtdev",              // multitouch (libinput dep)
            "libexpat",           // XML parsing
            "zlib",               // compression (mesa dep)
            "libdrm",             // DRM userspace
            // fonts embedded in binary, no fontconfig/freetype packages needed
            // Mesa (FemtoVG OpenGL needs EGL/GBM)
            "mesa",               // base mesa (dri_gbm.so)
            "mesa-gbm",           // GBM buffer management
            "mesa-dri-gallium",   // DRI drivers
            "mesa-egl",           // EGL
            "mesa-gl",            // OpenGL ES
            "llvm21-libs",        // LLVM (gallium backend)
            "spirv-tools",        // SPIR-V
            "libelf",             // ELF (LLVM dep)
            "libxml2",            // XML (mesa dep)
            "xz-libs",            // LZMA
            "zstd-libs",          // Zstd
            "libffi",             // FFI
            "libxcb",             // X11 protocol (mesa dep)
            "libx11",             // X11 (mesa dep)
            "libxau",             // X11 auth
            "libxdmcp",           // X11 display manager
            "libmd",              // message digest
            "libbsd",             // BSD compat
            "libpciaccess",       // PCI access
            "hwdata-pci",         // PCI IDs
            "libxshmfence",       // X shared memory fence
            // Compositor + keyboard
            "xkeyboard-config",   // XKB keyboard layouts
            "wayland-libs-server", // libwayland-server
            "wayland-libs-client", // libwayland-client
            "wayland-libs-egl",   // libwayland-egl (EGL ↔ Wayland surface bridge)
            "vulkan-loader",      // libvulkan.so.1
        ];

        /// QEMU-only: wgpu can't discover virgl (surfaceless EGL enumeration),
        /// so we use lavapipe (software Vulkan) for client rendering.
        /// Not installed on real hardware — native GPU Vulkan is used instead.
        const QEMU_EXTRAS: &[&str] = &[
            "mesa-vulkan-swrast", // lavapipe ICD
        ];

        pub fn packages(&self) -> impl Iterator<Item = &'static str> {
            let (base_pkgs, ui, extras): (&[&str], &[&str], &[&str]) = match self {
                Target::Container => (&[], &[], &[]),
                Target::Qemu | Target::QemuX86 => (
                    &["linux-virt"], Self::UI_RUNTIME, Self::QEMU_EXTRAS,
                ),
                Target::RpiZero2W => (&[
                    "linux-rpi",
                    "linux-firmware-brcm",
                ], Self::UI_RUNTIME, &[]),
                Target::Librem5 => (&[
                    "linux-lts",
                    "linux-firmware-imx",
                    "linux-firmware-brcm",
                    "linux-firmware-nxp",
                ], Self::UI_RUNTIME, &[]),
            };

            Self::COMMON
                .iter()
                .copied()
                .chain(base_pkgs.iter().copied())
                .chain(ui.iter().copied())
                .chain(extras.iter().copied())
        }
    }
}
