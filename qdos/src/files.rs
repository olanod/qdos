//! A file of the user's, which an app gets as they choose it ([`Request::File`](crate::Request::File)):
//! a descriptor to read it from, and its name, but not where it is.

use std::{fs::File, io, ops::Deref, os::fd::OwnedFd, path::Path};

use serde::{Deserialize, Serialize};

/// The most endings an app may ask for at once, and the longest one.
pub const MAX_ENDINGS: usize = 16;
pub const MAX_ENDING: usize = 8;
/// The longest a file's name may be, in bytes, as Linux has it.
pub const MAX_NAME: usize = 255;

/// The files an app can read, by how their names end: `txt` for `peas.txt`. Up to
/// `MAX_ENDINGS` of up to `MAX_ENDING` lowercase ASCII letters and digits; or none, for any
/// file. It helps the user to choose, and promises nothing about what comes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<String>")]
pub struct Endings(Vec<String>);

impl Endings {
    /// These, unless they are more or longer than may be, or of other characters.
    pub fn new(endings: impl IntoIterator<Item = impl Into<String>>) -> Result<Endings, String> {
        endings.into_iter().map(Into::into).collect::<Vec<_>>().try_into()
    }
}

impl TryFrom<Vec<String>> for Endings {
    type Error = String;

    fn try_from(endings: Vec<String>) -> Result<Self, String> {
        let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
        let is_ending = |ending: &String| (1..=MAX_ENDING).contains(&ending.len()) && ending.chars().all(allowed);
        match endings.len() <= MAX_ENDINGS && endings.iter().all(is_ending) {
            true => Ok(Endings(endings)),
            false => {
                Err(format!("{endings:?} are not up to {MAX_ENDINGS} endings of up to {MAX_ENDING} of a-z and 0-9"))
            }
        }
    }
}

impl Deref for Endings {
    type Target = [String];

    fn deref(&self) -> &[String] {
        &self.0
    }
}

/// The file that the user chose, to read.
#[derive(Debug, Serialize, Deserialize)]
pub struct Chosen {
    pub name: Name,
    #[serde(with = "conduits::fd")]
    pub fd: OwnedFd,
}

impl Chosen {
    /// The file, to read: by another descriptor, which reads on from where any other is.
    pub fn file(&self) -> io::Result<File> {
        self.fd.try_clone().map(File::from)
    }
}

/// Why there is no file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoFile {
    /// The user is not asked, as they are not in the app.
    Elsewhere,
    /// The user chose none.
    Cancelled,
    /// There is nothing here that lets the user choose, or it failed.
    NoPicker,
    /// The user chose one that can't be read.
    Unreadable,
}

/// A file's name, for an app to show: 1 to `MAX_NAME` bytes, with no `/`, no control characters,
/// and none that turn text round, by which `txt.exe` reads as `exe.txt`; and neither `.` nor `..`,
/// so that it is no path even where it is taken for one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Name(String);

impl Name {
    /// The name of the file at `path`, if it has one. What can't be in a `Name` is replaced
    /// by `�`, and what is too long is cut off.
    pub fn of(path: &Path) -> Option<Name> {
        let name = path.file_name()?.to_string_lossy().replace(is_hidden, "\u{fffd}");
        let end = name.floor_char_boundary(MAX_NAME);
        Name::try_from(name.get(..end)?.to_string()).ok()
    }
}

/// Whether `c` does something to the text it is in rather than show: a control character, or one
/// of Unicode's `Bidi_Control`.
fn is_hidden(c: char) -> bool {
    let turns = matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    c.is_control() || turns
}

impl TryFrom<String> for Name {
    type Error = String;

    fn try_from(name: String) -> Result<Self, String> {
        let forbidden = |c: char| c == '/' || is_hidden(c);
        match (1..=MAX_NAME).contains(&name.len()) && !name.contains(forbidden) && name != "." && name != ".." {
            true => Ok(Name(name)),
            false => Err(format!("{name:?} is not a file's name")),
        }
    }
}

impl Deref for Name {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conduits::{decode, encode};
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    /// Both are checked as they are decoded.
    #[test]
    fn only_short_plain_endings_are_taken() {
        let endings = |endings: &[&str]| endings.iter().map(|ending| ending.to_string()).collect::<Vec<_>>();
        for good in [endings(&[]), endings(&["txt", "mp3"]), endings(&["markdown"; MAX_ENDINGS])] {
            assert_eq!(decode::<Endings>(&encode(&good).unwrap()).unwrap().to_vec(), good);
        }
        for bad in [&["txt"; MAX_ENDINGS + 1][..], &["txt", ""], &["TXT"], &["*"], &["a/b"], &["markdowns"], &["é"]] {
            assert!(decode::<Endings>(&encode(&endings(bad)).unwrap()).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_name_is_no_path() {
        let long = "a".repeat(MAX_NAME);
        for good in ["peas.txt", "...", "אפונה.txt", ".notes", "Größe 2\\3 *", &long] {
            assert_eq!(decode::<Name>(&encode(&good.to_string()).unwrap()).as_deref(), Ok(good));
        }
        for bad in ["", ".", "..", "/", "a/b", "../a", "a\0", "a\nb", "a\u{202e}b", &format!("{long}a")] {
            assert!(decode::<Name>(&encode(&bad.to_string()).unwrap()).is_err(), "{bad:?}");
        }
    }

    /// Whatever a file is called, an app can be told.
    #[test]
    fn every_file_has_a_name() {
        let named = |name: &[u8]| Name::of(&Path::new("/home/robin").join(OsStr::from_bytes(name)));
        for (file, name) in [
            (&b"peas.txt"[..], "peas.txt".to_string()),
            (b"two\nlines", "two\u{fffd}lines".into()),
            ("peas \u{202e}txt.exe".as_bytes(), "peas \u{fffd}txt.exe".into()),
            (b"\xff.txt", "\u{fffd}.txt".into()),
            // Each takes three bytes as text.
            (&[0xff; MAX_NAME], "\u{fffd}".repeat(MAX_NAME / 3)),
            (&[&b"a"[..], &[0xff; MAX_NAME - 1]].concat(), "a".to_string() + &"\u{fffd}".repeat(MAX_NAME / 3 - 1)),
        ] {
            assert_eq!(named(file).as_deref(), Some(&*name));
        }
        assert_eq!(Name::of(Path::new("/")), None);
    }
}
