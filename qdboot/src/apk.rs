//! Alpine and Debian packages: their names, the signed Alpine index, and a package
//! file checked and unpacked. An Alpine package is checked against its signed index
//! entry alone: the entry's `C:` is the SHA-1 of the package's control member, whose
//! `datahash` is the SHA-256 of the rest.

use crate::{board::RelativePath, deb};
use base64ct::{Base64, Encoding};
use flate2::bufread::{GzDecoder, MultiGzDecoder};
use lzma_rust2::XzReader;
use rsa::{Pkcs1v15Sign, PublicKey, pkcs8::DecodePublicKey};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use sha2::Sha256;
use std::{
    fmt,
    io::{self, Read},
    ops::{Deref, Range},
    path::{Path, PathBuf},
};

/// Trusted index signers: the name after `.SIGN.RSA.` and its PEM public key.
pub type Keys<'a> = [(&'a str, &'a str)];

pub const KEYS: &Keys = &[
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

/// A repository's or a file's address: `http://` or `https://`, then a host and path
/// in plain characters, without a trailing `/`.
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
            _ => Err(format!("{s:?} is not a URL like \"https://host/path\"")),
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

/// A package file that matched its lock or index entry, or a tarball its pin.
pub struct Package {
    pub bytes: Vec<u8>,
    /// The data tar.
    data: Range<usize>,
    compression: Compression,
    /// A tarball, whose files are below one top directory, which stands for its root.
    tarball: bool,
}

impl Package {
    /// An `.apk`: three gzip members, signature, control and data.
    pub fn apk(bytes: Vec<u8>) -> io::Result<Self> {
        // The package's own signature member is not checked: the index vouches for it.
        let control_start = member_len(&bytes)?;
        let data_start = control_start + member_len(&bytes[control_start..])?;
        Ok(Package { data: data_start..bytes.len(), bytes, compression: Compression::Gzip, tarball: false })
    }

    /// A `.deb`, whose index entry vouches for the whole file.
    pub fn deb(bytes: Vec<u8>) -> io::Result<Self> {
        let (data, compression) = deb::data(&bytes)?;
        Ok(Package { bytes, data, compression, tarball: false })
    }

    /// A gzip tar, whose pin vouches for it.
    pub fn tarball(bytes: Vec<u8>) -> Self {
        Package { data: 0..bytes.len(), bytes, compression: Compression::Gzip, tarball: true }
    }

    /// Checks a package against its signed index entry: the size, the control member
    /// against `C:`, and everything after it against the control's `datahash`.
    pub fn verify(bytes: Vec<u8>, info: &PackageInfo) -> io::Result<Self> {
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

    /// Visits the files and symlinks of the verified data part. Paths are plain relative
    /// UTF-8 paths, without the `./` Debian's start with; any other path is an error,
    /// so no entry is written outside the directory it is unpacked into. A tarball's
    /// are relative to its one top directory, and one outside it is an error.
    pub fn process_entries<F>(&self, mut callback: F) -> Result<(), io::Error>
    where
        F: FnMut(PathBuf, Entry<'_>) -> Result<(), io::Error>,
    {
        let data = &self.bytes[self.data.clone()];
        let mut tar = tar::Archive::new(match self.compression {
            Compression::Gzip => Data::Gzip(MultiGzDecoder::new(data)),
            Compression::Xz => Data::Xz(Box::new(XzReader::new(data, false))),
        });
        let relative = |path: &Path| match RelativePath::try_from(path.strip_prefix(".").unwrap_or(path).to_path_buf()) {
            Ok(RelativePath(path)) if path.to_str().is_some() => Ok(path),
            _ => Err(io::Error::other(format!("{}: not a plain relative UTF-8 path", path.display()))),
        };
        // A tarball's top directory: its first file's.
        let mut top = None;
        for entry in tar.entries()? {
            let entry = entry?;
            let etype = entry.header().entry_type();
            if !etype.is_file() && !etype.is_symlink() {
                continue;
            }
            let mut path = relative(&entry.path()?)?;
            if self.tarball {
                path = below_top(&mut top, &path)?;
            }
            if etype.is_file() {
                callback(path, Entry::File(entry))?;
            } else {
                let target = entry.link_name()?.map(|l| l.to_path_buf()).unwrap_or_default();
                callback(path, Entry::Symlink { target })?;
            }
        }
        Ok(())
    }
}

/// `path` relative to `top`, the tarball's top directory, which is first set to
/// `path`'s own. Fails unless `path` is below it.
fn below_top(top: &mut Option<PathBuf>, path: &Path) -> io::Result<PathBuf> {
    let first: PathBuf = path.iter().take(1).collect();
    let top = top.get_or_insert(first);
    match path.strip_prefix(&*top) {
        Ok(rest) if !rest.as_os_str().is_empty() => Ok(rest.to_path_buf()),
        _ => Err(io::Error::other(format!(
            "{}: not below the tarball's one top directory, {}",
            path.display(),
            top.display()
        ))),
    }
}

/// Length of the gzip member at the start of `bytes`.
pub fn member_len(bytes: &[u8]) -> io::Result<usize> {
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

/// Checks the signature in the first gzip member of an `APKINDEX.tar.gz` and reads the
/// index from the bytes it covers, which are all the bytes after that member.
pub fn verify_index(archive: &[u8], keys: &Keys) -> io::Result<Index> {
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
pub struct PackageInfo<'a> {
    name: &'a str,
    pub version: &'a str,
    pub arch: &'a str,
    checksum: &'a str,
    pub size: u64,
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
pub struct Index {
    /// `git describe` of the packages' source, such as `v3.24.4-249-gcfb6d670722`.
    pub description: String,
    packages: String,
}

impl Index {
    /// Whether the index is of release `branch`.
    pub fn is_for(&self, branch: &Branch) -> bool {
        let rest = self.description.strip_prefix(&**branch);
        rest.is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_digit()))
    }

    pub fn find(&self, name: &str) -> Option<PackageInfo<'_>> {
        self.packages
            .split_terminator("\n\n")
            .filter_map(PackageInfo::parse)
            .find(|p| p.name == name)
    }
}

/// A signing key, signed indexes and packages, for the tests here and the lock's.
#[cfg(test)]
pub mod testing {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use rsa::{PrivateKey, pkcs8::EncodePublicKey};
    use std::sync::LazyLock;

    static KEY: LazyLock<PrivateKey> = LazyLock::new(|| PrivateKey::new(&mut getrandom_04::SysRng, 1024).unwrap());
    static PEM: LazyLock<String> = LazyLock::new(|| KEY.to_public_key().to_public_key_pem(Default::default()).unwrap());

    /// A change to a file's bytes, for a table of cases.
    pub type Edit = fn(&mut Vec<u8>);

    pub fn keys() -> [(&'static str, &'static str); 1] {
        [("test.rsa.pub", PEM.as_str())]
    }

    /// One gzip member holding a tar of `files`.
    pub fn member(files: &[(&str, &[u8])]) -> Vec<u8> {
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
    pub fn signed_index(signer: &str, extra: &[(&str, &[u8])], apkindex: &str) -> (Vec<u8>, usize) {
        let signed = member(&[("DESCRIPTION", b"v3.24.4-1-gtest\n"), ("APKINDEX", apkindex.as_bytes())]);
        let sig = KEY.sign(Pkcs1v15Sign::new::<Sha1>(), &Sha1::digest(&signed)).unwrap();
        let signature = member(&[&[(signer, &sig[..])], extra].concat());
        ([&signature[..], &signed].concat(), signature.len())
    }

    /// A package (signature, control, data members) and its index entry.
    pub fn package() -> (Vec<u8>, String) {
        package_of("linux-virt", &[("boot/vmlinuz-virt", b"kernel")])
    }

    /// The package `name` of `files`, version 1.0-r0, and its index entry.
    pub fn package_of(name: &str, files: &[(&str, &[u8])]) -> (Vec<u8>, String) {
        let data = member(files);
        let pkginfo = format!("pkgname = {name}\ndatahash = {}\n", sha256_hex(&data));
        let control = member(&[(".PKGINFO", pkginfo.as_bytes())]);
        // A file smuggled into the unchecked signature member must never be unpacked.
        let signature = member(&[(".SIGN.RSA.x", b"sig"), ("boot/evil", b"evil")]);
        let bytes = [signature, control.clone(), data].concat();
        let entry = format!("C:{}\nP:{name}\nV:1.0-r0\nA:x86_64\nS:{}\n", checksum(&control), bytes.len());
        (bytes, entry)
    }

    pub fn error<T>(result: io::Result<T>) -> String {
        result.err().expect("verification should fail").to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{testing::*, *};
    use flate2::write::GzEncoder;

    #[test]
    fn gzip_decoder_stops_at_member_end() {
        let a = member(&[("a", b"first")]);
        assert_eq!(member_len(&[a.clone(), member(&[("b", b"second")])].concat()).unwrap(), a.len());
    }

    /// A package checked against its index entry is unpacked, without what was
    /// smuggled into its signature member.
    #[test]
    fn valid_index_and_package() {
        let (bytes, entry) = package();
        let (archive, _) = signed_index(".SIGN.RSA.test.rsa.pub", &[], &format!("{entry}\n"));
        let index = verify_index(&archive, &keys()).unwrap();
        let package = Package::verify(bytes, &index.find("linux-virt").unwrap()).unwrap();
        let mut paths = Vec::new();
        package.process_entries(|path, _| { paths.push(path); Ok(()) }).unwrap();
        assert_eq!(paths, [PathBuf::from("boot/vmlinuz-virt")]);
    }

    /// A tarball's files are those below its one top directory, relative to it; a file
    /// outside it, beside it or in a second one is an error.
    #[test]
    fn a_tarball_is_read_below_its_top_directory() {
        let paths = |files: &[(&str, &[u8])]| {
            let mut paths = Vec::new();
            Package::tarball(member(files)).process_entries(|path, _| { paths.push(path); Ok(()) }).map(|()| paths)
        };
        let files: [(&str, &[u8]); 2] = [("k-1/Image", b"kernel"), ("k-1/lib/modules/1/modules.dep", b"")];
        assert_eq!(paths(&files).unwrap(), [PathBuf::from("Image"), "lib/modules/1/modules.dep".into()]);
        for (stray, expected) in [("k-2/Image", "k-2/Image: not below the tarball's one top directory, k-1"), ("k-1", "k-1: not below")] {
            let err = error(paths(&[files[0], (stray, b"")]));
            assert!(err.starts_with(expected), "{err}");
        }
    }

    /// An entry whose path leaves the directory it is unpacked into, or is not UTF-8,
    /// is an error, before anything sees it: in a tarball too.
    #[test]
    fn an_entry_outside_the_package_is_refused() {
        let bad = [(&b"../evil"[..], false), (b"/etc/evil", false), (b"./a/../../evil", true), (b"a/\xffb", false), (b"a/../../evil", false)];
        for (bad, symlink) in bad {
            let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Default::default()));
            let mut header = tar::Header::new_ustar();
            header.as_ustar_mut().unwrap().name[..bad.len()].copy_from_slice(bad);
            header.set_entry_type(if symlink { tar::EntryType::Symlink } else { tar::EntryType::Regular });
            header.set_size(0);
            header.set_cksum();
            tar.append(&header, &[][..]).unwrap();
            let bytes = tar.into_inner().unwrap().finish().unwrap();
            let package = Package { data: 0..bytes.len(), bytes: bytes.clone(), compression: Compression::Gzip, tarball: false };
            for package in [package, Package::tarball(bytes)] {
                let err = error(package.process_entries(|path, _| panic!("{} was let through", path.display())));
                assert!(err.ends_with(": not a plain relative UTF-8 path"), "{err}");
            }
        }
    }

    /// An index is read only if a known key signed all of it, in the one signature
    /// its first member holds.
    #[test]
    fn an_index_that_does_not_verify_is_refused() {
        let (mut flipped, signed_start) = signed_index(".SIGN.RSA.test.rsa.pub", &[], "P:x\n");
        let middle = (signed_start + flipped.len()) / 2;
        flipped[middle] ^= 1;
        let signed = |signer, extra: &[(&str, &[u8])]| signed_index(signer, extra, "P:x\n").0;
        for (archive, expected) in [
            (flipped, "does not verify"),
            (signed(".SIGN.RSA.other.rsa.pub", &[]), "unknown signer other.rsa.pub"),
            (signed(".SIGN.RSA256.test.rsa.pub", &[]), "unsupported index signature"),
            (signed(".SIGN.RSA.test.rsa.pub", &[("APKINDEX", b"P:evil\n")]), "more than one signature"),
        ] {
            let err = error(verify_index(&archive, &keys()));
            assert!(err.contains(expected), "{expected}: {err}");
        }
    }

    /// A package is refused unless it has its entry's size, its control member the
    /// entry's checksum and the rest the control's data hash. A flipped byte in a
    /// member's gzip MTIME, which the decompressor ignores, shows only in a hash.
    #[test]
    fn a_package_unlike_its_index_entry_is_refused() {
        fn mtime(bytes: &mut [u8], n: usize) {
            let start = (0..n).fold(0, |start, _| start + member_len(&bytes[start..]).unwrap());
            bytes[start + 4] ^= 1;
        }
        // Each edit, and whether the entry gives the new size.
        let cases: [(Edit, bool, &str); 5] = [
            (|b| mtime(b, 1), false, "control checksum"),
            (|b| mtime(b, 2), false, "data hash"),
            (|b| b.push(0), false, "size is"),
            (|b| { b.pop(); }, true, "data hash"),
            (|b| b.push(0), true, "data hash"),
        ];
        for (edit, resized, expected) in cases {
            let (mut bytes, entry) = package();
            let len = bytes.len();
            edit(&mut bytes);
            let entry = if resized { entry.replace(&format!("S:{len}"), &format!("S:{}", bytes.len())) } else { entry };
            let err = error(Package::verify(bytes, &PackageInfo::parse(&entry).unwrap()));
            assert!(err.contains(expected), "{expected}: {err}");
        }
    }
}
