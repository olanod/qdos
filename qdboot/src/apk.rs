//! Alpine packages, verified against the signed repository index (see docs/roadmap.md,
//! "Package verification").

use base64ct::{Base64, Encoding};
use directories::ProjectDirs;
use flate2::bufread::{GzDecoder, MultiGzDecoder};
use rsa::{Pkcs1v15Sign, PublicKey, pkcs8::DecodePublicKey};
use sha1::{Digest, Sha1};
use sha2::Sha256;
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

// Plain HTTP by design: authenticity comes from the index signature, not the transport.
const ALPINE_MIRROR: &str = "http://ftp.halifax.rwth-aachen.de/alpine";
const ALPINE_CHANNEL: &str = "latest-stable";
const PMOS_MIRROR: &str = "http://mirror.postmarketos.org/postmarketos";
const PMOS_CHANNEL: &str = "v25.06";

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

pub type File<'a> = tar::Entry<'a, MultiGzDecoder<&'a [u8]>>;

/// An entry from an Alpine package — either a regular file or a symlink.
pub enum Entry<'a> {
    File(File<'a>),
    Symlink { target: PathBuf },
}

/// A package file that matched its index entry.
pub struct Package {
    bytes: Vec<u8>,
    data_start: usize,
}

impl Package {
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
        // The package's own signature member is not checked: the index vouches for it.
        let control_start = member_len(&bytes)?;
        let data_start = control_start + member_len(&bytes[control_start..])?;
        let control = &bytes[control_start..data_start];
        if checksum(control) != info.checksum {
            return Err(io::Error::other(
                "control checksum does not match the index",
            ));
        }
        if sha256_hex(&bytes[data_start..]) != datahash(control)? {
            return Err(io::Error::other("data hash does not match the control"));
        }
        Ok(Package { bytes, data_start })
    }

    /// Visits the files and symlinks of the verified data part.
    pub fn process_entries<F>(&self, mut callback: F) -> Result<(), io::Error>
    where
        F: FnMut(PathBuf, Entry<'_>) -> Result<(), io::Error>,
    {
        let mut tar = tar::Archive::new(MultiGzDecoder::new(&self.bytes[self.data_start..]));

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

fn sha256_hex(bytes: &[u8]) -> String {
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

/// Package source definition.
struct Repo {
    mirror: &'static str,
    channel: &'static str,
    name: &'static str,
}

impl Repo {
    fn url(&self) -> String {
        format!("{}/{}/{}", self.mirror, self.channel, self.name)
    }
}

const ALPINE_REPOS: &[Repo] = &[
    Repo { mirror: ALPINE_MIRROR, channel: ALPINE_CHANNEL, name: "main" },
    Repo { mirror: ALPINE_MIRROR, channel: ALPINE_CHANNEL, name: "community" },
];

const PMOS_REPOS: &[Repo] = &[
    Repo { mirror: PMOS_MIRROR, channel: PMOS_CHANNEL, name: "aarch64" },
];

/// Fetch a package from Alpine repos.
pub fn fetch_package(arch: &str, pkg: &str) -> io::Result<Package> {
    fetch_from_repos(arch, pkg, ALPINE_REPOS)
}

/// Fetch a package from postmarketOS repos. Its signer is not pinned yet, so this
/// fails with an unknown signer error.
pub fn fetch_pmos_package(arch: &str, pkg: &str) -> io::Result<Package> {
    fetch_from_repos(arch, pkg, PMOS_REPOS)
}

fn fetch_from_repos(arch: &str, pkg: &str, repos: &[Repo]) -> io::Result<Package> {
    for repo in repos {
        let repo_url = repo.url();
        let dir = cache_dir(arch, &repo_url)?;
        let url = format!("{repo_url}/{arch}");
        let index = get_index(&url, &dir)?;
        let Some(info) = index.find(pkg) else {
            continue;
        };
        let file = format!("{pkg}-{}.apk", info.version);
        let path = dir.join(&file);
        if let Some(package) = from_cache(&path, |bytes| Package::verify(bytes, &info)) {
            return package;
        }
        let url = format!("{url}/{file}");
        // ureq fails a body of exactly `limit` bytes, so allow one more: the size check
        // reports the mismatch.
        let bytes = ureq::get(&url)
            .call()
            .and_then(|r| {
                r.into_body()
                    .into_with_config()
                    .limit(info.size + 1)
                    .read_to_vec()
            })
            .map_err(at(&url))?;
        let package = Package::verify(bytes, &info).map_err(at(&url))?;
        store(&path, &package.bytes)?;
        return Ok(package);
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("{pkg}: not in any repository index"),
    ))
}

/// Prefixes an error with the URL it came from.
fn at<E: std::fmt::Display>(url: &str) -> impl Fn(E) -> io::Error {
    move |e| io::Error::other(format!("{url}: {e}"))
}

/// Per repository and arch, so no repository can answer for another.
fn cache_dir(arch: &str, repo_url: &str) -> io::Result<PathBuf> {
    let dirs = ProjectDirs::from("", "qdos", "qdboot").expect("project dir");
    let repo = repo_url.trim_start_matches("http://").replace('/', "_");
    let dir = dirs.cache_dir().join(arch).join(repo);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Reads and verifies a cached file. One that fails is deleted, so the next run fetches
/// it again, and the failure is returned.
fn from_cache<T>(
    path: &Path,
    verify: impl FnOnce(Vec<u8>) -> io::Result<T>,
) -> Option<io::Result<T>> {
    let bytes = fs::read(path).ok()?;
    Some(verify(bytes).or_else(|e| {
        fs::remove_file(path)?;
        Err(io::Error::other(format!(
            "{}: {e}; deleted it",
            path.display()
        )))
    }))
}

/// Writes next to the final name first, so an interrupted write is never cached.
fn store(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let partial = path.with_extension("part");
    fs::write(&partial, bytes)?;
    fs::rename(&partial, path)
}

fn get_index(url: &str, dir: &Path) -> io::Result<Index> {
    let path = dir.join("APKINDEX.tar.gz");
    let stamp = dir.join("last-modified");
    let url = format!("{url}/APKINDEX.tar.gz");

    let (current, modified) = match ureq::head(&url).call() {
        Ok(response) => {
            let modified = response
                .headers()
                .get("last-modified")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            (
                modified.is_some() && fs::read_to_string(&stamp).ok() == modified,
                modified,
            )
        }
        Err(e) => {
            eprintln!("qdboot: {url}: {e}, using the cached index");
            (true, None)
        }
    };
    if current && let Some(index) = from_cache(&path, |bytes| verify_index(&bytes, KEYS)) {
        return index;
    }

    let archive = ureq::get(&url)
        .call()
        .and_then(|r| r.into_body().into_with_config().limit(INDEX_MAX).read_to_vec())
        .map_err(at(&url))?;
    let index = verify_index(&archive, KEYS).map_err(at(&url))?;
    store(&path, &archive)?;
    if let Some(modified) = modified {
        fs::write(&stamp, modified)?;
    }
    Ok(index)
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

    let mut tar = tar::Archive::new(MultiGzDecoder::new(signed));
    for entry in tar.entries()? {
        let mut entry = entry?;
        if entry.path()?.as_os_str() == "APKINDEX" {
            let mut index = String::new();
            entry.read_to_string(&mut index)?;
            return Ok(Index(index));
        }
    }
    Err(io::Error::other("signed index has no APKINDEX"))
}

/// A package's entry in the index.
struct PackageInfo<'a> {
    name: &'a str,
    version: &'a str,
    checksum: &'a str,
    size: u64,
}

impl<'a> PackageInfo<'a> {
    fn parse(entry: &'a str) -> Option<Self> {
        let field = |key| entry.lines().find_map(|l| l.strip_prefix(key));
        Some(PackageInfo {
            name: field("P:")?,
            version: field("V:")?,
            checksum: field("C:")?,
            size: field("S:")?.parse().ok()?,
        })
    }
}

/// The contents of a verified `APKINDEX`.
struct Index(String);

impl Index {
    fn find(&self, name: &str) -> Option<PackageInfo<'_>> {
        self.0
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
    use std::sync::LazyLock;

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
        let signed = member(&[("DESCRIPTION", b"test"), ("APKINDEX", apkindex.as_bytes())]);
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

    /// The real files in the user's cache, if a pack run put them there.
    #[test]
    #[ignore]
    fn real_cache() {
        for arch in ["x86_64", "aarch64"] {
            let dir = cache_dir(arch, &ALPINE_REPOS[0].url()).unwrap();
            let Ok(archive) = fs::read(dir.join("APKINDEX.tar.gz")) else {
                println!("{arch}: no cached index in {}", dir.display());
                continue;
            };
            let index = verify_index(&archive, KEYS).unwrap();
            let info = index.find("linux-virt").unwrap();
            let path = dir.join(format!("linux-virt-{}.apk", info.version));
            let package = Package::verify(fs::read(&path).unwrap(), &info).unwrap();
            let mut files = 0;
            package
                .process_entries(|_, _| {
                    files += 1;
                    Ok(())
                })
                .unwrap();
            println!("{arch}: verified {} ({files} entries)", path.display());
        }
    }
}
