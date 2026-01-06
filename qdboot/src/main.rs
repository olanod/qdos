#![feature(variant_count)]

use color_eyre::Result;

mod tui;

fn main() -> Result<()> {
    color_eyre::install()?;
    let mut fs = qdos::RootFs::new(target::qemu_test::ARCH, target::qemu_test::PKGS)?;
    fs.build()

    // let mut app = tui::App::new(&mut fs);
    // ratatui::run(|terminal| app.run(terminal))
}

mod qdos {
    use color_eyre::Result;
    use directories::ProjectDirs;
    use std::{collections::HashMap, io, path::PathBuf};

    use crate::apk;

    pub type Package<'a> = (&'a str, &'a str);
    pub type Glob<'a> = &'a [&'a str];

    pub struct RootFs<'a> {
        pub host: String,
        pub user: String,
        arch: &'a str,
        pkgs: HashMap<Package<'a>, Glob<'a>>,
    }

    impl<'a> RootFs<'a> {
        pub fn new(
            arch: &'a str,
            pkgs: impl IntoIterator<Item = (Package<'a>, Glob<'a>)>,
        ) -> io::Result<Self> {
            let pkgs = pkgs.into_iter().collect();
            Ok(Self {
                host: "qdos".to_owned(),
                user: "user".to_owned(),
                arch,
                pkgs,
            })
        }

        pub fn build(&self) -> Result<()> {
            let _repo = Self::repo_dir(&self.host);
            for ((pkg, ver), _glob) in self.pkgs.iter() {
                let mut package = apk::fetch_package(self.arch, pkg, ver)?;
                println!("processing {pkg} files");
                package.process_files(|path, _file| {
                    println!("got file {}", path.to_str().unwrap());
                    Ok(())
                })?;
            }
            Ok(())
        }

        fn repo_dir(project: &str) -> PathBuf {
            ProjectDirs::from("qdos", "qdboot", project)
                .expect("data dir")
                .data_local_dir()
                .join("rootfs")
        }
    }
}

// Supported targets and the files we need to install
mod target {
    use crate::qdos::{Glob, Package};

    pub mod qemu_test {
        pub const ARCH: &str = "aarch64";
        pub const PKGS: [(super::Package, super::Glob); 1] =
            [(("linux-lts", "6.18.2-r0"), &["*"]); _];
    }
}

mod apk {
    use flate2::read::MultiGzDecoder;
    use std::{io, path::PathBuf};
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
        let url = format!("{MIRROR}/{CHANNEL}/main/{arch}/{pkg}-{ver}.apk");
        let (_head, body) = ureq::get(url).call()?.into_parts();
        Ok(Package(body))
    }
}
