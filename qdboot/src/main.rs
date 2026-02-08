// Playing with nightly features :)
#![allow(incomplete_features)]
#![feature(variant_count, file_buffered, generic_const_exprs, split_array)]

use std::{path::PathBuf, thread::spawn};

use color_eyre::Result;

use crate::tui::Defaults;

mod apk;
mod tui;

const DEFAULTS: Defaults = Defaults {
    out_dir: "./out",
    username: "user",
    hostname: "qdos",
};

fn main() -> Result<()> {
    color_eyre::install()?;

    let init_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .expect("Init binary path");
    let (qboot, updates) = installer::Qboot::new(target::QEMU, init_path)?;

    let (mut app, start) = tui::App::new(updates, DEFAULTS);
    let _ = spawn(move || {
        let path = start.recv().expect("UI start");
        qboot.install(&path).expect("ok")
    });

    ratatui::run(|terminal| app.run(terminal))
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
        io::{self, Read, Write},
        iter::successors,
        os::unix::fs::MetadataExt,
        path::{Path, PathBuf},
        sync::mpsc::{self, Receiver, Sender},
    };

    use crate::{
        apk,
        target::{Package, Target},
    };

    pub struct Qboot<'a, P> {
        target: Target<'a, P>,
        init_binary: PathBuf,
        updater: Sender<Update>,
    }

    impl<'a, P> Qboot<'a, P>
    where
        P: IntoIterator<Item = &'a Package<'a>>,
    {
        pub fn new(
            target: Target<'a, P>,
            init_binary: PathBuf,
        ) -> io::Result<(Self, Receiver<Update>)> {
            let (tx, rx) = mpsc::channel();
            Ok((
                Self {
                    target,
                    init_binary,
                    updater: tx,
                },
                rx,
            ))
        }

        pub fn install(self, out_dir: &Path) -> Result<()> {
            if out_dir.exists() {
                fs::remove_dir_all(out_dir)?;
            }
            fs::create_dir(out_dir)?;

            let mut out = File::create_buffered(out_dir.join("initrd.cpio"))?;
            let mut ino = 0u32;
            let mut parents = HashSet::new();

            let mut file = File::open(self.init_binary)?;
            let size = file.metadata()?.size();
            let init_file = Path::new("init");
            Self::save_file_to_archive(&mut out, init_file, &mut ino, 0o100755, &mut file, size)?;
            let _ = self.updater.send(Update::RdFile(init_file.into()));

            // Process packages and add files to archive
            let arch = self.target.arch;
            for pkg in self.target.packages() {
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
                        io::copy(&mut file, &mut File::create_buffered(&path)?)?;
                        let _ = self.updater.send(Update::BootFile(boot_file.into()));
                        Ok(())
                    } else {
                        let mode = file.header().mode()?;
                        Self::create_parent_dirs(&mut out, &path, &mut ino, mode, &mut parents)?;
                        Self::save_file_to_archive(
                            &mut out, &path, &mut ino, mode, &mut file, size,
                        )?;
                        let _ = self.updater.send(Update::RdFile(path));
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
        RdFile(PathBuf),
        Ignored(PathBuf),
    }
}

// Supported targets and the files we need to install for each
mod target {
    pub const QEMU: StaticTarget = Target::new(&["linux-virt"]);

    type StaticTarget = Target<'static, &'static [Package<'static>]>;
    pub type Package<'a> = &'a str;

    pub struct Target<'a, P> {
        pub arch: &'a str,
        pkgs: P,
    }
    impl<'a, P> Target<'a, P>
    where
        P: IntoIterator<Item = &'a Package<'a>>,
    {
        pub const fn new(pkgs: P) -> Self {
            Target {
                arch: "aarch64",
                pkgs,
            }
        }
        pub fn packages(self) -> impl Iterator<Item = &'a Package<'a>> {
            self.pkgs.into_iter()
        }
    }
}
