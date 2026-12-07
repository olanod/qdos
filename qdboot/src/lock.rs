//! A board's lock file, which pins its packages, and the mirror they come from. The
//! lock is resolved against the signed repository indexes; a build reads no index and
//! trusts the lock's size and SHA-256 of each file (`docs/how-it-works.md`, "The image").

use crate::{
    apk::{Branch, KEYS, Keys, Name, Package, PoolPath, Url, sha256_hex, verify_index},
    board::Board,
    deb, openpgp,
};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
};

// Plain HTTP by design: authenticity comes from the index signature and the lock.
const ALPINE_MIRROR: &str = "http://ftp.halifax.rwth-aachen.de/alpine";
const PMOS_MIRROR: &str = "http://mirror.postmarketos.org/postmarketos";

/// An index is downloaded before it is authenticated, so cap it (Alpine's largest is
/// about 2.5 MiB).
const INDEX_MAX: u64 = 16 << 20;
/// Likewise a Debian repository's `InRelease` (Radxa's is 18 KiB).
const INRELEASE_MAX: u64 = 1 << 20;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apk::{Entry, member_len, testing::*};
    use std::collections::HashMap;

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
        offline(&cache, |m| m.package(&lock, &linux_virt(), ALPINE)).unwrap();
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
        mirror.package(&lock, &linux_virt(), ALPINE).unwrap();
        // The second time it is cached.
        offline(&cache, |m| m.package(&lock, &linux_virt(), ALPINE)).unwrap();
    }

    #[test]
    fn locked_build_rejects_flipped_byte() {
        let (lock, cache, path) = locked("locked_flipped");
        let mut bytes = fs::read(&path).unwrap();
        bytes[100] ^= 1;
        fs::write(&path, bytes).unwrap();
        let err = error(offline(&cache, |m| m.package(&lock, &linux_virt(), ALPINE)));
        assert!(err.contains("linux-virt-1.0-r0.apk: SHA-256"), "{err}");
        assert!(!path.exists());
    }

    #[test]
    fn locked_build_rejects_wrong_size() {
        let (mut lock, cache, path) = locked("locked_size");
        lock.packages[0].size += 1;
        let err = error(offline(&cache, |m| m.package(&lock, &linux_virt(), ALPINE)));
        assert!(err.contains("size is"), "{err}");
        assert!(!path.exists());
    }

    #[test]
    fn locked_version_gone_from_mirror() {
        let (mut lock, cache, _) = locked("locked_gone");
        lock.packages[0].version = Name::try_from("0.9-r0".to_owned()).unwrap();
        let err = error(offline(&cache, |m| m.package(&lock, &linux_virt(), ALPINE)));
        assert!(err.contains("neither cached nor on the mirror"), "{err}");
        assert!(err.contains("qdboot lock"), "{err}");
    }

    /// A name in two repositories is two packages: each is found, and compared with
    /// the old lock, in its own.
    #[test]
    fn a_name_in_two_repositories() {
        let (mut lock, cache, _) = locked("locked_two_repos");
        lock.postmarketos = Some(Branch::try_from("v25.06".to_owned()).unwrap());
        let mut pmos = toml::from_str::<Locked>(&toml::to_string(&lock.packages[0]).unwrap()).unwrap();
        (pmos.repo, pmos.version) = (Repo::Postmarketos, Name::try_from("2.0-r0".to_owned()).unwrap());
        lock.packages.insert(0, pmos);
        offline(&cache, |m| m.package(&lock, &linux_virt(), ALPINE)).unwrap();
        let err = error(offline(&cache, |m| m.package(&lock, &linux_virt(), PMOS)));
        assert!(err.contains("postmarketos/v25.06/x86_64/linux-virt-2.0-r0.apk"), "{err}");

        let old: Lock = toml::from_str(&lock.to_toml()).unwrap();
        assert!(lock.changes(Some(&old)).is_empty());
        lock.packages.remove(0);
        assert_eq!(lock.changes(Some(&old)), ["linux-virt 2.0-r0 (removed)"]);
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
        let package = offline(&cache, |m| m.package(&lock, &linux_image(), DEBIAN)).unwrap();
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
        let err = error(offline(&cache, |m| m.package(&lock, &linux_image(), DEBIAN)));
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
