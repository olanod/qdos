use directories::ProjectDirs;
use flate2::read::MultiGzDecoder;
use std::{
    fs,
    io::{self, BufWriter, Read, Write},
    path::PathBuf,
};
use ureq::BodyReader;

const MIRROR: &str = "http://ftp.halifax.rwth-aachen.de/alpine";
const CHANNEL: &str = "latest-stable";

pub type File<'a> = tar::Entry<'a, MultiGzDecoder<BodyReader<'a>>>;

/// An entry from an Alpine package — either a regular file or a symlink.
pub enum Entry<'a> {
    File(File<'a>),
    Symlink { target: PathBuf },
}

pub struct Package(ureq::Body);

impl Package {
    pub fn process_entries<F>(&mut self, mut callback: F) -> Result<(), io::Error>
    where
        F: FnMut(PathBuf, Entry<'_>) -> Result<(), io::Error>,
    {
        let mut tar = tar::Archive::new(MultiGzDecoder::new(self.0.as_reader()));

        for entry in tar.entries()? {
            let entry = entry?;
            let etype = entry.header().entry_type();
            if etype.is_file() {
                let path = entry.path()?.to_path_buf();
                callback(path, Entry::File(entry))?;
            } else if etype.is_symlink() {
                let path = entry.path()?.to_path_buf();
                let target = entry
                    .link_name()?
                    .map(|l| l.to_path_buf())
                    .unwrap_or_default();
                callback(path, Entry::Symlink { target })?;
            }
        }
        Ok(())
    }
}

const REPOS: &[&str] = &["main", "community"];

pub fn fetch_package(arch: &str, pkg: &str) -> Result<Package, ureq::Error> {
    for repo in REPOS {
        let Ok(index) = get_index(arch, repo) else {
            continue;
        };
        let Some(PackageInfo { version, .. }) = index.find(pkg) else {
            continue;
        };
        let url = format!("{MIRROR}/{CHANNEL}/{repo}/{arch}/{pkg}-{version}.apk");
        let (_head, body) = ureq::get(url).call()?.into_parts();
        return Ok(Package(body));
    }
    Err(ureq::Error::StatusCode(404))
}

fn get_index(arch: &str, repo: &str) -> Result<Index, ureq::Error> {
    let dirs = ProjectDirs::from("", "qdos", "qdboot").expect("project dir");
    let cache_dir = dirs.cache_dir();
    fs::create_dir_all(cache_dir)?;
    let last_index_path = cache_dir.join(format!("last_index_{repo}"));
    let cached_archive_path = cache_dir.join(format!("APKINDEX_{repo}.tar.gz"));

    let url = format!("{MIRROR}/{CHANNEL}/{repo}/{arch}/APKINDEX.tar.gz");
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
            BufWriter::new(fs::File::create(&cached_archive_path)?).write_all(&archive)?;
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
