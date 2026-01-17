#![feature(variant_count, file_buffered)]

use std::{path::PathBuf, thread::spawn};

use color_eyre::Result;

mod tui;

fn main() -> Result<()> {
    color_eyre::install()?;

    let init_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .expect("Init binary path");
    let (qboot, updates) = qdos::Qboot::new(target::QEMU, init_path)?;

    let _ = spawn(|| qboot.install().expect("ok"));

    while let Ok(update) = updates.recv() {
        match update {
            qdos::Update::BootFile(path) => println!("Boot file {:?}", path),
            qdos::Update::CpioFile(path) => println!("archive {:?}", path),
            qdos::Update::Ignored(path) => println!("ignored {:?}", path),
            qdos::Update::Done => println!("done"),
        };
    }

    // let mut app = tui::App::new(&mut fs);
    // ratatui::run(|terminal| app.run(terminal))

    Ok(())
}

mod qdos {
    use color_eyre::Result;
    use cpio_archive::OdcBuilder;
    use std::{
        fs::{self, File},
        io::{self, BufWriter, Read},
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

        pub fn install(self) -> Result<()> {
            let out_dir = Path::new("./qdboot");
            if out_dir.exists() {
                fs::remove_dir_all(out_dir)?;
            }
            fs::create_dir(out_dir)?;

            let dest = File::create_buffered(out_dir.join("initrd.cpio"))?;
            let mut out = OdcBuilder::new(dest);
            let arch = self.target.arch;

            let mut file = File::open(self.init_binary)?;
            let size = file.metadata()?.size();
            let init_file = Path::new("/sbin/init");
            Self::save_file_to_archive(&mut out, init_file, 0o755, &mut file, size)?;
            let _ = self.updater.send(Update::CpioFile(init_file.into()));

            // Process packages and add files to archive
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
                        Self::save_file_to_archive(
                            &mut out,
                            &path,
                            file.header().mode()?,
                            &mut file,
                            size,
                        )?;
                        let _ = self.updater.send(Update::CpioFile(path));
                        Ok(())
                    }
                })?;
            }
            out.finish()?;
            let _ = self.updater.send(Update::Done);

            Ok(())
        }

        fn save_file_to_archive(
            out: &mut OdcBuilder<BufWriter<File>>,
            path: &Path,
            mode: u32,
            file: &mut impl Read,
            size: u64,
        ) -> Result<(), io::Error> {
            let mut header = out.next_header();
            header.name = path.to_string_lossy().into_owned();
            header.mode = mode;
            header.file_size = size;

            out.append_header_with_reader(header, file)
                .map_err(|e| match e {
                    cpio_archive::Error::Io(e) => e,
                    e => io::Error::other(e),
                })?;
            Ok(())
        }
    }

    pub enum Update {
        BootFile(PathBuf),
        CpioFile(PathBuf),
        Ignored(PathBuf),
        Done,
    }
}

// Supported targets and the files we need to install for each
mod target {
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

    type StaticTarget = Target<'static, &'static [Package<'static>]>;

    pub const QEMU: StaticTarget = Target::new(&["linux-lts"]);
}

mod apk {
    use directories::ProjectDirs;
    use flate2::read::MultiGzDecoder;
    use std::{
        fs,
        io::{self, Read, Write},
        path::PathBuf,
    };
    use ureq::BodyReader;

    const MIRROR: &str = "http://ftp.halifax.rwth-aachen.de/alpine";
    const CHANNEL: &str = "latest-stable";

    pub type File<'a> = tar::Entry<'a, MultiGzDecoder<BodyReader<'a>>>;

    pub struct Package(ureq::Body);

    impl Package {
        pub fn process_files<F>(&mut self, mut callback: F) -> Result<(), io::Error>
        where
            F: FnMut(PathBuf, File<'_>) -> Result<(), io::Error>,
        {
            let mut tar = tar::Archive::new(MultiGzDecoder::new(self.0.as_reader()));

            for entry in tar.entries()? {
                let entry = entry?;
                if entry.header().entry_type().is_file() {
                    let path = entry.path()?.to_path_buf();
                    callback(path, entry)?;
                }
            }
            Ok(())
        }
    }

    pub fn fetch_package(arch: &str, pkg: &str) -> Result<Package, ureq::Error> {
        let apkindex = get_index(arch)?;
        let PackageInfo { version, .. } = apkindex
            .find(pkg)
            .ok_or_else(|| ureq::Error::StatusCode(404))?;
        let url = format!("{MIRROR}/{CHANNEL}/main/{arch}/{pkg}-{version}.apk");
        let (_head, body) = ureq::get(url).call()?.into_parts();
        Ok(Package(body))
    }

    fn get_index(arch: &str) -> Result<Index, ureq::Error> {
        let dirs = ProjectDirs::from("", "qdos", "qdboot").expect("project dir");
        let cache_dir = dirs.cache_dir();
        fs::create_dir_all(cache_dir)?;
        let last_index_path = cache_dir.join("last_index");
        let cached_archive_path = cache_dir.join("APKINDEX.tar.gz");

        let url = format!("{MIRROR}/{CHANNEL}/main/{arch}/APKINDEX.tar.gz");
        let index = ureq::head(&url).call()?;
        let modified = index.headers().get("last-modified").expect("header");

        let maybe_cached = last_index_path
            .exists()
            .then(|| fs::read_to_string(&last_index_path).expect("get last index"))
            .and_then(|last| {
                modified
                    .to_str()
                    .expect("last-modified header as str")
                    .eq(&last)
                    .then(|| fs::read(&cached_archive_path).ok())
                    .flatten()
            });
        let apkindex = match maybe_cached {
            Some(index) => index,
            None => {
                let archive = ureq::get(url).call()?.body_mut().read_to_vec()?;
                fs::File::create_buffered(&cached_archive_path)?.write_all(&archive)?;
                archive
            }
        };
        let mut tar = tar::Archive::new(MultiGzDecoder::new(apkindex.as_slice()));
        let Some(apkindex) = tar.entries()?.find_map(|e| {
            let mut entry = e.ok()?;
            let path = entry.path().ok()?;
            path.to_str()?.eq("APKINDEX").then(|| {
                let mut index = String::with_capacity(entry.size() as usize); // running on x86_64
                entry.read_to_string(&mut index).expect("APKINDEX is UTF8");
                Index(index)
            })
        }) else {
            return Err(ureq::Error::Io(io::Error::other("failed getting apkindex")));
        };
        fs::File::create(&last_index_path)?.write_all(modified.as_bytes())?;
        Ok(apkindex)
    }

    #[derive(Debug)]
    struct PackageInfo<'a> {
        pub name: &'a str,
        pub version: &'a str,
    }
    impl<'a> PackageInfo<'a> {
        fn new(data: &'a str) -> Self {
            let mut lines = data.lines();
            let name = lines
                .find_map(|l| l.strip_prefix("P:"))
                .expect("package name");
            let version = lines
                .find_map(|l| l.strip_prefix("V:"))
                .expect("package version");
            PackageInfo { name, version }
        }
    }

    // TODO use a real DB?
    struct Index(String);
    impl Index {
        fn packages(&self) -> impl Iterator<Item = PackageInfo<'_>> {
            self.0.split_terminator("\n\n").map(PackageInfo::new)
        }

        fn find(&self, name: &str) -> Option<PackageInfo<'_>> {
            self.packages().find(|p| p.name == name)
        }
    }
}
