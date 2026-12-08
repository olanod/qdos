//! U-Boot's environment blob, as `env export -c` writes it and `env import -c` reads it.
//!
//! Layout: a little-endian CRC-32 (IEEE) of bytes `4..SIZE`, then `key=value\0` entries
//! sorted by key, one more `\0`, and zero padding to [`SIZE`]. The 4-byte header is the
//! one of a U-Boot built without a redundant environment.
//!
//! Keys are limited to `[A-Za-z0-9_]` and values to `[A-Za-z0-9_ ]`, both non-empty, so
//! U-Boot's backslash escaping never applies. U-Boot's import also accepts leading blanks,
//! `#` comments, deleting entries (`key`, `key=`), escapes, entries in any order, and
//! content that runs to the end of the blob without a terminator; [`decode`] rejects all
//! but the order.

use core::{fmt, str};

/// Size of a blob in bytes.
pub const SIZE: usize = 4096;

const HEADER: usize = 4;

/// One encoded environment.
pub type Blob = [u8; SIZE];

/// Why a set of pairs cannot be encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodeError {
    /// A key is empty or has a byte outside `[A-Za-z0-9_]`.
    InvalidKey,
    /// A value is empty or has a byte outside `[A-Za-z0-9_ ]`.
    InvalidValue,
    /// The keys are not in ascending order, or two are equal.
    Unsorted,
    /// The entries and the terminator do not fit in the blob.
    TooLarge,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidKey => "invalid environment key",
            Self::InvalidValue => "invalid environment value",
            Self::Unsorted => "environment keys not in ascending order",
            Self::TooLarge => "environment does not fit in its blob",
        })
    }
}

impl core::error::Error for EncodeError {}

/// Encodes `pairs`, which must be sorted by key, as U-Boot's export writes them.
pub fn encode(pairs: &[(&str, &str)]) -> Result<Blob, EncodeError> {
    if !pairs.is_sorted_by(|a, b| a.0 < b.0) {
        return Err(EncodeError::Unsorted);
    }
    let mut end = HEADER;
    for (key, value) in pairs {
        if !is_key(key.as_bytes()) {
            return Err(EncodeError::InvalidKey);
        }
        if !is_value(value.as_bytes()) {
            return Err(EncodeError::InvalidValue);
        }
        end += key.len() + 1 + value.len() + 1;
        if end >= SIZE {
            return Err(EncodeError::TooLarge);
        }
    }
    Ok(write(pairs.iter().map(|(key, value)| (*key, value.as_bytes()))))
}

/// Writes `pairs` as U-Boot's export does, unchecked: [`encode`] checks them first, and
/// the state's own pairs are valid as made. What does not fit is cut.
pub(crate) fn write<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> Blob {
    let mut blob = [0; SIZE];
    let entries = pairs.into_iter().flat_map(|(key, value)| [key.as_bytes(), b"=", value, b"\0"]).flatten();
    for (to, from) in blob.iter_mut().skip(HEADER).zip(entries) {
        *to = *from;
    }
    let crc = crc32fast::hash(&blob[HEADER..]);
    blob[..HEADER].copy_from_slice(&crc.to_le_bytes());
    blob
}

/// Decodes `blob`, or returns `None` when its CRC does not match or its content is not
/// well formed. Bytes after the terminator are ignored, as U-Boot ignores them.
pub fn decode(blob: &Blob) -> Option<Entries<'_>> {
    let (crc, data) = blob.split_at(HEADER);
    if crc != crc32fast::hash(data).to_le_bytes() {
        return None;
    }
    let mut len = 0;
    for entry in data.split_inclusive(|&b| b == 0) {
        // None when the content runs to the end without a terminator.
        let entry = entry.strip_suffix(&[0])?;
        if entry.is_empty() {
            return Some(Entries { rest: str::from_utf8(data.get(..len)?).ok()? });
        }
        let mut parts = entry.splitn(2, |&b| b == b'=');
        if !is_key(parts.next()?) || !is_value(parts.next()?) {
            return None;
        }
        len += entry.len() + 1;
    }
    None
}

/// The `(key, value)` pairs of a decoded blob, in the order they are stored.
///
/// Keys are unique in blobs from U-Boot or [`encode`].
#[derive(Clone, Debug)]
pub struct Entries<'a> {
    rest: &'a str,
}

impl<'a> Iterator for Entries<'a> {
    type Item = (&'a str, &'a str);

    fn next(&mut self) -> Option<Self::Item> {
        let (entry, rest) = self.rest.split_once('\0')?;
        self.rest = rest;
        entry.split_once('=')
    }
}

fn is_key(s: &[u8]) -> bool {
    !s.is_empty() && s.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_value(s: &[u8]) -> bool {
    !s.is_empty()
        && s.iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b' ')
}
