use color_eyre::Result;
use std::{path::PathBuf, process::exit, str::FromStr, thread::spawn};

mod apk;
mod tui;

fn main() -> Result<()> {
    color_eyre::install()?;
    let mut args = pico_args::Arguments::from_env();

    let target: Option<String> = args.opt_value_from_str("--target")?;
    let extra_bins: Vec<PathBuf> = args
        .values_from_str("--bin")
        .unwrap_or_default();
    let init_path: PathBuf = args
        .free_from_str()
        .expect("Usage: qdboot [--target <Target>] [--bin <path>]... <init-binary>");

    if let Some(target_name) = target {
        run_headless(init_path, &target_name, extra_bins)
    } else {
        run_interactive(init_path, extra_bins)
    }
}

fn run_headless(init_path: PathBuf, target_name: &str, extra_bins: Vec<PathBuf>) -> Result<()> {
    use tui::Field;
    let target = target::Target::from_str(target_name)
        .unwrap_or_else(|_| panic!("Unknown target: {target_name}"));

    let config = tui::Fields::from([
        (Field::Target, target.as_ref().to_string()),
        (Field::OutDir, "./out".into()),
        (Field::User, "user".into()),
    ]);

    let (qboot, _) = installer::QDboot::new(init_path, extra_bins)?;
    qboot.install(&config)
}

fn run_interactive(init_path: PathBuf, extra_bins: Vec<PathBuf>) -> Result<()> {
    let (qboot, updates) = installer::QDboot::new(init_path, extra_bins)?;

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
        updater: Sender<Update>,
    }

    impl QDboot {
        pub fn new(init_binary: PathBuf, extra_bins: Vec<PathBuf>) -> io::Result<(Self, Receiver<Update>)> {
            let (tx, rx) = mpsc::channel();
            Ok((
                Self {
                    init_binary,
                    extra_bins,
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

            if let Some((out, _, _)) = archive {
                trailer(out)?;
            }

            if matches!(target, Target::Qemu | Target::QemuX86) {
                Self::create_disk_image(&out_dir, &self.updater)?;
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
        fn create_disk_image(out_dir: &Path, updater: &Sender<Update>) -> Result<()> {
            use std::process::{Command, Stdio};

            let disk_path = out_dir.join("qdos.qcow2");
            let raw_path = out_dir.join("qdos.raw");

            let _ = updater.send(Update::File("qdos.qcow2".into()));

            let quiet = || Stdio::null();

            let status = Command::new("truncate")
                .args(["-s", "512M"])
                .arg(&raw_path)
                .stdout(quiet())
                .stderr(quiet())
                .status()?;
            if !status.success() {
                return Err(io::Error::other("truncate failed").into());
            }

            let status = Command::new("mkfs.btrfs")
                .args(["-f", "-L", "qdos"])
                .arg(&raw_path)
                .stdout(quiet())
                .stderr(quiet())
                .status()?;
            if !status.success() {
                return Err(io::Error::other("mkfs.btrfs failed").into());
            }

            let status = Command::new("qemu-img")
                .args(["convert", "-f", "raw", "-O", "qcow2"])
                .arg(&raw_path)
                .arg(&disk_path)
                .stdout(quiet())
                .stderr(quiet())
                .status()?;
            if !status.success() {
                return Err(io::Error::other("qemu-img convert failed").into());
            }

            fs::remove_file(&raw_path)?;
            Ok(())
        }
    }

    pub enum Update {
        BootFile(PathBuf),
        File(PathBuf),
        Ignored(PathBuf),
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
    }

    impl Target {
        const COMMON: &[&str] = &[
            // "alpine-baselayout-data",
        ];

        /// Runtime libraries needed by qdos-ui-system (Slint linuxkms + skia-vulkan)
        const UI_RUNTIME: &[&str] = &[
            "musl",               // dynamic linker
            "libstdc++",          // C++ runtime (Skia)
            "libgcc",             // GCC runtime
            "fontconfig",         // font discovery
            "freetype",           // font rendering
            "libxkbcommon",       // keyboard maps
            "libinput-libs",      // input devices
            "eudev-libs",         // libudev
            "libevdev",           // evdev (libinput dep)
            "mtdev",              // multitouch (libinput dep)
            "libexpat",           // XML parsing (fontconfig dep)
            "zlib",               // compression
            "libbz2",             // compression (freetype dep)
            "libpng",             // PNG (freetype dep)
            "brotli-libs",        // brotli decompression (freetype dep)
            "font-dejavu",        // fonts (fontconfig needs at least one)
            "mesa-vulkan-swrast", // software Vulkan (works in QEMU without GPU passthrough)
            "vulkan-loader",      // libvulkan.so
            // Compositor deps (smithay)
            // Mesa stack (compositor needs EGL/GBM/DRI)
            "mesa",               // base mesa (dri_gbm.so, libgallium)
            "mesa-gbm",           // GBM buffer management
            "mesa-dri-gallium",   // DRI drivers (virtio, swrast, etc.)
            "mesa-egl",           // EGL
            "mesa-gl",            // OpenGL ES
            // Mesa transitive deps
            "llvm21-libs",        // LLVM (gallium backend)
            "spirv-tools",        // SPIR-V (shader compilation)
            "libelf",             // ELF parsing (LLVM dep)
            "libxml2",            // XML (mesa dep)
            "xz-libs",            // LZMA (libxml2 dep)
            "zstd-libs",          // Zstd (LLVM dep)
            "libffi",             // FFI (LLVM dep)
            "libxcb",             // X11 protocol (mesa dep)
            "libx11",             // X11 (mesa dep)
            "libxau",             // X11 auth
            "libxdmcp",           // X11 display manager
            "libmd",              // message digest (libbsd dep)
            "libbsd",             // BSD compat (libxdmcp dep)
            "libpciaccess",       // PCI access (libdrm dep)
            "hwdata-pci",         // PCI IDs
            "libxshmfence",       // X shared memory fence
            "libdrm",             // DRM userspace library
            "wayland-libs-client", // libwayland-client (EGL dep)
            "wayland-libs-server", // libwayland-server (compositor)
            "xkeyboard-config",   // XKB keyboard layouts
        ];

        pub fn packages(&self) -> impl Iterator<Item = &'static str> {
            let (base_pkgs, ui): (&[&str], &[&str]) = match self {
                Target::Container => (&[], &[]),
                Target::Qemu | Target::QemuX86 => (&["linux-virt"], Self::UI_RUNTIME),
            };

            Self::COMMON
                .iter()
                .copied()
                .chain(base_pkgs.iter().copied())
                .chain(ui.iter().copied())
        }
    }
}
