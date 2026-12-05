//! Debian repositories: the `Release` text `InRelease` signs, the `Packages` index it
//! pins by SHA-256, and `.deb` files, which are `ar` archives.

use crate::apk::Compression;
use std::{io, ops::Range};

fn error(why: impl Into<String>) -> io::Error {
    io::Error::other(why.into())
}

/// Deb822 fields: `Key: value` lines, each continued by the lines after it that
/// start with a space.
pub struct Fields<'a>(&'a str);

impl<'a> Fields<'a> {
    /// A single-line field's value.
    pub fn get(&self, key: &str) -> Option<&'a str> {
        self.0.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':')).map(str::trim)
    }

    /// A required single-line field's value.
    pub fn require(&self, key: &str) -> io::Result<&'a str> {
        self.get(key).ok_or_else(|| error(format!("no {key} field")))
    }

    /// The continuation lines of a multi-line field.
    fn lines(&self, key: &str) -> impl Iterator<Item = &'a str> {
        let mut lines = self.0.lines();
        let found = lines.by_ref().any(|l| l.strip_prefix(key).and_then(|l| l.strip_prefix(':')).is_some());
        lines.take_while(move |l| found && l.starts_with(' ')).map(str::trim)
    }
}

/// The text `InRelease` signs.
pub struct Release<'a>(Fields<'a>);

impl<'a> Release<'a> {
    pub fn new(text: &'a str) -> Self {
        Release(Fields(text))
    }

    /// Fails unless it is of `suite` and lists `component` and `arch`: another suite's
    /// or architecture's index carries an equally good signature.
    pub fn check(&self, suite: &str, component: &str, arch: &str) -> io::Result<()> {
        if !["Suite", "Codename"].iter().any(|key| self.0.get(key) == Some(suite)) {
            return Err(error(format!("of suite {:?}, not {suite}", self.0.get("Suite").unwrap_or_default())));
        }
        for (key, wanted) in [("Components", component), ("Architectures", arch)] {
            if !self.0.require(key)?.split_whitespace().any(|v| v == wanted) {
                return Err(error(format!("its {key} do not include {wanted}")));
            }
        }
        Ok(())
    }

    /// The size and SHA-256 the `SHA256` field gives for `path`.
    pub fn sha256(&self, path: &str) -> io::Result<(u64, &'a str)> {
        self.0
            .lines("SHA256")
            .find_map(|l| match l.split_whitespace().collect::<Vec<_>>()[..] {
                [sha256, size, p] if p == path => Some((size.parse().ok()?, sha256)),
                _ => None,
            })
            .ok_or_else(|| error(format!("no SHA-256 for {path}")))
    }
}

/// The one stanza of `Packages` for package `name`. A name listed twice is an error:
/// qdboot does not compare Debian versions.
pub fn stanza<'a>(packages: &'a str, name: &str) -> io::Result<Option<Fields<'a>>> {
    let mut found = packages.split("\n\n").map(Fields).filter(|s| s.get("Package") == Some(name));
    let first = found.next();
    match found.next() {
        None => Ok(first),
        Some(_) => Err(error(format!("{name} is listed more than once"))),
    }
}

/// Where the `data.tar` member of a `.deb` is, and how it is compressed. The
/// control member is not read: the index vouches for the whole file.
pub fn data(deb: &[u8]) -> io::Result<(Range<usize>, Compression)> {
    let mut members = Members { deb, at: 8 };
    if deb.get(..8) != Some(b"!<arch>\n") {
        return Err(error("not an ar archive"));
    }
    match members.next().transpose()? {
        Some(("debian-binary", range)) if deb[range.clone()].starts_with(b"2.") => {}
        _ => return Err(error("not a version 2 Debian package")),
    }
    for member in members {
        let (name, range) = member?;
        let compression = match name.strip_prefix("data.tar") {
            Some(".gz") => Compression::Gzip,
            Some(".xz") => Compression::Xz,
            Some(other) => return Err(error(format!("data.tar{other}: a compression qdboot cannot unpack"))),
            None => continue,
        };
        return Ok((range, compression));
    }
    Err(error("no data.tar member"))
}

/// The members of an `ar` archive: 60-byte headers, each followed by its data,
/// padded to an even length.
struct Members<'a> {
    deb: &'a [u8],
    at: usize,
}

impl<'a> Iterator for Members<'a> {
    type Item = io::Result<(&'a str, Range<usize>)>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.at == self.deb.len() {
            return None;
        }
        let member = (|| {
            let header = self.deb.get(self.at..self.at + 60).ok_or_else(|| error("a truncated ar header"))?;
            let text = |range: Range<usize>| std::str::from_utf8(&header[range]).map(str::trim_end);
            let (name, size) = match (text(0..16), text(48..58), &header[58..60]) {
                (Ok(name), Ok(size), b"`\n") => (name.trim_end_matches('/'), size.parse::<usize>()),
                _ => return Err(error("a bad ar header")),
            };
            let start = self.at + 60;
            let end = size.ok().and_then(|s| start.checked_add(s)).filter(|&e| e <= self.deb.len());
            let end = end.ok_or_else(|| error(format!("{name}: runs past the archive")))?;
            self.at = (end + end % 2).min(self.deb.len());
            Ok((name, start..end))
        })();
        if member.is_err() {
            self.at = self.deb.len();
        }
        Some(member)
    }
}

#[cfg(test)]
pub mod testing {
    /// An `ar` archive of `members`.
    pub fn ar(members: &[(&str, &[u8])]) -> Vec<u8> {
        let mut ar = b"!<arch>\n".to_vec();
        for (name, data) in members {
            ar.extend(format!("{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n", 0, 0, 0, 100644, data.len()).as_bytes());
            ar.extend_from_slice(data);
            if data.len() % 2 == 1 {
                ar.push(b'\n');
            }
        }
        ar
    }
}

#[cfg(test)]
mod tests {
    use super::{testing::ar, *};

    const RELEASE: &str = "Origin: a733-trixie\nSuite: a733-trixie\nCodename: a733-trixie\n\
        Architectures: all amd64 arm64\nComponents: main\nMD5Sum:\n 0123 164663 main/binary-arm64/Packages\n\
        SHA256:\n abcd   35889 main/binary-arm64/Packages.gz\n d27b   164663 main/binary-arm64/Packages\n\
        SHA512:\n ffff 1 main/binary-arm64/Packages\n";

    #[test]
    fn release() {
        let release = Release::new(RELEASE);
        assert_eq!(release.sha256("main/binary-arm64/Packages").unwrap(), (164663, "d27b"));
        assert!(release.sha256("main/binary-riscv64/Packages").is_err());
        release.check("a733-trixie", "main", "arm64").unwrap();
        // The suite may be named by either field.
        for other in ["Suite: stable", "Codename: trixie"] {
            let field = other.split(':').next().unwrap();
            let text = RELEASE.replace(&format!("{field}: a733-trixie"), other);
            Release::new(&text).check("a733-trixie", "main", "arm64").unwrap();
        }
        for (suite, component, arch, expected) in [
            ("a733-bookworm", "main", "arm64", "of suite \"a733-trixie\""),
            ("a733-trixie", "non-free", "arm64", "Components do not include non-free"),
            ("a733-trixie", "main", "riscv64", "Architectures do not include riscv64"),
        ] {
            let err = release.check(suite, component, arch).unwrap_err().to_string();
            assert!(err.contains(expected), "{err}");
        }
    }

    #[test]
    fn stanzas() {
        let packages = "Package: a\nVersion: 1\nDescription: x\n Package: b\n\nPackage: b\nVersion: 2\n\nPackage: c\n\nPackage: c\n";
        assert_eq!(stanza(packages, "a").unwrap().unwrap().get("Version"), Some("1"));
        assert_eq!(stanza(packages, "b").unwrap().unwrap().get("Version"), Some("2"));
        assert!(stanza(packages, "d").unwrap().is_none());
        assert!(stanza(packages, "c").err().unwrap().to_string().contains("more than once"));
    }

    #[test]
    fn deb_members() {
        let deb = ar(&[("debian-binary", b"2.0\n"), ("control.tar.xz", b"c"), ("data.tar.xz", b"data")]);
        let (range, compression) = data(&deb).unwrap();
        assert_eq!((&deb[range], compression), (&b"data"[..], Compression::Xz));
        for (bad, expected) in [
            (ar(&[("control.tar.xz", b"c"), ("data.tar.xz", b"d")]), "not a version 2"),
            (ar(&[("debian-binary", b"3.0\n"), ("data.tar.xz", b"d")]), "not a version 2"),
            (ar(&[("debian-binary", b"2.0\n"), ("data.tar.zst", b"d")]), "a compression qdboot cannot unpack"),
            (ar(&[("debian-binary", b"2.0\n"), ("control.tar.xz", b"c")]), "no data.tar"),
            (b"!<arch\n".to_vec(), "not an ar archive"),
        ] {
            let err = data(&bad).unwrap_err().to_string();
            assert!(err.contains(expected), "{expected}: {err}");
        }
        let mut long = deb.clone();
        long.truncate(deb.len() - 1);
        assert!(data(&long).unwrap_err().to_string().contains("data.tar.xz: runs past the archive"));
    }
}
