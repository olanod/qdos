//! A board's lock file, which pins its packages, and the mirror they come from. The
//! lock is resolved against the signed repository indexes; a build reads no index and
//! trusts the lock's size and SHA-256 of each file (`docs/how-it-works.md`, "The image").

use crate::{
    apk::{Branch, KEYS, Keys, Name, Package, PoolPath, Url, sha256_hex, verify_index},
    board::{Board, Sha256},
    deb, openpgp,
};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::{
    fmt, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

// Plain HTTP by design: authenticity comes from the index signature and the lock.
const ALPINE_MIRROR: &str = "http://ftp.halifax.rwth-aachen.de/alpine";
const PMOS_MIRROR: &str = "http://mirror.postmarketos.org/postmarketos";

/// An index is downloaded before it is authenticated, so cap it (Alpine's largest is
/// about 2.5 MiB).
const INDEX_MAX: u64 = 16 << 20;
/// Likewise a Debian repository's `InRelease` (Radxa's is 18 KiB).
const INRELEASE_MAX: u64 = 1 << 20;
/// The redirects followed to a file pinned by its hash.
const PINNED_REDIRECTS: u32 = 5;
/// The most tries to download it in one run.
const PINNED_TRIES: usize = 4;
/// The longest that one of them may take, as it may stall.
const PINNED_TIMEOUT: Duration = Duration::from_secs(20 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Repo {
    Main,
    Community,
    Postmarketos,
    Debian,
}

/// The repositories a package of each source may come from.
pub const ALPINE: &[Repo] = &[Repo::Main, Repo::Community];
pub const PMOS: &[Repo] = &[Repo::Postmarketos];
pub const DEBIAN: &[Repo] = &[Repo::Debian];

/// The packages `board` consumes and the repositories each may come from.
fn wanted(board: &Board) -> impl Iterator<Item = (&Name, &'static [Repo])> {
    let pmos = board.postmarketos.iter().flat_map(|p| &p.packages);
    let debian = board.debian.iter().flat_map(|d| &d.packages);
    let bootloader = board.boot.iter().flat_map(|b| &b.bootloader).map(|b| &b.package);
    board
        .packages
        .iter()
        .chain(&board.libraries)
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
            .find(|(name, repos)| self.entry(name, repos).is_none())
            .map(|(name, _)| format!("it has no entry for {name}"))
    }

    /// The entry of `name` from one of `repos`.
    fn entry(&self, name: &Name, repos: &[Repo]) -> Option<&Locked> {
        self.packages.iter().find(|p| p.name == *name && repos.contains(&p.repo))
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
            match old_packages.iter().find(|o| o.name == p.name && o.repo == p.repo) {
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
            if self.entry(&o.name, &[o.repo]).is_none() {
                changes.push(format!("{} {} (removed)", o.name, o.version));
            }
        }
        changes
    }
}

/// Downloads a URL: at most so many bytes.
type Get<'a> = dyn Fn(&str, u64) -> io::Result<Vec<u8>> + 'a;
/// Downloads the rest of a URL, as `append` does.
type Append<'a> = dyn Fn(&str, &fs::File, u64, u64) -> io::Result<()> + 'a;

/// Where packages come from: the cache, else the mirror.
pub struct Mirror<'a> {
    cache: PathBuf,
    keys: &'a Keys<'a>,
    get: &'a Get<'a>,
    append: &'a Append<'a>,
    /// Takes what happens to a file pinned by its hash, a line each.
    say: &'a dyn Fn(String),
}

impl Default for Mirror<'static> {
    fn default() -> Self {
        let dirs = ProjectDirs::from("", "qdos", "qdboot").expect("project dir");
        Mirror {
            cache: dirs.cache_dir().into(),
            keys: KEYS,
            get: &get,
            append: &|url, part, have, size| append(&pinned_agent(), url, part, have, size),
            say: &|_| (),
        }
    }
}

impl<'a> Mirror<'a> {
    /// The same, which tells `say` what happens to a file pinned by its hash.
    pub fn telling(say: &'a dyn Fn(String)) -> Self {
        Mirror { say, ..Mirror::default() }
    }

    /// The package `name` from one of `repos`, as `lock` pins it.
    pub fn package(&self, lock: &Lock, name: &Name, repos: &[Repo]) -> io::Result<Package> {
        let locked = lock
            .entry(name, repos)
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

    /// The file at `url` of `size` bytes whose SHA-256 is `sha256`, from the cache, else
    /// downloaded. Nothing reads it before its hash is checked. What came before a download
    /// broke off is kept, and the next goes on from there.
    pub fn download(&self, url: &Url, size: u64, sha256: &Sha256) -> io::Result<Vec<u8>> {
        let check = |bytes: Vec<u8>| sha256.check(&bytes).map(|()| bytes);
        // By its hash: a file pinned so is the same whichever URL names it.
        let dir = self.cache.join("sha256");
        fs::create_dir_all(&dir)?;
        let path = dir.join(&**sha256);
        // What is there waits for no other run.
        if let Ok(bytes) = sha256.read(&path) {
            return Ok(bytes);
        }
        // Until the end one run alone writes there: another could write on in a file that
        // this one has checked.
        let alone = fs::File::open(&dir)?;
        if alone.try_lock().is_err() {
            (self.say)(format!("{url}: another qdboot is downloading: waiting for it"));
            alone.lock()?;
        }
        if let Some(bytes) = from_cache(&path, check) {
            return bytes;
        }
        // Not `.part`: an older qdboot writes that without the lock.
        let part = path.with_extension("begun");
        let file = fs::File::options().create(true).append(true).open(&part)?;
        self.complete(url, &file, size)?;
        let bytes = check(fs::read(&part)?).or_else(|e| fs::remove_file(&part).and(Err(at(url)(e))))?;
        // A file that has its name is whole after a power cut too.
        file.sync_all()?;
        fs::rename(&part, &path)?;
        Ok(bytes)
    }

    /// Downloads what `part` lacks of the `size` bytes at `url`, in `PINNED_TRIES` at most:
    /// one that brings nothing is the last.
    fn complete(&self, url: &str, part: &fs::File, size: u64) -> io::Result<()> {
        let mut have = part.metadata()?.len();
        match have {
            0 => (self.say)(format!("{url}: downloading {}", mb(size))),
            _ if have < size => (self.say)(format!("{url}: downloading the rest, {} of {} are here", mb(have), mb(size))),
            _ => {}
        }
        let mut tries = 0;
        while have < size {
            tries += 1;
            let tried = (self.append)(url, part, have, size);
            let now = part.metadata()?.len();
            if now < size {
                let why = tried.err().unwrap_or_else(|| at(url)("the server ended too early"));
                let came = format!("{why}; {} of {} are here", mb(now), mb(size));
                if now == 0 {
                    return Err(why);
                } else if now == have || tries == PINNED_TRIES {
                    return Err(io::Error::other(format!("{came}, kept for the next run")));
                }
                (self.say)(format!("{came}, trying again"));
            }
            have = now;
        }
        Ok(())
    }

    /// Puts a file that `download` gives at `to`, unless it is there: as a link to the one
    /// in the cache, if both are on one filesystem.
    pub fn place(&self, url: &Url, size: u64, sha256: &Sha256, to: &Path) -> io::Result<()> {
        if sha256.read(to).is_ok() {
            (self.say)(format!("{}: already there", to.display()));
            return Ok(());
        }
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = self.download(url, size, sha256)?;
        let cached = self.cache.join("sha256").join(&**sha256);
        // What is there may be a link to the cache, so nothing is written to it.
        let _ = fs::remove_file(to);
        let put = fs::hard_link(&cached, to).or_else(|_| fs::File::create_new(to)?.write_all(&bytes));
        // Another run may have put it there since.
        put.or_else(|e| sha256.read(to).map(drop).or(Err(e)))?;
        (self.say)(format!("{}: written", to.display()));
        Ok(())
    }
}

/// So many `bytes`, for people.
fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1e6)
}

/// What a file pinned by its hash is fetched with: over HTTPS alone, from wherever its URL
/// redirects to (GitHub serves a release's files from another host).
fn pinned_agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder().https_only(true).http_status_as_error(false);
    config.max_redirects(PINNED_REDIRECTS).timeout_global(Some(PINNED_TIMEOUT)).build().new_agent()
}

/// Appends to `part`, which has the first `have` bytes of the file at `url`, what follows
/// them, up to `size` bytes in all. If the server sends the whole file instead, its first
/// `have` bytes are passed over. Nothing is appended if the server says that the file has
/// another size.
fn append(agent: &ureq::Agent, url: &str, mut part: &fs::File, have: u64, size: u64) -> io::Result<()> {
    let response = agent.get(url).header("range", format!("bytes={have}-")).call().map_err(at(url))?;
    // Such as `bytes 5-9/10`, or `bytes */10` for a part past the end.
    let range = response.headers().get("content-range").and_then(|range| range.to_str().ok());
    let status = response.status().as_u16();
    let whole = match status {
        200 => response.body().content_length(),
        _ => range.and_then(|range| range.rsplit_once('/')?.1.parse().ok()),
    };
    if let Some(whole) = whole.filter(|&whole| whole != size) {
        return Err(at(url)(format!("the file there has {whole} bytes, the pin says {size}")));
    }
    let over = match status {
        200 => have,
        206 if range.is_some_and(|range| range.starts_with(&format!("bytes {have}-"))) => 0,
        _ => return Err(at(url)(format!("status {status}, not the bytes from {have} on"))),
    };
    let mut body = response.into_body().into_reader();
    io::copy(&mut body.by_ref().take(over), &mut io::sink()).map_err(at(url))?;
    io::copy(&mut body.take(size - have), &mut part).map_err(at(url))?;
    Ok(())
}

/// Downloads at most `limit` bytes from a mirror named above, never redirected to another
/// host: what comes is checked against a signed index or the lock. A 404 is `NotFound`.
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

/// A mirror that serves files from memory, for the tests here and the installer's.
#[cfg(test)]
pub mod testing {
    use super::*;
    use crate::apk::testing::keys;
    use std::{collections::HashMap, io::Write};

    /// A mirror's files by URL.
    pub type Files = HashMap<String, Vec<u8>>;

    /// Where the files pinned by their hash are; nothing else may be redirected.
    pub const PINNED: &str = "https://files.example/";

    /// `test` on a mirror that serves `files`, anything else a 404, and caches in
    /// `cache`. With no files, a build must work from the cache alone.
    pub fn mirror<T>(files: Files, cache: &Path, test: impl FnOnce(&Mirror) -> T) -> T {
        let keys = keys();
        let file = |url: &str| {
            files.get(url).cloned().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{url}: 404")))
        };
        let get = |url: &str, _: u64| {
            assert!(!url.starts_with(PINNED), "{url}");
            file(url)
        };
        let append = |url: &str, mut part: &fs::File, _: u64, _: u64| {
            assert!(url.starts_with(PINNED), "{url}");
            part.write_all(&file(url)?)
        };
        test(&Mirror { cache: cache.into(), keys: &keys, get: &get, append: &append, say: &|_| () })
    }

    /// The lock of a board that names no package.
    pub fn empty_lock(board: &Board) -> Lock {
        Lock::for_board(board)
    }

    /// The lock of `board` that pins the main repository's package `name`, version
    /// 1.0-r0, to `bytes`, and the URL the mirror serves it at.
    pub fn lock_of(board: &Board, name: &str, bytes: &[u8]) -> (Lock, String) {
        let mut lock = Lock::for_board(board);
        let locked = Locked {
            name: Name::try_from(name.to_owned()).unwrap(),
            version: Name::try_from("1.0-r0".to_owned()).unwrap(),
            repo: Repo::Main,
            file: None,
            size: bytes.len() as u64,
            sha256: sha256_hex(bytes),
        };
        let (dir, file) = lock.location(&locked).unwrap();
        lock.packages.push(locked);
        (lock, format!("{dir}/{file}"))
    }
}

#[cfg(test)]
mod tests {
    use super::{testing::*, *};
    use crate::apk::{Entry, member_len, testing::*};

    // The lock.

    const MAIN: &str = "http://ftp.halifax.rwth-aachen.de/alpine/v3.24/main/x86_64";
    const COMMUNITY: &str = "http://ftp.halifax.rwth-aachen.de/alpine/v3.24/community/x86_64";
    const PROFILE: &str = "arch = \"x86_64\"\nalpine = \"v3.24\"\npackages = [\"linux-virt\"]\n";
    const SIGNER: &str = ".SIGN.RSA.test.rsa.pub";
    const RELOCK: &str = "run `qdboot lock --board";

    fn board(profile: &str) -> Board {
        toml::from_str(profile).unwrap()
    }

    fn name(name: &str) -> Name {
        Name::try_from(name.to_owned()).unwrap()
    }

    /// An empty directory under the test binary's own, not in `/tmp`.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::current_exe().unwrap().with_file_name("qdboot-tests").join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn lock_from(files: Files, profile: &str, cache: &Path) -> io::Result<Lock> {
        mirror(files, cache, |m| m.lock(&board(profile)))
    }

    /// A mirror whose main repository holds `package()` under an index signed by
    /// `signer`, and whose community repository is empty.
    fn mirror_files(signer: &str) -> Files {
        let (bytes, entry) = package();
        Files::from([
            (format!("{MAIN}/APKINDEX.tar.gz"), signed_index(signer, &[], &format!("{entry}\n")).0),
            (format!("{COMMUNITY}/APKINDEX.tar.gz"), signed_index(signer, &[], "").0),
            (format!("{MAIN}/linux-virt-1.0-r0.apk"), bytes),
        ])
    }

    /// A lock made from the signed mirror, its cache, and the path its package is
    /// cached at.
    fn locked(test: &str) -> (Lock, PathBuf, PathBuf) {
        let cache = scratch(test);
        let lock = lock_from(mirror_files(SIGNER), PROFILE, &cache).unwrap();
        let path = cache.join("x86_64/ftp.halifax.rwth-aachen.de_alpine_v3.24_main_x86_64/linux-virt-1.0-r0.apk");
        (lock, cache, path)
    }

    /// Flips a byte of the file at `path`.
    fn flip(path: &Path) {
        let mut bytes = fs::read(path).unwrap();
        bytes[100] ^= 1;
        fs::write(path, bytes).unwrap();
    }

    /// An index signed by a key not pinned, unsigned, or that does not verify is
    /// refused, and so is the signed index of another release or arch: each row edits
    /// the main index, and puts `to` for `from` in the URLs and the profile.
    #[test]
    fn lock_refuses_an_index_it_cannot_trust() {
        let index = format!("{MAIN}/APKINDEX.tar.gz");
        let cases: [(&str, Edit, &str, &str, &str); 6] = [
            (".SIGN.RSA.other.rsa.pub", |_| {}, "", "", "main/x86_64/APKINDEX.tar.gz: index signed by unknown signer"),
            (SIGNER, |i| drop(i.drain(..member_len(i).unwrap())), "", "", "unsupported index signature DESCRIPTION"),
            (SIGNER, |i| *i.last_mut().unwrap() ^= 1, "", "", "does not verify"),
            (SIGNER, |_| {}, "v3.24", "v3.2", "the index is of \"v3.24.4-1-gtest\""),
            (SIGNER, |_| {}, "v3.24", "v3.25", "the index is of \"v3.24.4-1-gtest\""),
            (SIGNER, |_| {}, "x86_64", "aarch64", "index is for x86_64, not aarch64"),
        ];
        for (signer, edit, from, to, expected) in cases {
            let mut files = mirror_files(signer);
            edit(files.get_mut(&index).unwrap());
            let files = files.into_iter().map(|(url, bytes)| (url.replace(from, to), bytes)).collect();
            let err = error(lock_from(files, &PROFILE.replace(from, to), &scratch("lock_refuses")));
            assert!(err.contains(expected), "{expected}: {err}");
        }
    }

    #[test]
    fn lock_records_the_signed_index() {
        let (lock, _, path) = locked("lock_records");
        let (bytes, _) = package();
        let [p] = &lock.packages[..] else { panic!("one package") };
        assert_eq!((&*p.name, &*p.version, p.repo), ("linux-virt", "1.0-r0", Repo::Main));
        assert_eq!((p.size, &*p.sha256), (bytes.len() as u64, &*sha256_hex(&bytes)));
        assert_eq!(fs::read(path).unwrap(), bytes);

        let text = lock.to_toml();
        let parsed: Lock = toml::from_str(&text).unwrap();
        assert_eq!(parsed.to_toml(), text);
        assert!(parsed.stale(&board(PROFILE)).is_none());
        assert!(lock.changes(Some(&parsed)).is_empty());

        // A build downloads what the lock pins, and the next one reads it from the cache.
        let cache = scratch("locked_download");
        mirror(mirror_files("unused"), &cache, |m| m.package(&lock, &name("linux-virt"), ALPINE)).unwrap();
        mirror(Files::new(), &cache, |m| m.package(&lock, &name("linux-virt"), ALPINE)).unwrap();
    }

    /// A cached file the lock does not pin is deleted. A locked version neither cached
    /// nor on the mirror says to lock again.
    #[test]
    fn locked_build_refuses_what_the_lock_does_not_pin() {
        /// A change to the lock or to the cached package.
        type Change = fn(&mut Lock, &Path);
        let cases: [(Change, &str, bool); 3] = [
            (|_, path| flip(path), "linux-virt-1.0-r0.apk: SHA-256", true),
            (|lock, _| lock.packages[0].size += 1, "size is", true),
            (|lock, _| lock.packages[0].version = name("0.9-r0"), "neither cached nor on the mirror", false),
        ];
        for (edit, expected, deleted) in cases {
            let (mut lock, cache, path) = locked("locked_refuses");
            edit(&mut lock, &path);
            let err = error(mirror(Files::new(), &cache, |m| m.package(&lock, &name("linux-virt"), ALPINE)));
            assert!(err.contains(expected) && (deleted || err.contains("`qdboot lock`")), "{expected}: {err}");
            assert_eq!(path.exists(), !deleted, "{expected}");
        }
    }

    /// A name in two repositories is two packages: each is found, and compared with
    /// the old lock, in its own.
    #[test]
    fn a_name_in_two_repositories() {
        let (mut lock, cache, _) = locked("locked_two_repos");
        lock.postmarketos = Some(Branch::try_from("v25.06".to_owned()).unwrap());
        let mut pmos = toml::from_str::<Locked>(&toml::to_string(&lock.packages[0]).unwrap()).unwrap();
        (pmos.repo, pmos.version) = (Repo::Postmarketos, name("2.0-r0"));
        lock.packages.insert(0, pmos);
        mirror(Files::new(), &cache, |m| m.package(&lock, &name("linux-virt"), ALPINE)).unwrap();
        let err = error(mirror(Files::new(), &cache, |m| m.package(&lock, &name("linux-virt"), PMOS)));
        assert!(err.contains("postmarketos/v25.06/x86_64/linux-virt-2.0-r0.apk"), "{err}");

        let old: Lock = toml::from_str(&lock.to_toml()).unwrap();
        assert!(lock.changes(Some(&old)).is_empty());
        lock.packages.remove(0);
        assert_eq!(lock.changes(Some(&old)), ["linux-virt 2.0-r0 (removed)"]);
    }

    /// A lock that is missing, lacks an entry, or was made for another release or
    /// arch says to lock again; one with a bad name is refused.
    #[test]
    fn a_lock_that_does_not_fit_the_profile_is_refused() {
        let (mut lock, _, _) = locked("lock_load_src");
        let full = lock.to_toml();
        lock.packages.clear();
        let bad_name = "arch = \"x86_64\"\nalpine = \"v3.24\"\n\n[[package]]\nname = \"linux-virt\"\n\
                        version = \"../../x\"\nrepo = \"main\"\nsize = 1\nsha256 = \"\"\n";
        let cases = [
            (None, PROFILE.to_owned(), &[RELOCK][..]),
            (Some(lock.to_toml()), PROFILE.to_owned(), &["no entry for linux-virt", RELOCK]),
            (Some(full.clone()), PROFILE.replace("v3.24", "v3.23"), &["made for x86_64 Alpine v3.24", RELOCK]),
            (Some(full), PROFILE.replace("x86_64", "aarch64"), &["wants aarch64", RELOCK]),
            (Some(bad_name.to_owned()), PROFILE.to_owned(), &["not a valid name"]),
        ];
        for (text, profile, expected) in cases {
            let dir = scratch("lock_load");
            if let Some(text) = text {
                fs::write(dir.join("board.lock"), text).unwrap();
            }
            let err = error(Lock::load(&dir.join("board.toml"), &board(&profile)));
            assert!(expected.iter().all(|e| err.contains(e)), "{expected:?}: {err}");
        }
    }

    /// What a profile or a repository names ends up in paths and URLs.
    #[test]
    fn bad_names_branches_urls_and_pool_paths_are_refused() {
        fn check<T: TryFrom<String>>(bad: &[&str], good: &[&str]) {
            for text in bad {
                assert!(T::try_from(text.to_string()).is_err(), "{text:?}");
            }
            for text in good {
                assert!(T::try_from(text.to_string()).is_ok(), "{text:?}");
            }
        }
        check::<Name>(
            &["", "../x", "a/b", "a..b", ".hidden", "-flag", "a b", "a\nb", "a%2f"],
            &["linux-virt", "6.18.66-r0", "libstdc++", "x86_64", "1.2_git20250101-r1"],
        );
        check::<Branch>(&["latest-stable", "edge", "v3", "v3.24/main", "v3.24.1", "3.24"], &["v3.24"]);
        check::<Url>(&["ftp://x", "https://", "https://x/", "https://x/../y", "https://x?y", "https://user@x", "x"], &[REPO]);
        check::<PoolPath>(&["", "/pool/x.deb", "pool//x.deb", "pool/../x.deb", "pool/x y.deb"], &[DEB_PATH]);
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

    /// A kernel package with one module, xz-compressed in an xz data tar whose paths
    /// start with `./`, as dpkg-deb writes them; the tar crate's own path setter would
    /// drop it.
    fn deb() -> Vec<u8> {
        let mut tar = tar::Builder::new(Vec::new());
        let module = xz(ELF);
        let files: [(&str, &[u8]); 3] = [
            ("boot/vmlinuz-1", b"kernel"),
            ("lib/modules/1/kernel/fs/btrfs/btrfs.ko.xz", &module),
            ("lib/modules/1/modules.dep", b"kernel/fs/btrfs/btrfs.ko.xz:\n"),
        ];
        for (path, data) in files {
            let mut header = tar::Header::new_ustar();
            header.as_ustar_mut().unwrap().name[..path.len() + 2].copy_from_slice(format!("./{path}").as_bytes());
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append(&header, data).unwrap();
        }
        let data = xz(&tar.into_inner().unwrap());
        deb::testing::ar(&[("debian-binary", b"2.0\n"), ("control.tar.xz", b"unread"), ("data.tar.xz", &data)])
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
    fn debian_files(signer: &Signer, suite: &str, arch: &str) -> Files {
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
        Files::from([
            (format!("{DISTS}/InRelease"), inrelease.into_bytes()),
            (format!("{DISTS}/main/binary-arm64/Packages"), packages.into_bytes()),
            (format!("{REPO}/{DEB_PATH}"), deb),
        ])
    }

    /// The lock pins the package as the signed index gives it. A build reads it from
    /// the cache with its paths relative, so that its module is found through its
    /// `modules.dep` and unpacked from xz, and a cached file it does not pin is deleted.
    #[test]
    fn debian_lock_records_the_signed_index() {
        use crate::modules::{Pack, Selection, unpack};
        let (signer, cache) = (signer("debian_lock-key"), scratch("debian_lock"));
        let lock = lock_from(debian_files(&signer, "test", "arm64"), &signer.profile, &cache).unwrap();
        let [p] = &lock.packages[..] else { panic!("one package") };
        assert_eq!((&*p.name, &*p.version, p.repo, p.file.as_deref()), ("linux-image", "1.0-1", Repo::Debian, Some(DEB_PATH)));
        assert_eq!((p.size, &*p.sha256), (deb().len() as u64, &*sha256_hex(&deb())));
        let cached = cache.join("aarch64/repo.example_debian_pool_main_l_linux/linux-image_1.0-1_arm64.deb");
        assert_eq!(fs::read(&cached).unwrap(), deb());

        let text = lock.to_toml();
        let parsed: Lock = toml::from_str(&text).unwrap();
        assert_eq!(parsed.to_toml(), text);
        assert!(parsed.stale(&board(&signer.profile)).is_none());

        let build = || mirror(Files::new(), &cache, |m| m.package(&lock, &name("linux-image"), DEBIAN));
        let package = build().unwrap();
        let selection = Selection::of(&package, &["btrfs".to_owned().try_into().unwrap()], &Default::default()).unwrap().expect("a modules.dep");
        assert_eq!(selection.names().collect::<Vec<_>>(), ["btrfs"]);
        let (mut paths, mut unpacked) = (Vec::new(), Vec::new());
        package
            .process_entries(|path, entry| {
                if let (Entry::File(file), Pack::Module(name)) = (entry, selection.pack(&path)) {
                    unpacked.push((name.to_owned(), unpack(&path, file)?));
                }
                paths.push(path);
                Ok(())
            })
            .unwrap();
        assert_eq!(paths[0], Path::new("boot/vmlinuz-1"));
        assert_eq!(unpacked, [("btrfs".to_owned(), ELF.to_vec())]);
        flip(&cached);
        let err = error(build());
        assert!(err.contains("arm64.deb: SHA-256") && err.contains("the lock says"), "{err}");
        assert!(!cached.exists());
    }

    /// A Release no pinned key signed, or not of the profile's suite or arch, is
    /// refused, and so is an index or a package that does not match what vouches for it.
    #[test]
    fn debian_lock_refuses_what_is_not_vouched_for() {
        let (pinned, other) = (signer("debian_refuses-key"), signer("debian_refuses-other"));
        let file = |url: String, edit: Edit| {
            let mut files = debian_files(&pinned, "test", "arm64");
            edit(files.get_mut(&url).unwrap());
            files
        };
        let (packages, deb) = (format!("{DISTS}/main/binary-arm64/Packages"), format!("{REPO}/{DEB_PATH}"));
        let suite = |f: &mut Vec<u8>| {
            let at = f.windows(5).position(|w| w == b"Suite").unwrap();
            f[at + 7] ^= 1;
        };
        let cases: [(Files, &[&str]); 8] = [
            (file(format!("{DISTS}/InRelease"), suite), &["InRelease: no signature by a pinned key verifies", "does not verify"]),
            (debian_files(&other, "test", "arm64"), &["not pinned"]),
            (debian_files(&pinned, "other", "arm64"), &["of suite \"other\""]),
            (debian_files(&pinned, "test", "amd64"), &["has it for amd64, not arm64"]),
            (file(packages.clone(), |f| f[3] ^= 1), &["Packages: SHA-256 is", "InRelease says"]),
            (file(packages, |f| f.push(b'\n')), &["Packages: size is", "InRelease says"]),
            (file(deb.clone(), |f| *f.last_mut().unwrap() ^= 1), &["arm64.deb: SHA-256 is", "the index says"]),
            (file(deb, |f| f.push(0)), &["arm64.deb: size is", "the index says"]),
        ];
        for (files, expected) in cases {
            let err = error(lock_from(files, &pinned.profile, &scratch("debian_refuses")));
            assert!(expected.iter().all(|e| err.contains(e)), "{expected:?}: {err}");
        }
    }

    // A file pinned by its hash.

    /// A pinned file is downloaded once, then read from the cache; one whose hash is
    /// not the pin's is refused, and deleted from the cache.
    #[test]
    fn a_pinned_file_is_checked_and_cached() {
        let (url, bytes) = (Url::try_from(format!("{PINNED}fw.bin")).unwrap(), b"firmware".to_vec());
        let pin = Sha256::try_from(sha256_hex(&bytes)).unwrap();
        let cache = scratch("download");
        let download = |files| mirror(files, &cache, |m| m.download(&url, bytes.len() as u64, &pin));
        assert_eq!(download(Files::from([(url.to_string(), bytes.clone())])).unwrap(), bytes);
        assert_eq!(download(Files::new()).unwrap(), bytes);

        let cached = cache.join("sha256").join(&*pin);
        fs::write(&cached, b"firmwarf").unwrap();
        let err = error(download(Files::new()));
        assert!(err.contains("SHA-256 is") && err.contains("deleted it"), "{err}");
        assert!(!cached.exists());
        let err = error(download(Files::from([(url.to_string(), b"firmwarf".to_vec())])));
        assert!(err.starts_with(&format!("{url}: SHA-256 is")) && err.ends_with(&format!("the pin says {}", &*pin)), "{err}");
        assert_eq!(fs::read_dir(cache.join("sha256")).unwrap().count(), 0);
    }

    /// Of two runs at once that lack a file, one downloads it, and the other waits for it. What is
    /// there is had while another run downloads.
    #[test]
    fn two_runs_download_a_file_once() {
        use std::{
            sync::{
                Barrier,
                atomic::{AtomicU32, Ordering::Relaxed},
            },
            thread,
        };
        let url = Url::try_from(format!("{PINNED}hello")).unwrap();
        let pin = Sha256::try_from(sha256_hex(b"hello")).unwrap();
        let (cache, times) = (scratch("two_runs"), AtomicU32::new(0));
        let run = || {
            let append = |_: &str, mut part: &fs::File, _: u64, _: u64| {
                times.fetch_add(1, Relaxed);
                thread::sleep(Duration::from_millis(100));
                part.write_all(b"hello")
            };
            let get = |_: &str, _| unreachable!();
            let mirror = Mirror { cache: cache.clone(), keys: KEYS, get: &get, append: &append, say: &|_| () };
            assert_eq!(mirror.download(&url, 5, &pin).unwrap(), b"hello");
        };
        thread::scope(|scope| {
            scope.spawn(run);
            scope.spawn(run);
        });
        let other = fs::File::open(cache.join("sha256")).unwrap();
        other.lock().unwrap();
        run();

        // Both may put it into the same folder, by a link: the cache keeps its file.
        let to = cache.join("folder/hello");
        let get = |_: &str, _| unreachable!();
        let append = |_: &str, _: &fs::File, _, _| unreachable!();
        let both = Barrier::new(2);
        let place = || {
            let mirror = Mirror { cache: cache.clone(), keys: KEYS, get: &get, append: &append, say: &|_| () };
            both.wait();
            mirror.place(&url, 5, &pin, &to)
        };
        for _ in 0..200 {
            let _ = fs::remove_file(&to);
            thread::scope(|scope| {
                for run in [scope.spawn(place), scope.spawn(place)] {
                    run.join().unwrap().unwrap();
                }
            });
            assert_eq!(fs::read(cache.join("sha256").join(&*pin)).unwrap(), b"hello");
        }
        assert_eq!(times.into_inner(), 1);
    }

    /// A file is put where it is asked for, in place of one that is not it, and one that
    /// is there already needs neither the cache nor a server.
    #[test]
    fn a_pinned_file_is_placed() {
        use std::os::unix::fs::MetadataExt;
        let (url, bytes) = (Url::try_from(format!("{PINNED}fw.bin")).unwrap(), b"firmware".to_vec());
        let pin = Sha256::try_from(sha256_hex(&bytes)).unwrap();
        let dir = scratch("place");
        let (cache, to) = (dir.join("cache"), dir.join("a/fw.bin"));
        let place = |files| mirror(files, &cache, |m| m.place(&url, bytes.len() as u64, &pin, &to));
        place(Files::from([(url.to_string(), bytes.clone())])).unwrap();
        assert_eq!(fs::read(&to).unwrap(), bytes);
        fs::remove_file(&to).unwrap();
        fs::write(&to, b"other").unwrap();
        place(Files::new()).unwrap();
        assert_eq!(fs::read(&to).unwrap(), bytes);
        assert_eq!(fs::metadata(&to).unwrap().ino(), fs::metadata(cache.join("sha256").join(&*pin)).unwrap().ino());
        fs::remove_dir_all(&cache).unwrap();
        place(Files::new()).unwrap();
    }

    const HELLO: &str = "HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhello";

    /// `hello` downloaded into `cache` from a server on this machine that gives each of
    /// `replies` to one request and then hangs up; the ranges it was asked for; and what was
    /// said, less the URL.
    fn from_server(cache: &Path, replies: &[&str]) -> (io::Result<Vec<u8>>, Vec<String>, Vec<String>) {
        use std::{
            cell::RefCell,
            io::{BufRead, BufReader, Write},
            net::TcpListener,
            sync::mpsc,
        };
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/hello", server.local_addr().unwrap());
        let agent = ureq::Agent::config_builder().http_status_as_error(false).build().new_agent();
        let append = |_: &str, part: &fs::File, have, size| append(&agent, &address, part, have, size);
        let said = RefCell::new(Vec::new());
        // Not that it waited: the `fsck.fat` that another test starts has this process's files for a moment, and so may
        // still hold the lock of the download before.
        let say = |line: String| {
            let (_, line) = line.split_once("/hello: ").unwrap();
            if !line.starts_with("another qdboot") {
                said.borrow_mut().push(line.to_owned());
            }
        };
        let mirror = Mirror { cache: cache.into(), keys: KEYS, get: &|_, _| unreachable!(), append: &append, say: &say };
        let url = Url::try_from(format!("{PINNED}hello")).unwrap();
        let pin = Sha256::try_from(sha256_hex(b"hello")).unwrap();
        let (asked, ranges) = mpsc::channel();
        let replies: Vec<_> = replies.iter().map(|reply| reply.to_string()).collect();
        std::thread::spawn(move || {
            for reply in replies {
                let (mut client, _) = server.accept().unwrap();
                let request = BufReader::new(&client).lines().map(Result::unwrap).take_while(|line| !line.is_empty());
                let range = request.filter_map(|line| line.strip_prefix("range: ").map(str::to_owned)).last();
                asked.send(range.unwrap()).unwrap();
                client.write_all(reply.as_bytes()).unwrap();
            }
        });
        let hello = mirror.download(&url, 5, &pin);
        (hello, ranges.try_iter().collect(), said.take())
    }

    /// A download that broke off goes on from where it did, through a redirect too, or
    /// from there on if the server sends all of it.
    #[test]
    fn a_broken_download_goes_on() {
        const BROKEN: &str = "HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhe";
        const REST: &str = "HTTP/1.1 206 Partial Content\r\ncontent-length: 3\r\ncontent-range: bytes 2-4/5\r\n\r\nllo";
        const MOVED: &str = "HTTP/1.1 302 Found\r\nlocation: /elsewhere\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
        for (replies, ranges) in [
            (&[HELLO][..], &["bytes=0-"][..]),
            (&[BROKEN, REST], &["bytes=0-", "bytes=2-"]),
            (&[BROKEN, MOVED, REST], &["bytes=0-", "bytes=2-", "bytes=2-"]),
            (&[BROKEN, HELLO], &["bytes=0-", "bytes=2-"]),
        ] {
            let (hello, asked, said) = from_server(&scratch("goes_on"), replies);
            assert_eq!(hello.unwrap(), b"hello");
            assert_eq!(asked, ranges);
            assert_eq!(said[0], "downloading 0.0 MB");
            assert!(said[1..].iter().all(|line| line.ends_with("; 0.0 MB of 0.0 MB are here, trying again")), "{said:?}");
            assert_eq!(said.len(), replies.iter().filter(|&&reply| reply != MOVED).count());
        }
    }

    /// What came before a server failed is there for the next run, which asks for nothing
    /// if that was all of it.
    #[test]
    fn a_later_run_goes_on_too() {
        const FAILED: &str = "HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\n\r\n";
        const SHORTER: &str = "HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nh";
        const OTHER: &str = "HTTP/1.1 206 Partial Content\r\ncontent-length: 5\r\ncontent-range: bytes 0-4/5\r\n\r\nhello";
        let cache = scratch("later_run");
        let part = cache.join("sha256").join(sha256_hex(b"hello")).with_extension("begun");
        fs::create_dir_all(part.parent().unwrap()).unwrap();
        fs::write(&part, b"he").unwrap();
        for (reply, expected) in
            [(FAILED, "status 503"), (SHORTER, "/hello: "), (OTHER, "status 206, not the bytes from 2 on")]
        {
            let (hello, _, said) = from_server(&cache, &[reply]);
            let err = error(hello);
            assert!(err.contains(expected) && err.ends_with("are here, kept for the next run"), "{err}");
            assert_eq!(said, ["downloading the rest, 0.0 MB of 0.0 MB are here"]);
            assert_eq!(fs::read(&part).unwrap(), b"he");
        }
        fs::write(&part, b"hello").unwrap();
        let (hello, _, said) = from_server(&cache, &[]);
        assert_eq!((hello.unwrap(), said), (b"hello".to_vec(), vec![]));
        assert!(!part.exists());
    }

    /// A server that sends a byte at a time does not hold a run for as long as it likes.
    #[test]
    fn a_run_has_so_many_tries() {
        let cache = scratch("tries");
        let bytes = [0, 1, 2, 3, 4].map(|at| {
            let byte = &"hello"[at..=at];
            let head = format!("content-length: 1\r\nconnection: close\r\ncontent-range: bytes {at}-{at}/5");
            format!("HTTP/1.1 206 Partial Content\r\n{head}\r\n\r\n{byte}")
        });
        let bytes = bytes.each_ref().map(String::as_str);
        let err = error(from_server(&cache, &bytes[..PINNED_TRIES]).0);
        assert!(err.contains("the server ended too early; "), "{err}");
        assert_eq!(from_server(&cache, &bytes[PINNED_TRIES..]).0.unwrap(), b"hello");
    }

    /// No more is kept than the pin says, whatever the server sends; and nothing if it says
    /// that the file has another size, whole, in part or past its end.
    #[test]
    fn a_download_has_the_size_of_its_pin() {
        const ENDLESS: &str = "HTTP/1.1 200 OK\r\n\r\n";
        let hello = from_server(&scratch("size"), &[&format!("{ENDLESS}hello and more")]).0;
        assert_eq!(hello.unwrap(), b"hello");
        let cache = scratch("size");
        let err = error(from_server(&cache, &[&format!("{ENDLESS}other and more")]).0);
        assert!(err.contains("SHA-256 is"), "{err}");
        assert_eq!(fs::read_dir(cache.join("sha256")).unwrap().count(), 0);
        for (head, size) in [
            ("200 OK\r\ncontent-length: 9", 9),
            ("206 Partial Content\r\ncontent-length: 5\r\ncontent-range: bytes 0-4/9", 9),
            ("416 Range Not Satisfiable\r\ncontent-length: 0\r\ncontent-range: bytes */3", 3),
        ] {
            let err = error(from_server(&cache, &[&format!("HTTP/1.1 {head}\r\n\r\nhelloooo!")]).0);
            assert!(err.contains(&format!("the file there has {size} bytes, the pin says 5")), "{err}");
        }
    }
}
