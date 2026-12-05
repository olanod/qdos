//! Alpine and Debian packages, pinned by a board's lock file. The lock is resolved
//! against the signed repository index (see docs/roadmap.md, "Package verification").

use crate::{board::Board, deb, openpgp};
use base64ct::{Base64, Encoding};
use directories::ProjectDirs;
use flate2::bufread::{GzDecoder, MultiGzDecoder};
use lzma_rust2::XzReader;
use rsa::{Pkcs1v15Sign, PublicKey, pkcs8::DecodePublicKey};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use sha2::Sha256;
use std::{
    fmt, fs,
    io::{self, Read},
    ops::{Deref, Range},
    path::{Path, PathBuf},
};

// Plain HTTP by design: authenticity comes from the index signature and the lock.
const ALPINE_MIRROR: &str = "http://ftp.halifax.rwth-aachen.de/alpine";
const PMOS_MIRROR: &str = "http://mirror.postmarketos.org/postmarketos";

/// Trusted index signers: the name after `.SIGN.RSA.` and its PEM public key.
type Keys<'a> = [(&'a str, &'a str)];

const KEYS: &Keys = &[
    // x86_64
    (
        "alpine-devel@lists.alpinelinux.org-6165ee59.rsa.pub",
        include_str!("../keys/alpine-devel@lists.alpinelinux.org-6165ee59.rsa.pub"),
    ),
    // aarch64
    (
        "alpine-devel@lists.alpinelinux.org-616ae350.rsa.pub",
        include_str!("../keys/alpine-devel@lists.alpinelinux.org-616ae350.rsa.pub"),
    ),
];

/// The index's first gzip member is read before it is authenticated, so cap it.
const SIGNATURE_MEMBER_MAX: u64 = 64 << 10;
/// An index is downloaded before it is authenticated, so cap it (Alpine's largest is
/// about 2.5 MiB).
const INDEX_MAX: u64 = 16 << 20;
/// Likewise a Debian repository's `InRelease` (Radxa's is 18 KiB).
const INRELEASE_MAX: u64 = 1 << 20;

/// A package name, version or architecture: these end up in paths and URLs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Name(String);

impl TryFrom<String> for Name {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        let allowed = |b: u8| b.is_ascii_alphanumeric() || b"._+-".contains(&b);
        if s.len() <= 128
            && s.starts_with(|c: char| c.is_ascii_alphanumeric())
            && !s.contains("..")
            && s.bytes().all(allowed)
        {
            Ok(Name(s))
        } else {
            Err(format!("{s:?} is not a valid name"))
        }
    }
}

/// A release branch such as `v3.24`; never a moving one like `latest-stable`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Branch(String);

impl TryFrom<String> for Branch {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        let number =
            |n: &str| !n.is_empty() && n.len() <= 4 && n.bytes().all(|b| b.is_ascii_digit());
        match s.strip_prefix('v').and_then(|v| v.split_once('.')) {
            Some((major, minor)) if number(major) && number(minor) => Ok(Branch(s)),
            _ => Err(format!("{s:?} is not a release branch like \"v3.24\"")),
        }
    }
}

/// A repository's address: `http://` or `https://`, then a host and path in plain
/// characters, without a trailing `/`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Url(String);

impl TryFrom<String> for Url {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        let allowed = |b: u8| b.is_ascii_alphanumeric() || b"._~/-".contains(&b);
        let rest = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://"));
        match rest {
            Some(rest) if !rest.is_empty() && !rest.ends_with('/') && !rest.contains("..") && rest.bytes().all(allowed) => {
                Ok(Url(s))
            }
            _ => Err(format!("{s:?} is not a repository URL like \"https://host/path\"")),
        }
    }
}

/// A file's path in a Debian repository, such as `pool/main/l/linux/linux_1_arm64.deb`:
/// names joined by `/`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct PoolPath(String);

impl TryFrom<String> for PoolPath {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        match s.split('/').all(|c| Name::try_from(c.to_owned()).is_ok()) {
            true => Ok(PoolPath(s)),
            false => Err(format!("{s:?} is not a path in a repository")),
        }
    }
}

macro_rules! as_str {
    ($($t:ty),*) => {$(
        impl Deref for $t {
            type Target = str;
            fn deref(&self) -> &str {
                &self.0
            }
        }
        impl fmt::Display for $t {
            fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    )*};
}
as_str!(Name, Branch, Url, PoolPath);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Repo {
    Main,
    Community,
    Postmarketos,
    Debian,
}

const ALPINE: &[Repo] = &[Repo::Main, Repo::Community];
const PMOS: &[Repo] = &[Repo::Postmarketos];
const DEBIAN: &[Repo] = &[Repo::Debian];

/// The packages `board` consumes and the repositories each may come from.
fn wanted(board: &Board) -> impl Iterator<Item = (&Name, &'static [Repo])> {
    let pmos = board.postmarketos.iter().flat_map(|p| &p.packages);
    let debian = board.debian.iter().flat_map(|d| &d.packages);
    let bootloader = board.boot.iter().flat_map(|b| &b.bootloader).map(|b| &b.package);
    board
        .packages
        .iter()
        .chain(bootloader)
        .map(|n| (n, ALPINE))
        .chain(pmos.map(|n| (n, PMOS)))
        .chain(debian.map(|n| (n, DEBIAN)))
}

/// A board's pinned packages: `boards/<name>.lock`, written by `qdboot lock`.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lock {
    arch: Name,
    #[serde(skip_serializing_if = "Option::is_none")]
    alpine: Option<Branch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    postmarketos: Option<Branch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    debian: Option<DebianSource>,
    #[serde(default, rename = "package", skip_serializing_if = "Vec::is_empty")]
    packages: Vec<Locked>,
}

/// The Debian repository a lock was made from. Its keys are not recorded: they matter
/// only while locking.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DebianSource {
    url: Url,
    suite: Name,
    component: Name,
    arch: Name,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Locked {
    name: Name,
    version: Name,
    repo: Repo,
    /// A Debian package's path in its repository, which its name and version do not
    /// give.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file: Option<PoolPath>,
    size: u64,
    /// Of the whole package file.
    sha256: String,
}

impl Locked {
    fn open(&self, bytes: Vec<u8>) -> io::Result<Package> {
        check(&bytes, self.size, &self.sha256, "the lock")?;
        match self.repo {
            Repo::Debian => Package::deb(bytes),
            _ => Package::apk(bytes),
        }
    }
}

/// Fails unless `bytes` has `size` and `sha256`, as `by` says.
fn check(bytes: &[u8], size: u64, sha256: &str, by: &str) -> io::Result<()> {
    if bytes.len() as u64 != size {
        return Err(io::Error::other(format!("size is {} bytes, {by} says {size}", bytes.len())));
    }
    let actual = sha256_hex(bytes);
    if actual != sha256 {
        return Err(io::Error::other(format!("SHA-256 is {actual}, {by} says {sha256}")));
    }
    Ok(())
}

impl Lock {
    /// Reads the lock next to `profile`, which must have been made for `board`.
    pub fn load(profile: &Path, board: &Board) -> io::Result<Lock> {
        let path = profile.with_extension("lock");
        let relock = |why: String| {
            io::Error::other(format!(
                "{}: {why}; run `qdboot lock --board {}`",
                path.display(),
                profile.display()
            ))
        };
        let text = fs::read_to_string(&path).map_err(|e| relock(e.to_string()))?;
        let lock: Lock = toml::from_str(&text)
            .map_err(|e| io::Error::other(format!("{}: {e}", path.display())))?;
        match lock.stale(board) {
            Some(why) => Err(relock(why)),
            None => Ok(lock),
        }
    }

    /// Why the lock does not fit `board`, if it does not.
    fn stale(&self, board: &Board) -> Option<String> {
        let wants = Lock::for_board(board);
        if self.arch != wants.arch
            || self.alpine != wants.alpine
            || self.postmarketos != wants.postmarketos
            || self.debian != wants.debian
        {
            return Some(format!("it was made for {}, the profile wants {}", self.target(), wants.target()));
        }
        if let Some(p) = self.packages.iter().find(|p| (p.repo == Repo::Debian) != p.file.is_some()) {
            return Some(format!("{}: a file is named for a Debian package, and only for one", p.name));
        }
        wanted(board)
            .find(|(name, repos)| !self.packages.iter().any(|p| p.name == **name && repos.contains(&p.repo)))
            .map(|(name, _)| format!("it has no entry for {name}"))
    }

    /// An empty lock for `board`.
    fn for_board(board: &Board) -> Lock {
        Lock {
            arch: board.arch.clone(),
            alpine: board.alpine.clone(),
            postmarketos: board.postmarketos.as_ref().map(|p| p.branch.clone()),
            debian: board.debian.as_ref().map(|d| DebianSource {
                url: d.url.clone(),
                suite: d.suite.clone(),
                component: d.component.clone(),
                arch: d.arch.clone(),
            }),
            packages: Vec::new(),
        }
    }

    fn target(&self) -> String {
        let alpine = self.alpine.as_ref().map(|b| format!("Alpine {b}"));
        let pmos = self.postmarketos.as_ref().map(|b| format!("postmarketOS {b}"));
        let debian = self.debian.as_ref().map(|d| format!("{} {} {} of {}", d.suite, d.component, d.arch, d.url));
        let sources: Vec<_> = [alpine, pmos, debian].into_iter().flatten().collect();
        format!("{} {}", self.arch, sources.join(" + "))
    }

    fn repo_url(&self, repo: Repo) -> io::Result<String> {
        let missing = |what: &str| io::Error::other(format!("a {what} package, but no {what} source"));
        Ok(match repo {
            Repo::Main | Repo::Community => {
                let branch = self.alpine.as_ref().ok_or_else(|| missing("Alpine"))?;
                let repo = if repo == Repo::Main { "main" } else { "community" };
                format!("{ALPINE_MIRROR}/{branch}/{repo}/{}", self.arch)
            }
            Repo::Postmarketos => {
                let branch = self.postmarketos.as_ref().ok_or_else(|| missing("postmarketOS"))?;
                format!("{PMOS_MIRROR}/{branch}/{}", self.arch)
            }
            Repo::Debian => self.debian.as_ref().ok_or_else(|| missing("Debian"))?.url.to_string(),
        })
    }

    /// Where `locked` is: the URL of its directory and its file name there.
    fn location(&self, locked: &Locked) -> io::Result<(String, String)> {
        let url = self.repo_url(locked.repo)?;
        Ok(match &locked.file {
            Some(path) => match path.rsplit_once('/') {
                Some((dir, file)) => (format!("{url}/{dir}"), file.to_owned()),
                None => (url, path.to_string()),
            },
            None => (url, format!("{}-{}.apk", locked.name, locked.version)),
        })
    }

    pub fn to_toml(&self) -> String {
        let body = toml::to_string(self).expect("a lock serializes");
        format!("# Generated by `qdboot lock`. Do not edit.\n\n{body}")
    }

    /// What changed since `old`, one line each.
    pub fn changes(&self, old: Option<&Lock>) -> Vec<String> {
        let mut changes = Vec::new();
        let old_packages = old.map_or(&[][..], |o| &o.packages);
        if let Some(old) = old.filter(|o| o.target() != self.target()) {
            changes.push(format!("{} -> {}", old.target(), self.target()));
        }
        for p in &self.packages {
            match old_packages.iter().find(|o| o.name == p.name) {
                None => changes.push(format!("{} {} (new)", p.name, p.version)),
                Some(o) if o.version != p.version => {
                    changes.push(format!("{} {} -> {}", p.name, o.version, p.version))
                }
                Some(o) if o.sha256 != p.sha256 || o.size != p.size => changes.push(format!(
                    "{} {}: same version, different file",
                    p.name, p.version
                )),
                Some(_) => {}
            }
        }
        for o in old_packages {
            if !self.packages.iter().any(|p| p.name == o.name) {
                changes.push(format!("{} {} (removed)", o.name, o.version));
            }
        }
        changes
    }
}

/// Where packages come from: the cache, else the mirror.
pub struct Mirror<'a> {
    cache: PathBuf,
    keys: &'a Keys<'a>,
    get: &'a dyn Fn(&str, u64) -> io::Result<Vec<u8>>,
}

impl Default for Mirror<'static> {
    fn default() -> Self {
        let dirs = ProjectDirs::from("", "qdos", "qdboot").expect("project dir");
        Mirror {
            cache: dirs.cache_dir().into(),
            keys: KEYS,
            get: &get,
        }
    }
}

impl Mirror<'_> {
    /// The package `lock` names, checked against the lock.
    pub fn package(&self, lock: &Lock, name: &Name) -> io::Result<Package> {
        let locked = lock
            .packages
            .iter()
            .find(|p| p.name == *name)
            .ok_or_else(|| io::Error::other(format!("{name} is not in the lock")))?;
        let (url, file) = lock.location(locked)?;
        self.fetch(&lock.arch, &url, &file, locked.size, |bytes| {
            locked.open(bytes)
        })
        .map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => io::Error::other(format!(
                "{e}: the locked {name} {} is neither cached nor on the mirror, which \
                     keeps only the newest version; update the lock with `qdboot lock`",
                locked.version
            )),
            _ => e,
        })
    }

    /// Resolves the packages `board` wants in the signed indexes and checks each
    /// against its index entry.
    pub fn lock(&self, board: &Board) -> io::Result<Lock> {
        let mut lock = Lock::for_board(board);
        let repos = [Repo::Main, Repo::Community, Repo::Postmarketos]
            .into_iter()
            .filter(|r| wanted(board).any(|(_, rs)| rs.contains(r)));
        // Every index is verified before any package is fetched.
        let mut indexes = Vec::new();
        for repo in repos {
            let url = format!("{}/APKINDEX.tar.gz", lock.repo_url(repo)?);
            let archive = (self.get)(&url, INDEX_MAX)?;
            let index = verify_index(&archive, self.keys).map_err(at(&url))?;
            // The index of another release carries the same signature: tell them apart.
            if let Some(branch) = lock.alpine.as_ref().filter(|b| ALPINE.contains(&repo) && !index.is_for(b)) {
                return Err(io::Error::other(format!(
                    "{url}: the index is of {:?}, not {branch}",
                    index.description.trim(),
                )));
            }
            indexes.push((repo, index));
        }
        let debian = board.debian.as_ref().map(|d| self.debian_index(d)).transpose()?;
        for (name, repos) in wanted(board).filter(|(_, repos)| *repos != DEBIAN) {
            let (repo, info) = indexes
                .iter()
                .filter(|(r, _)| repos.contains(r))
                .find_map(|(r, index)| Some((*r, index.find(name)?)))
                .ok_or_else(|| io::Error::other(format!("{name}: not in the {repos:?} index")))?;
            if info.arch != &*lock.arch && info.arch != "noarch" {
                return Err(io::Error::other(format!(
                    "{name}: the {repo:?} index is for {}, not {}",
                    info.arch, lock.arch
                )));
            }
            let version = Name::try_from(info.version.to_owned())
                .map_err(|e| io::Error::other(format!("{name}: {e}")))?;
            let url = lock.repo_url(repo)?;
            let file = format!("{name}-{version}.apk");
            let package = self.fetch(&lock.arch, &url, &file, info.size, |b| {
                Package::verify(b, &info)
            })?;
            lock.packages.push(Locked {
                name: name.clone(),
                version,
                repo,
                file: None,
                size: info.size,
                sha256: sha256_hex(&package.bytes),
            });
        }
        if let (Some(board), Some((url, index))) = (&board.debian, &debian) {
            for name in &board.packages {
                let entry = deb::stanza(index, name)
                    .map_err(at(url))?
                    .ok_or_else(|| io::Error::other(format!("{name}: not in {url}")))?;
                let field = |key| entry.require(key).map_err(|e| io::Error::other(format!("{url}: {name}: {e}")));
                let arch = field("Architecture")?;
                if arch != &*board.arch && arch != "all" {
                    return Err(io::Error::other(format!("{name}: {url} has it for {arch}, not {}", board.arch)));
                }
                let invalid = |e: String| io::Error::other(format!("{url}: {name}: {e}"));
                let version = Name::try_from(field("Version")?.to_owned()).map_err(invalid)?;
                let file = PoolPath::try_from(field("Filename")?.to_owned()).map_err(invalid)?;
                let size = field("Size")?.parse().map_err(|_| invalid("a bad Size".into()))?;
                let sha256 = field("SHA256")?;
                let mut locked = Locked { name: name.clone(), version, repo: Repo::Debian, file: Some(file), size, sha256: sha256.into() };
                let (dir, file) = lock.location(&locked)?;
                let package = self.fetch(&lock.arch, &dir, &file, size, |bytes| {
                    check(&bytes, size, sha256, "the index")?;
                    Package::deb(bytes)
                })?;
                locked.sha256 = sha256_hex(&package.bytes);
                lock.packages.push(locked);
            }
        }
        Ok(lock)
    }

    /// The `Packages` index of `debian`'s repository and its URL, checked against
    /// `InRelease` once that is verified with the profile's pinned keys.
    fn debian_index(&self, debian: &crate::board::Debian) -> io::Result<(String, String)> {
        let keys = debian.keys()?;
        let dists = format!("{}/dists/{}", debian.url, debian.suite);
        let url = format!("{dists}/InRelease");
        let text = openpgp::verify_cleartext(&(self.get)(&url, INRELEASE_MAX)?, &keys).map_err(at(&url))?;
        let release = deb::Release::new(&text);
        release.check(&debian.suite, &debian.component, &debian.arch).map_err(at(&url))?;
        let path = format!("{}/binary-{}/Packages", debian.component, debian.arch);
        let (size, sha256) = release.sha256(&path).map_err(at(&url))?;
        let url = format!("{dists}/{path}");
        let index = (self.get)(&url, size + 1)?;
        check(&index, size, sha256, "InRelease").map_err(at(&url))?;
        let index = String::from_utf8(index).map_err(|_| io::Error::other(format!("{url}: not UTF-8")))?;
        Ok((url, index))
    }

    /// `file` from the cache, else from `repo_url`, if `check` accepts it. A cached file
    /// it rejects is deleted.
    fn fetch(
        &self,
        arch: &Name,
        repo_url: &str,
        file: &str,
        size: u64,
        check: impl Fn(Vec<u8>) -> io::Result<Package>,
    ) -> io::Result<Package> {
        // Per repository and arch, so no repository can answer for another.
        let repo = repo_url.split_once("://").map_or(repo_url, |(_, r)| r).replace('/', "_");
        let dir = self.cache.join(&**arch).join(repo);
        fs::create_dir_all(&dir)?;
        let path = dir.join(file);
        if let Some(package) = from_cache(&path, &check) {
            return package;
        }
        let url = format!("{repo_url}/{file}");
        // ureq fails a body of exactly `limit` bytes, so allow one more: the size check
        // reports the mismatch.
        let bytes = (self.get)(&url, size + 1)?;
        let package = check(bytes).map_err(at(&url))?;
        store(&path, &package.bytes)?;
        Ok(package)
    }
}

/// Downloads at most `limit` bytes. A 404 is `NotFound`. A redirect is an error: a
/// build talks to the mirrors named above and to no other host.
fn get(url: &str, limit: u64) -> io::Result<Vec<u8>> {
    let agent = ureq::Agent::config_builder().max_redirects(0).build().new_agent();
    let response = agent.get(url).call().map_err(|e| {
        let kind = match e {
            ureq::Error::StatusCode(404) => io::ErrorKind::NotFound,
            _ => io::ErrorKind::Other,
        };
        io::Error::new(kind, format!("{url}: {e}"))
    })?;
    if response.status().is_redirection() {
        let to = response.headers().get("location").and_then(|l| l.to_str().ok());
        return Err(io::Error::other(format!(
            "{url}: redirected to {}, not followed",
            to.unwrap_or("another address")
        )));
    }
    let body = response.into_body().into_with_config().limit(limit).read_to_vec();
    body.map_err(at(url))
}

pub type File<'a> = tar::Entry<'a, Data<'a>>;

/// A package's data tar, unpacked as it is read.
pub enum Data<'a> {
    Gzip(MultiGzDecoder<&'a [u8]>),
    Xz(Box<XzReader<&'a [u8]>>),
}

impl Read for Data<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Data::Gzip(r) => r.read(buf),
            Data::Xz(r) => r.read(buf),
        }
    }
}

/// An entry from a package — either a regular file or a symlink.
pub enum Entry<'a> {
    File(File<'a>),
    Symlink { target: PathBuf },
}

/// How a package's data tar is compressed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Compression {
    Gzip,
    Xz,
}

/// A package file that matched its lock or index entry.
pub struct Package {
    bytes: Vec<u8>,
    /// The data tar.
    data: Range<usize>,
    compression: Compression,
}

impl Package {
    /// An `.apk`: three gzip members, signature, control and data.
    fn apk(bytes: Vec<u8>) -> io::Result<Self> {
        // The package's own signature member is not checked: the index vouches for it.
        let control_start = member_len(&bytes)?;
        let data_start = control_start + member_len(&bytes[control_start..])?;
        Ok(Package { data: data_start..bytes.len(), bytes, compression: Compression::Gzip })
    }

    /// A `.deb`, whose index entry vouches for the whole file.
    fn deb(bytes: Vec<u8>) -> io::Result<Self> {
        let (data, compression) = deb::data(&bytes)?;
        Ok(Package { bytes, data, compression })
    }

    /// Checks a package against its signed index entry: the size, the control member
    /// against `C:`, and everything after it against the control's `datahash`.
    fn verify(bytes: Vec<u8>, info: &PackageInfo) -> io::Result<Self> {
        if bytes.len() as u64 != info.size {
            return Err(io::Error::other(format!(
                "size is {} bytes, the index says {}",
                bytes.len(),
                info.size
            )));
        }
        let package = Package::apk(bytes)?;
        let control = &package.bytes[member_len(&package.bytes)?..package.data.start];
        if checksum(control) != info.checksum {
            return Err(io::Error::other(
                "control checksum does not match the index",
            ));
        }
        if sha256_hex(&package.bytes[package.data.clone()]) != datahash(control)? {
            return Err(io::Error::other("data hash does not match the control"));
        }
        Ok(package)
    }

    /// Visits the files and symlinks of the verified data part. Paths are relative,
    /// without the `./` Debian's start with.
    pub fn process_entries<F>(&self, mut callback: F) -> Result<(), io::Error>
    where
        F: FnMut(PathBuf, Entry<'_>) -> Result<(), io::Error>,
    {
        let data = &self.bytes[self.data.clone()];
        let mut tar = tar::Archive::new(match self.compression {
            Compression::Gzip => Data::Gzip(MultiGzDecoder::new(data)),
            Compression::Xz => Data::Xz(Box::new(XzReader::new(data, false))),
        });
        let relative = |path: &Path| path.strip_prefix(".").unwrap_or(path).to_path_buf();

        for entry in tar.entries()? {
            let entry = entry?;
            let etype = entry.header().entry_type();
            if etype.is_file() {
                let path = relative(&entry.path()?);
                callback(path, Entry::File(entry))?;
            } else if etype.is_symlink() {
                let path = relative(&entry.path()?);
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

/// Length of the gzip member at the start of `bytes`.
fn member_len(bytes: &[u8]) -> io::Result<usize> {
    let mut member = GzDecoder::new(bytes);
    io::copy(&mut member, &mut io::sink())?;
    Ok(bytes.len() - member.into_inner().len())
}

/// The index's `C:` value for a control member.
fn checksum(control: &[u8]) -> String {
    format!("Q1{}", Base64::encode_string(&Sha1::digest(control)))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The `datahash` line of the `.PKGINFO` in a control member.
fn datahash(control: &[u8]) -> io::Result<String> {
    let mut tar = tar::Archive::new(GzDecoder::new(control));
    for entry in tar.entries()? {
        let mut entry = entry?;
        if entry.path()?.as_os_str() == ".PKGINFO" {
            let mut pkginfo = String::new();
            entry.read_to_string(&mut pkginfo)?;
            return pkginfo
                .lines()
                .find_map(|l| l.strip_prefix("datahash = "))
                .map(str::to_owned)
                .ok_or_else(|| io::Error::other(".PKGINFO has no datahash"));
        }
    }
    Err(io::Error::other("control has no .PKGINFO"))
}

/// Prefixes an error with the URL it came from.
fn at<E: fmt::Display>(url: &str) -> impl Fn(E) -> io::Error {
    move |e| io::Error::other(format!("{url}: {e}"))
}

/// Reads and checks a cached file. One that fails is deleted, so the next run fetches
/// it again, and the failure is returned.
fn from_cache<T>(
    path: &Path,
    check: impl FnOnce(Vec<u8>) -> io::Result<T>,
) -> Option<io::Result<T>> {
    let bytes = fs::read(path).ok()?;
    Some(check(bytes).or_else(|e| {
        fs::remove_file(path)?;
        Err(io::Error::other(format!(
            "{}: {e}; deleted it",
            path.display()
        )))
    }))
}

/// Writes next to the final name first, so an interrupted write is never seen.
pub fn store(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let partial = path.with_extension("part");
    fs::write(&partial, bytes)?;
    fs::rename(&partial, path)
}

/// Checks the signature in the first gzip member of an `APKINDEX.tar.gz` and reads the
/// index from the bytes it covers, which are all the bytes after that member.
fn verify_index(archive: &[u8], keys: &Keys) -> io::Result<Index> {
    let (signature, signed) = archive.split_at(member_len(archive)?);

    let mut tar = tar::Archive::new(GzDecoder::new(signature).take(SIGNATURE_MEMBER_MAX));
    let mut entries = tar.entries()?;
    let mut entry = entries
        .next()
        .ok_or_else(|| io::Error::other("index has no signature"))??;
    let name = entry.path()?.into_owned();
    let signer = name
        .to_str()
        .and_then(|n| n.strip_prefix(".SIGN.RSA."))
        .ok_or_else(|| {
            io::Error::other(format!("unsupported index signature {}", name.display()))
        })?;
    let (_, pem) = keys
        .iter()
        .find(|(key, _)| *key == signer)
        .ok_or_else(|| io::Error::other(format!("index signed by unknown signer {signer}")))?;
    let key = PublicKey::from_public_key_pem(pem)
        .map_err(|e| io::Error::other(format!("key {signer}: {e}")))?;
    let mut signature = Vec::new();
    entry.read_to_end(&mut signature)?;
    if entries.next().is_some() {
        return Err(io::Error::other("index has more than one signature entry"));
    }
    key.verify(
        Pkcs1v15Sign::new::<Sha1>(),
        &Sha1::digest(signed),
        &signature,
    )
    .map_err(|e| io::Error::other(format!("index signature by {signer} does not verify: {e}")))?;

    let (mut description, mut packages) = (None, None);
    let mut tar = tar::Archive::new(MultiGzDecoder::new(signed));
    for entry in tar.entries()? {
        let mut entry = entry?;
        let part = match entry.path()?.to_str() {
            Some("DESCRIPTION") => &mut description,
            Some("APKINDEX") => &mut packages,
            _ => continue,
        };
        let mut text = String::new();
        entry.read_to_string(&mut text)?;
        *part = Some(text);
    }
    Ok(Index {
        description: description.unwrap_or_default(),
        packages: packages.ok_or_else(|| io::Error::other("signed index has no APKINDEX"))?,
    })
}

/// A package's entry in the index.
struct PackageInfo<'a> {
    name: &'a str,
    version: &'a str,
    arch: &'a str,
    checksum: &'a str,
    size: u64,
}

impl<'a> PackageInfo<'a> {
    fn parse(entry: &'a str) -> Option<Self> {
        let field = |key| entry.lines().find_map(|l| l.strip_prefix(key));
        Some(PackageInfo {
            name: field("P:")?,
            version: field("V:")?,
            arch: field("A:")?,
            checksum: field("C:")?,
            size: field("S:")?.parse().ok()?,
        })
    }
}

/// The contents of a verified index archive.
struct Index {
    /// `git describe` of the packages' source, such as `v3.24.4-249-gcfb6d670722`.
    description: String,
    packages: String,
}

impl Index {
    /// Whether the index is of release `branch`.
    fn is_for(&self, branch: &Branch) -> bool {
        let rest = self.description.strip_prefix(&**branch);
        rest.is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_digit()))
    }

    fn find(&self, name: &str) -> Option<PackageInfo<'_>> {
        self.packages
            .split_terminator("\n\n")
            .filter_map(PackageInfo::parse)
            .find(|p| p.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use rsa::{PrivateKey, pkcs8::EncodePublicKey};
    use std::{collections::HashMap, sync::LazyLock};

    static KEY: LazyLock<PrivateKey> =
        LazyLock::new(|| PrivateKey::new(&mut getrandom_04::SysRng, 1024).unwrap());
    static PEM: LazyLock<String> = LazyLock::new(|| {
        KEY.to_public_key()
            .to_public_key_pem(Default::default())
            .unwrap()
    });

    fn keys() -> [(&'static str, &'static str); 1] {
        [("test.rsa.pub", PEM.as_str())]
    }

    /// One gzip member holding a tar of `files`.
    fn member(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
        for (path, data) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            tar.append_data(&mut header, path, *data).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    /// A signed index whose signature member holds a signature named `signer`, then
    /// `extra`. Returns it and where the signed part starts.
    fn signed_index(signer: &str, extra: &[(&str, &[u8])], apkindex: &str) -> (Vec<u8>, usize) {
        let signed = member(&[
            ("DESCRIPTION", b"v3.24.4-1-gtest\n"),
            ("APKINDEX", apkindex.as_bytes()),
        ]);
        let sig = KEY
            .sign(Pkcs1v15Sign::new::<Sha1>(), &Sha1::digest(&signed))
            .unwrap();
        let signature = member(&[&[(signer, &sig[..])], extra].concat());
        ([&signature[..], &signed].concat(), signature.len())
    }

    /// A package (signature, control, data members) and its index entry.
    fn package() -> (Vec<u8>, String) {
        let data = member(&[("boot/vmlinuz-virt", b"kernel")]);
        let pkginfo = format!("pkgname = linux-virt\ndatahash = {}\n", sha256_hex(&data));
        let control = member(&[(".PKGINFO", pkginfo.as_bytes())]);
        // A file smuggled into the unchecked signature member must never be unpacked.
        let signature = member(&[(".SIGN.RSA.x", b"sig"), ("boot/evil", b"evil")]);
        let bytes = [signature, control.clone(), data].concat();
        let entry = format!(
            "C:{}\nP:linux-virt\nV:1.0-r0\nA:x86_64\nS:{}\n",
            checksum(&control),
            bytes.len()
        );
        (bytes, entry)
    }

    fn error<T>(result: io::Result<T>) -> String {
        result.err().expect("verification should fail").to_string()
    }

    /// Start of the `n`th gzip member.
    fn member_start(bytes: &[u8], n: usize) -> usize {
        (0..n).fold(0, |start, _| start + member_len(&bytes[start..]).unwrap())
    }

    #[test]
    fn gzip_decoder_stops_at_member_end() {
        let (a, b) = (member(&[("a", b"first")]), member(&[("b", b"second")]));
        let both = [a.clone(), b.clone()].concat();
        let mut first = GzDecoder::new(&both[..]);
        io::copy(&mut first, &mut io::sink()).unwrap();
        assert_eq!(first.into_inner(), &b[..]);
        assert_eq!(member_len(&both).unwrap(), a.len());
    }

    #[test]
    fn valid_index_and_package() {
        let (bytes, entry) = package();
        let (archive, _) = signed_index(".SIGN.RSA.test.rsa.pub", &[], &format!("{entry}\n"));
        let index = verify_index(&archive, &keys()).unwrap();
        let info = index.find("linux-virt").unwrap();
        let package = Package::verify(bytes, &info).unwrap();
        let mut paths = Vec::new();
        package
            .process_entries(|path, _| {
                paths.push(path);
                Ok(())
            })
            .unwrap();
        assert_eq!(paths, [PathBuf::from("boot/vmlinuz-virt")]);
    }

    #[test]
    fn index_flipped_byte() {
        let (mut archive, signed_start) = signed_index(".SIGN.RSA.test.rsa.pub", &[], "P:x\n");
        let middle = (signed_start + archive.len()) / 2;
        archive[middle] ^= 1;
        assert!(error(verify_index(&archive, &keys())).contains("does not verify"));
    }

    #[test]
    fn index_unknown_signer() {
        let (archive, _) = signed_index(".SIGN.RSA.other.rsa.pub", &[], "P:x\n");
        let err = error(verify_index(&archive, &keys()));
        assert!(err.contains("unknown signer other.rsa.pub"), "{err}");
    }

    #[test]
    fn index_other_signature_type() {
        let (archive, _) = signed_index(".SIGN.RSA256.test.rsa.pub", &[], "P:x\n");
        let err = error(verify_index(&archive, &keys()));
        assert!(err.contains("unsupported index signature"), "{err}");
    }

    #[test]
    fn index_extra_entry_in_signature_member() {
        let (archive, _) = signed_index(
            ".SIGN.RSA.test.rsa.pub",
            &[("APKINDEX", b"P:evil\n")],
            "P:x\n",
        );
        let err = error(verify_index(&archive, &keys()));
        assert!(err.contains("more than one signature"), "{err}");
    }

    /// Flips a byte in the gzip header's MTIME of member `n`: the decompressor ignores
    /// it, so only the hash can catch it.
    fn flip_member_mtime(bytes: &mut [u8], n: usize) {
        bytes[member_start(bytes, n) + 4] ^= 1;
    }

    fn verify_package(bytes: Vec<u8>, entry: &str) -> io::Result<Package> {
        Package::verify(bytes, &PackageInfo::parse(entry).unwrap())
    }

    #[test]
    fn package_flipped_control() {
        let (mut bytes, entry) = package();
        flip_member_mtime(&mut bytes, 1);
        assert!(error(verify_package(bytes, &entry)).contains("control checksum"));
    }

    #[test]
    fn package_flipped_data() {
        let (mut bytes, entry) = package();
        flip_member_mtime(&mut bytes, 2);
        assert!(error(verify_package(bytes, &entry)).contains("data hash"));
    }

    #[test]
    fn package_wrong_size() {
        let (mut bytes, entry) = package();
        bytes.push(0);
        assert!(error(verify_package(bytes, &entry)).contains("size"));
    }

    #[test]
    fn package_truncated() {
        let (mut bytes, entry) = package();
        let len = bytes.len();
        bytes.truncate(len - 1);
        let entry = entry.replace(&format!("S:{len}"), &format!("S:{}", len - 1));
        error(verify_package(bytes, &entry));
    }

    #[test]
    fn package_trailing_garbage() {
        let (mut bytes, entry) = package();
        let len = bytes.len();
        bytes.push(0);
        let entry = entry.replace(&format!("S:{len}"), &format!("S:{}", len + 1));
        assert!(error(verify_package(bytes, &entry)).contains("data hash"));
    }

    // The lock.

    const MAIN: &str = "http://ftp.halifax.rwth-aachen.de/alpine/v3.24/main/x86_64";
    const COMMUNITY: &str = "http://ftp.halifax.rwth-aachen.de/alpine/v3.24/community/x86_64";
    const PROFILE: &str = "arch = \"x86_64\"\nalpine = \"v3.24\"\npackages = [\"linux-virt\"]\n";

    fn board(profile: &str) -> Board {
        toml::from_str(profile).unwrap()
    }

    /// An empty directory under the test binary's own, not in `/tmp`.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::current_exe()
            .unwrap()
            .with_file_name("qdboot-tests")
            .join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Serves `files` by URL; anything else is a 404.
    fn server(files: HashMap<String, Vec<u8>>) -> impl Fn(&str, u64) -> io::Result<Vec<u8>> {
        move |url, _| {
            files
                .get(url)
                .cloned()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{url}: 404")))
        }
    }

    /// A mirror whose main repository holds `package()` under an index signed by
    /// `signer`, and whose community repository is empty.
    fn mirror_files(signer: &str) -> HashMap<String, Vec<u8>> {
        let (bytes, entry) = package();
        let (main, _) = signed_index(signer, &[], &format!("{entry}\n"));
        let (community, _) = signed_index(signer, &[], "");
        HashMap::from([
            (format!("{MAIN}/APKINDEX.tar.gz"), main),
            (format!("{COMMUNITY}/APKINDEX.tar.gz"), community),
            (format!("{MAIN}/linux-virt-1.0-r0.apk"), bytes),
        ])
    }

    fn lock_with(signer: &str, cache: &Path) -> io::Result<Lock> {
        lock_from(mirror_files(signer), PROFILE, cache)
    }

    fn lock_from(files: HashMap<String, Vec<u8>>, profile: &str, cache: &Path) -> io::Result<Lock> {
        let (keys, get) = (keys(), server(files));
        let mirror = Mirror {
            cache: cache.into(),
            keys: &keys,
            get: &get,
        };
        mirror.lock(&board(profile))
    }

    /// The signed mirror's files served where `profile` looks: `from` in each URL
    /// and in `PROFILE` becomes `to`.
    fn replayed(from: &str, to: &str, test: &str) -> String {
        let files = mirror_files(".SIGN.RSA.test.rsa.pub");
        let files = files.into_iter().map(|(url, bytes)| (url.replace(from, to), bytes));
        error(lock_from(files.collect(), &PROFILE.replace(from, to), &scratch(test)))
    }

    #[test]
    fn lock_refuses_the_index_of_another_release() {
        for branch in ["v3.2", "v3.25"] {
            let err = replayed("v3.24", branch, "lock_other_release");
            assert!(err.contains("the index is of \"v3.24.4-1-gtest\""), "{err}");
        }
    }

    #[test]
    fn lock_refuses_the_index_of_another_arch() {
        let err = replayed("x86_64", "aarch64", "lock_other_arch");
        assert!(err.contains("index is for x86_64, not aarch64"), "{err}");
    }

    /// A lock made from the signed fake mirror, and the path its package is cached at.
    fn locked(test: &str) -> (Lock, PathBuf, PathBuf) {
        let cache = scratch(test);
        let lock = lock_with(".SIGN.RSA.test.rsa.pub", &cache).unwrap();
        let path = cache
            .join("x86_64/ftp.halifax.rwth-aachen.de_alpine_v3.24_main_x86_64")
            .join("linux-virt-1.0-r0.apk");
        assert!(path.exists());
        (lock, cache, path)
    }

    /// A mirror that serves nothing: a build must work from the cache alone.
    fn offline<T>(cache: &Path, test: impl FnOnce(&Mirror) -> T) -> T {
        let (keys, get) = (keys(), server(HashMap::new()));
        test(&Mirror {
            cache: cache.into(),
            keys: &keys,
            get: &get,
        })
    }

    fn linux_virt() -> Name {
        Name::try_from("linux-virt".to_owned()).unwrap()
    }

    #[test]
    fn lock_records_the_signed_index() {
        let (lock, _, path) = locked("lock_records");
        let (bytes, _) = package();
        let [p] = &lock.packages[..] else {
            panic!("one package")
        };
        assert_eq!(
            (&*p.name, &*p.version, p.repo),
            ("linux-virt", "1.0-r0", Repo::Main)
        );
        assert_eq!(
            (p.size, &*p.sha256),
            (bytes.len() as u64, &*sha256_hex(&bytes))
        );
        assert_eq!(fs::read(path).unwrap(), bytes);

        let text = lock.to_toml();
        let parsed: Lock = toml::from_str(&text).unwrap();
        assert_eq!(parsed.to_toml(), text);
        assert!(parsed.stale(&board(PROFILE)).is_none());
        assert!(lock.changes(Some(&parsed)).is_empty());
    }

    #[test]
    fn lock_refuses_unknown_signer() {
        let err = error(lock_with(
            ".SIGN.RSA.other.rsa.pub",
            &scratch("lock_unknown_signer"),
        ));
        assert!(
            err.contains(MAIN) && err.contains("unknown signer"),
            "{err}"
        );
    }

    #[test]
    fn lock_refuses_unsigned_index() {
        let mut files = mirror_files(".SIGN.RSA.test.rsa.pub");
        let index = files.get_mut(&format!("{MAIN}/APKINDEX.tar.gz")).unwrap();
        index.drain(..member_len(index).unwrap());
        let (keys, get) = (keys(), server(files));
        let mirror = Mirror {
            cache: scratch("lock_unsigned"),
            keys: &keys,
            get: &get,
        };
        let err = error(mirror.lock(&board(PROFILE)));
        assert!(
            err.contains("unsupported index signature DESCRIPTION"),
            "{err}"
        );
    }

    #[test]
    fn lock_refuses_wrongly_signed_index() {
        let mut files = mirror_files(".SIGN.RSA.test.rsa.pub");
        let index = files.get_mut(&format!("{MAIN}/APKINDEX.tar.gz")).unwrap();
        let last = index.len() - 1;
        index[last] ^= 1;
        let (keys, get) = (keys(), server(files));
        let mirror = Mirror {
            cache: scratch("lock_wrongly_signed"),
            keys: &keys,
            get: &get,
        };
        let err = error(mirror.lock(&board(PROFILE)));
        assert!(err.contains("does not verify"), "{err}");
    }

    #[test]
    fn locked_build_from_cache() {
        let (lock, cache, _) = locked("locked_cache");
        offline(&cache, |m| m.package(&lock, &linux_virt())).unwrap();
    }

    #[test]
    fn locked_build_downloads_exactly_the_lock() {
        let (lock, _, _) = locked("locked_download_src");
        let cache = scratch("locked_download");
        let (keys, get) = (keys(), server(mirror_files("unused")));
        let mirror = Mirror {
            cache: cache.clone(),
            keys: &keys,
            get: &get,
        };
        mirror.package(&lock, &linux_virt()).unwrap();
        // The second time it is cached.
        offline(&cache, |m| m.package(&lock, &linux_virt())).unwrap();
    }

    #[test]
    fn locked_build_rejects_flipped_byte() {
        let (lock, cache, path) = locked("locked_flipped");
        let mut bytes = fs::read(&path).unwrap();
        bytes[100] ^= 1;
        fs::write(&path, bytes).unwrap();
        let err = error(offline(&cache, |m| m.package(&lock, &linux_virt())));
        assert!(err.contains("linux-virt-1.0-r0.apk: SHA-256"), "{err}");
        assert!(!path.exists());
    }

    #[test]
    fn locked_build_rejects_wrong_size() {
        let (mut lock, cache, path) = locked("locked_size");
        lock.packages[0].size += 1;
        let err = error(offline(&cache, |m| m.package(&lock, &linux_virt())));
        assert!(err.contains("size is"), "{err}");
        assert!(!path.exists());
    }

    #[test]
    fn locked_version_gone_from_mirror() {
        let (mut lock, cache, _) = locked("locked_gone");
        lock.packages[0].version = Name::try_from("0.9-r0".to_owned()).unwrap();
        let err = error(offline(&cache, |m| m.package(&lock, &linux_virt())));
        assert!(err.contains("neither cached nor on the mirror"), "{err}");
        assert!(err.contains("qdboot lock"), "{err}");
    }

    /// `Lock::load` on `lock` for `profile`.
    fn load(test: &str, lock: &str, profile: &str) -> String {
        let dir = scratch(test);
        fs::write(dir.join("board.lock"), lock).unwrap();
        error(Lock::load(&dir.join("board.toml"), &board(profile)))
    }

    #[test]
    fn lock_missing() {
        let err = error(Lock::load(
            &scratch("lock_missing").join("board.toml"),
            &board(PROFILE),
        ));
        assert!(err.contains("run `qdboot lock --board"), "{err}");
    }

    #[test]
    fn lock_missing_entry() {
        let (mut lock, _, _) = locked("lock_missing_entry_src");
        lock.packages.clear();
        let err = load("lock_missing_entry", &lock.to_toml(), PROFILE);
        assert!(err.contains("no entry for linux-virt"), "{err}");
        assert!(err.contains("run `qdboot lock --board"), "{err}");
    }

    #[test]
    fn lock_branch_mismatch() {
        let (lock, _, _) = locked("lock_branch_src");
        let err = load(
            "lock_branch",
            &lock.to_toml(),
            &PROFILE.replace("v3.24", "v3.23"),
        );
        assert!(err.contains("made for x86_64 Alpine v3.24"), "{err}");
        assert!(err.contains("run `qdboot lock --board"), "{err}");
    }

    #[test]
    fn lock_arch_mismatch() {
        let (lock, _, _) = locked("lock_arch_src");
        let err = load(
            "lock_arch",
            &lock.to_toml(),
            &PROFILE.replace("x86_64", "aarch64"),
        );
        assert!(err.contains("wants aarch64"), "{err}");
    }

    #[test]
    fn bad_names() {
        for bad in [
            "", "../x", "a/b", "a..b", ".hidden", "-flag", "a b", "a\nb", "a%2f",
        ] {
            assert!(Name::try_from(bad.to_owned()).is_err(), "{bad:?}");
        }
        for good in [
            "linux-virt",
            "6.18.66-r0",
            "libstdc++",
            "x86_64",
            "1.2_git20250101-r1",
        ] {
            assert!(Name::try_from(good.to_owned()).is_ok(), "{good:?}");
        }
        for bad in [
            "latest-stable",
            "edge",
            "v3",
            "v3.24/main",
            "v3.24.1",
            "3.24",
        ] {
            assert!(Branch::try_from(bad.to_owned()).is_err(), "{bad:?}");
        }
        let lock = "arch = \"x86_64\"\nalpine = \"v3.24\"\n\n[[package]]\nname = \"linux-virt\"\n\
                    version = \"../../x\"\nrepo = \"main\"\nsize = 1\nsha256 = \"\"\n";
        assert!(load("bad_names", lock, PROFILE).contains("not a valid name"));
    }

    // A Debian repository.

    const REPO: &str = "https://repo.example/debian";
    const DISTS: &str = "https://repo.example/debian/dists/test";
    const DEB_PATH: &str = "pool/main/l/linux/linux-image_1.0-1_arm64.deb";
    const ELF: &[u8] = b"\x7fELF\x02\x01\x01 btrfs";

    fn xz(data: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut xz = lzma_rust2::XzWriter::new(Vec::new(), Default::default()).unwrap();
        xz.write_all(data).unwrap();
        xz.finish().unwrap()
    }

    /// A tar whose paths start with `./`, as dpkg-deb writes them; the tar crate's
    /// own path setter would drop it.
    fn dot_tar(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar = tar::Builder::new(Vec::new());
        for (path, data) in files {
            let mut header = tar::Header::new_ustar();
            header.as_ustar_mut().unwrap().name[..path.len() + 2].copy_from_slice(format!("./{path}").as_bytes());
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append(&header, *data).unwrap();
        }
        tar.into_inner().unwrap()
    }

    /// A kernel package with one module, xz-compressed in an xz data tar.
    fn deb() -> Vec<u8> {
        let module = xz(ELF);
        let data = dot_tar(&[
            ("boot/vmlinuz-1", b"kernel"),
            ("lib/modules/1/kernel/fs/btrfs/btrfs.ko.xz", &module),
            ("lib/modules/1/modules.dep", b"kernel/fs/btrfs/btrfs.ko.xz:\n"),
        ]);
        deb::testing::ar(&[("debian-binary", b"2.0\n"), ("control.tar.xz", b"unread"), ("data.tar.xz", &xz(&data))])
    }

    /// A key, its file in the test's directory and a profile that pins it.
    struct Signer {
        key: rsa::PrivateKey,
        fingerprint: [u8; 20],
        profile: String,
    }

    fn signer(test: &str) -> Signer {
        let (key, file, fingerprint) = openpgp::testing::key(1000, 0);
        let path = scratch(test).join("key.gpg");
        fs::write(&path, &file).unwrap();
        let pin = openpgp::Key::parse(&file).unwrap().fingerprint();
        let profile = format!(
            "arch = \"aarch64\"\n[debian]\nurl = \"{REPO}\"\nsuite = \"test\"\ncomponent = \"main\"\narch = \"arm64\"\n\
             packages = [\"linux-image\"]\nkeys = [{{ file = \"{}\", sha256 = \"{}\", fingerprint = \"{pin}\" }}]\n",
            path.display(),
            sha256_hex(&file)
        );
        Signer { key, fingerprint, profile }
    }

    /// The repository's files, its `Release` of `suite`, signed by `signer`, and the
    /// package for `arch`.
    fn debian_files(signer: &Signer, suite: &str, arch: &str) -> HashMap<String, Vec<u8>> {
        let deb = deb();
        let packages = format!(
            "Package: linux-image\nVersion: 1.0-1\nArchitecture: {arch}\nFilename: {DEB_PATH}\nSize: {}\nSHA256: {}\n\n\
             Package: other\nVersion: 2\n",
            deb.len(),
            sha256_hex(&deb)
        );
        let release = format!(
            "Suite: {suite}\nArchitectures: all arm64\nComponents: main\nSHA256:\n {} {} main/binary-arm64/Packages\n",
            sha256_hex(packages.as_bytes()),
            packages.len()
        );
        let inrelease = openpgp::testing::clearsign(&release, &[(&signer.key, signer.fingerprint)], 2000);
        HashMap::from([
            (format!("{DISTS}/InRelease"), inrelease.into_bytes()),
            (format!("{DISTS}/main/binary-arm64/Packages"), packages.into_bytes()),
            (format!("{REPO}/{DEB_PATH}"), deb),
        ])
    }

    fn debian_lock(test: &str, edit: impl FnOnce(&mut HashMap<String, Vec<u8>>)) -> io::Result<(Lock, PathBuf)> {
        let signer = signer(&format!("{test}-key"));
        let mut files = debian_files(&signer, "test", "arm64");
        edit(&mut files);
        let cache = scratch(test);
        Ok((lock_from(files, &signer.profile, &cache)?, cache))
    }

    fn linux_image() -> Name {
        Name::try_from("linux-image".to_owned()).unwrap()
    }

    #[test]
    fn debian_lock_records_the_signed_index() {
        let (lock, cache) = debian_lock("debian_lock", |_| {}).unwrap();
        let [p] = &lock.packages[..] else { panic!("one package") };
        assert_eq!((&*p.name, &*p.version, p.repo, p.file.as_deref()), ("linux-image", "1.0-1", Repo::Debian, Some(DEB_PATH)));
        assert_eq!((p.size, &*p.sha256), (deb().len() as u64, &*sha256_hex(&deb())));
        let cached = cache.join("aarch64/repo.example_debian_pool_main_l_linux/linux-image_1.0-1_arm64.deb");
        assert_eq!(fs::read(cached).unwrap(), deb());

        let text = lock.to_toml();
        let parsed: Lock = toml::from_str(&text).unwrap();
        assert_eq!(parsed.to_toml(), text);
        assert!(parsed.stale(&board(&signer("debian_lock-profile").profile)).is_none());

        // Built offline from the cache, with the paths relative.
        let package = offline(&cache, |m| m.package(&lock, &linux_image())).unwrap();
        let mut paths = Vec::new();
        package
            .process_entries(|path, _| {
                paths.push(path);
                Ok(())
            })
            .unwrap();
        assert_eq!(paths[0], Path::new("boot/vmlinuz-1"));
    }

    /// The module of a `.deb` is found through its `modules.dep` and unpacked from xz.
    #[test]
    fn debian_modules_are_selected_and_unpacked() {
        use crate::modules::{Pack, Selection, unpack};
        let package = Package::deb(deb()).unwrap();
        let wanted = ["btrfs".to_owned().try_into().unwrap()];
        let selection = Selection::of(&package, &wanted).unwrap().expect("a modules.dep");
        assert_eq!(selection.names().collect::<Vec<_>>(), ["btrfs"]);
        let mut unpacked = Vec::new();
        package
            .process_entries(|path, entry| {
                if let (Entry::File(file), Pack::Module(name)) = (entry, selection.pack(&path)) {
                    unpacked.push((name.to_owned(), unpack(&path, file)?));
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(unpacked, [("btrfs".to_owned(), ELF.to_vec())]);
    }

    #[test]
    fn debian_lock_refuses_a_bad_signature() {
        let err = error(debian_lock("debian_bad_signature", |files| {
            let inrelease = files.get_mut(&format!("{DISTS}/InRelease")).unwrap();
            let at = inrelease.windows(5).position(|w| w == b"Suite").unwrap();
            inrelease[at + 7] ^= 1;
        }));
        assert!(err.contains("InRelease: no signature by a pinned key verifies") && err.contains("does not verify"), "{err}");
    }

    #[test]
    fn debian_lock_refuses_a_key_not_pinned() {
        let other = signer("debian_not_pinned-other");
        let err = error(debian_lock("debian_not_pinned", |files| *files = debian_files(&other, "test", "arm64")));
        assert!(err.contains("not pinned"), "{err}");
    }

    #[test]
    fn debian_lock_refuses_another_suite_or_arch() {
        let signer = signer("debian_other-key");
        for (suite, arch, expected) in [("other", "arm64", "of suite \"other\""), ("test", "amd64", "has it for amd64, not arm64")] {
            let err = error(lock_from(debian_files(&signer, suite, arch), &signer.profile, &scratch("debian_other")));
            assert!(err.contains(expected), "{err}");
        }
    }

    #[test]
    fn debian_lock_refuses_a_tampered_index() {
        let packages = format!("{DISTS}/main/binary-arm64/Packages");
        let flip = |files: &mut HashMap<String, Vec<u8>>| files.get_mut(&packages).unwrap()[3] ^= 1;
        let err = error(debian_lock("debian_tampered_index", flip));
        assert!(err.contains("Packages: SHA-256 is") && err.contains("InRelease says"), "{err}");
        let err = error(debian_lock("debian_longer_index", |files| files.get_mut(&packages).unwrap().push(b'\n')));
        assert!(err.contains("Packages: size is") && err.contains("InRelease says"), "{err}");
    }

    #[test]
    fn debian_lock_refuses_a_tampered_package() {
        let deb = format!("{REPO}/{DEB_PATH}");
        let err = error(debian_lock("debian_tampered_deb", |files| *files.get_mut(&deb).unwrap().last_mut().unwrap() ^= 1));
        assert!(err.contains("arm64.deb: SHA-256 is") && err.contains("the index says"), "{err}");
        let err = error(debian_lock("debian_longer_deb", |files| files.get_mut(&deb).unwrap().push(0)));
        assert!(err.contains("arm64.deb: size is") && err.contains("the index says"), "{err}");
    }

    #[test]
    fn locked_debian_build_rejects_a_tampered_cache() {
        let (lock, cache) = debian_lock("debian_locked_flipped", |_| {}).unwrap();
        let path = cache.join("aarch64/repo.example_debian_pool_main_l_linux/linux-image_1.0-1_arm64.deb");
        let mut bytes = fs::read(&path).unwrap();
        bytes[100] ^= 1;
        fs::write(&path, bytes).unwrap();
        let err = error(offline(&cache, |m| m.package(&lock, &linux_image())));
        assert!(err.contains("arm64.deb: SHA-256") && err.contains("the lock says"), "{err}");
        assert!(!path.exists());
    }

    #[test]
    fn bad_urls_and_pool_paths() {
        for bad in ["ftp://x", "https://", "https://x/", "https://x/../y", "https://x?y", "https://user@x", "x"] {
            assert!(Url::try_from(bad.to_owned()).is_err(), "{bad:?}");
        }
        assert!(Url::try_from(REPO.to_owned()).is_ok());
        for bad in ["", "/pool/x.deb", "pool//x.deb", "pool/../x.deb", "pool/x y.deb"] {
            assert!(PoolPath::try_from(bad.to_owned()).is_err(), "{bad:?}");
        }
        assert!(PoolPath::try_from(DEB_PATH.to_owned()).is_ok());
    }
}
