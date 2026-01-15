#![feature(variant_count, file_buffered)]

use std::path::PathBuf;

use color_eyre::Result;

mod tui;

fn main() -> Result<()> {
    color_eyre::install()?;

    let init_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .expect("Init binary path");
    qdos::FsBuilder::new(target::QEMU, init_path)?.build()?;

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
    };

    use crate::{
        apk,
        target::{Package, Target},
    };

    pub struct FsBuilder<'a, P> {
        pub host: String,
        pub user: String,
        target: Target<'a, P>,
        init_binary: PathBuf,
    }

    impl<'a, P> FsBuilder<'a, P>
    where
        P: IntoIterator<Item = &'a Package<'a>>,
    {
        pub fn new(target: Target<'a, P>, init_binary: PathBuf) -> io::Result<Self> {
            Ok(Self {
                host: "qdos".to_owned(),
                user: "user".to_owned(),
                target,
                init_binary,
            })
        }

        pub fn build(self) -> Result<()> {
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
            Self::save_file_to_archive(&mut out, Path::new("/sbin/init"), 0o755, &mut file, size)?;

            // Process packages and add files to archive
            for (pkg, ver) in self.target.packages() {
                let mut package = apk::fetch_package(arch, pkg, ver)?;
                package.process_files(|path, mut file| {
                    let size = file.size();
                    if path.starts_with("/boot") {
                        println!("boot file: {}", path.to_string_lossy());
                        io::copy(&mut file, &mut File::create_buffered(path)?)?;
                        Ok(())
                    } else {
                        Self::save_file_to_archive(
                            &mut out,
                            &path,
                            file.header().mode()?,
                            &mut file,
                            size,
                        )
                    }
                })?;
            }
            out.finish()?;
            Ok(())
        }

        fn save_file_to_archive(
            out: &mut OdcBuilder<BufWriter<File>>,
            path: &Path,
            mode: u32,
            file: &mut impl Read,
            size: u64,
        ) -> Result<(), io::Error> {
            println!("saving {}", path.to_string_lossy());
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
}

// Supported targets and the files we need to install for each
mod target {
    pub type Package<'a> = (&'a str, &'a str);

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

    pub const QEMU: StaticTarget = Target::new(&[("linux-lts", "6.18.4-r0")]);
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

    pub fn fetch_package(arch: &str, pkg: &str, ver: &str) -> Result<Package, ureq::Error> {
        get_index(arch)?;
        let url = format!("{MIRROR}/{CHANNEL}/main/{arch}/{pkg}-{ver}.apk");
        let (_head, body) = ureq::get(url).call()?.into_parts();
        Ok(Package(body))
    }

    fn get_index(arch: &str) -> Result<(), ureq::Error> {
        let dirs = ProjectDirs::from("", "qdos", "qdboot").expect("project dir");
        let cache_dir = dirs.cache_dir();
        fs::create_dir_all(cache_dir)?;
        let last_index_path = cache_dir.join("last_index");
        let cached_archive_path = cache_dir.join("APKINDEX.tar.gz");

        let url = format!("{MIRROR}/{CHANNEL}/main/{arch}/APKINDEX.tar.gz");
        let index = ureq::head(&url).call()?;
        let modified = index.headers().get("last-modified").expect("header");

        println!("mod {}", modified.to_str().unwrap());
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
                println!("size {}", entry.size() as usize);
                let mut apkindex = Vec::with_capacity(entry.size() as usize); // running on x86_64

                let n = entry.read(&mut apkindex).expect("reading APKINDEX");
                println!("read = {n}");
                String::from_utf8(apkindex).expect("APKINDEX utf-8")
            })
        }) else {
            println!("failed getting inner index");
            return Err(ureq::Error::Io(io::Error::other("foo")));
        };
        println!("{}", apkindex);
        fs::File::create(&last_index_path)?.write_all(modified.as_bytes())?;
        Ok(())
    }
}
