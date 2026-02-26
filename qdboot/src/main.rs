use color_eyre::Result;
use std::{path::PathBuf, process::exit, thread::spawn};

mod apk;
mod tui;

fn main() -> Result<()> {
    color_eyre::install()?;

    let mut args = std::env::args().skip(1);
    let init_path = args.next().map(PathBuf::from).expect("Init binary path");
    let rootfs_only = args.next().map(|f| f == "--rootfs-only").unwrap_or(false);

    let (qboot, updates) = installer::QDboot::new(init_path, rootfs_only)?;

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
        rootfs_only: bool,
        updater: Sender<Update>,
    }

    impl QDboot {
        pub fn new(
            init_binary: PathBuf,
            rootfs_only: bool,
        ) -> io::Result<(Self, Receiver<Update>)> {
            let (tx, rx) = mpsc::channel();
            Ok((
                Self {
                    init_binary,
                    rootfs_only,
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
            let rootfs_only = self.rootfs_only || matches!(target, Target::Container);
            if rootfs_only {
                let init = out_dir.join("init");
                fs::copy(self.init_binary, &init)?;
                let _ = self.updater.send(Update::File(init));
                return Ok(());
            }

            let mut out = BufWriter::new(File::create(out_dir.join("initrd.cpio"))?);
            let mut ino = 0u32;
            let mut parents = HashSet::new();
            {
                let mut file = File::open(self.init_binary)?;
                let init_file = Path::new("init");
                let size = file.metadata()?.size();
                Self::save_file_to_archive(
                    &mut out, init_file, &mut ino, 0o100755, &mut file, size,
                )?;
                let _ = self.updater.send(Update::File(init_file.into()));
            }

            // Process packages and add files to archive
            let arch = target.get_str("arch").expect("target arch");
            for pkg in target.packages() {
                let mut package = apk::fetch_package(arch, pkg)?;
                package.process_files(|path, mut file| {
                    if let Some(file) = path.file_name()
                        && file.to_str().unwrap().starts_with('.')
                    {
                        let _ = self.updater.send(Update::Ignored(path));
                        return Ok(());
                    }
                    let size = file.size();
                    if let Ok(boot_file) = path.strip_prefix("boot/") {
                        let path = out_dir.join(boot_file);
                        if let Some(parent) = path.parent() {
                            fs::create_dir_all(parent)?;
                        }
                        let mut out_file = BufWriter::new(File::create(&path)?);
                        io::copy(&mut file, &mut out_file)?;
                        let _ = self.updater.send(Update::BootFile(boot_file.into()));
                        Ok(())
                    } else {
                        let mode = file.header().mode()?;
                        Self::create_parent_dirs(&mut out, &path, &mut ino, mode, &mut parents)?;
                        Self::save_file_to_archive(
                            &mut out, &path, &mut ino, mode, &mut file, size,
                        )?;
                        let _ = self.updater.send(Update::File(path));
                        Ok(())
                    }
                })?;
            }
            trailer(out)?;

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
    }

    impl Target {
        pub fn packages(&self) -> &[&str] {
            match self {
                Target::Container => &[],
                Target::Qemu => &["linux-virt"],
            }
        }
    }
}
