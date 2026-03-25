use directories::ProjectDirs;
use flate2::read::MultiGzDecoder;
use std::{
    fs,
    io::{self, BufWriter, Read, Write},
    path::PathBuf,
};
use ureq::BodyReader;

const ALPINE_MIRROR: &str = "http://ftp.halifax.rwth-aachen.de/alpine";
const ALPINE_CHANNEL: &str = "latest-stable";
const PMOS_MIRROR: &str = "http://mirror.postmarketos.org/postmarketos";
const PMOS_CHANNEL: &str = "v25.06";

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

/// Package source definition.
struct Repo {
    mirror: &'static str,
    channel: &'static str,
    name: &'static str,
}

const ALPINE_REPOS: &[Repo] = &[
    Repo { mirror: ALPINE_MIRROR, channel: ALPINE_CHANNEL, name: "main" },
    Repo { mirror: ALPINE_MIRROR, channel: ALPINE_CHANNEL, name: "community" },
];

const PMOS_REPOS: &[Repo] = &[
    Repo { mirror: PMOS_MIRROR, channel: PMOS_CHANNEL, name: "aarch64" },
];

/// Fetch a package from Alpine repos.
pub fn fetch_package(arch: &str, pkg: &str) -> Result<Package, ureq::Error> {
    fetch_from_repos(arch, pkg, ALPINE_REPOS)
}

/// Fetch a package from postmarketOS repos.
pub fn fetch_pmos_package(arch: &str, pkg: &str) -> Result<Package, ureq::Error> {
    fetch_from_repos(arch, pkg, PMOS_REPOS)
}

fn fetch_from_repos(arch: &str, pkg: &str, repos: &[Repo]) -> Result<Package, ureq::Error> {
    for repo in repos {
        let Ok(index) = get_index(arch, repo) else {
            continue;
        };
        let Some(PackageInfo { version, .. }) = index.find(pkg) else {
            continue;
        };
        let url = format!("{}/{}/{}/{arch}/{pkg}-{version}.apk",
            repo.mirror, repo.channel, repo.name);
        let (_head, body) = ureq::get(url).call()?.into_parts();
        return Ok(Package(body));
    }
    Err(ureq::Error::StatusCode(404))
}

fn get_index(arch: &str, repo: &Repo) -> Result<Index, ureq::Error> {
    let dirs = ProjectDirs::from("", "qdos", "qdboot").expect("project dir");
    let cache_dir = dirs.cache_dir();
    fs::create_dir_all(cache_dir)?;

    let cache_key = format!("{}_{}", repo.name,
        repo.mirror.split("//").nth(1).unwrap_or(repo.name).replace('/', "_"));
    let last_index_path = cache_dir.join(format!("last_index_{cache_key}"));
    let cached_archive_path = cache_dir.join(format!("APKINDEX_{cache_key}.tar.gz"));

    let url = format!("{}/{}/{}/{arch}/APKINDEX.tar.gz",
        repo.mirror, repo.channel, repo.name);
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
            let archive = ureq::get(&url).call()?.body_mut().read_to_vec()?;
            BufWriter::new(fs::File::create(&cached_archive_path)?).write_all(&archive)?;
            archive
        }
    };
    let mut tar = tar::Archive::new(MultiGzDecoder::new(apkindex.as_slice()));
    let Some(apkindex) = tar.entries()?.find_map(|e| {
        let mut entry = e.ok()?;
        let path = entry.path().ok()?;
        path.to_str()?.eq("APKINDEX").then(|| {
            let mut index = String::with_capacity(entry.size() as usize);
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
