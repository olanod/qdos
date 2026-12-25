//! Files that are known by their hash, so that nobody else's is ever used: a file is read
//! once, and each part goes into the hash as it is read. A model's numbers are parsed on the
//! way, as there are too many for a second copy, but nothing comes of them unless the hash
//! is right at the end.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

/// What a file has to be.
pub struct Pinned {
    pub len: usize,
    /// In small hexadecimal digits.
    pub sha256: &'static str,
}

/// A file on its way through the hash.
pub struct Reader<'a> {
    file: File,
    hash: Sha256,
    pinned: &'a Pinned,
    path: PathBuf,
    /// Bytes still to be read, as the file may have grown since it was opened.
    left: usize,
}

impl Pinned {
    /// Opens the file, to be read from its beginning to its end.
    pub fn open(&self, path: &Path) -> io::Result<Reader<'_>> {
        let file = File::open(path).map_err(|e| at(path, e))?;
        match file.metadata()?.len() == self.len as u64 {
            true => Ok(Reader { file, hash: Sha256::new(), pinned: self, path: path.into(), left: self.len }),
            false => Err(at(path, wrong("of another length than the one meant"))),
        }
    }
}

impl Reader<'_> {
    /// How many bytes are still to come, if it is the file meant.
    pub fn left(&self) -> usize {
        self.left
    }

    /// Reads the next bytes, as many as `to` takes.
    pub fn fill(&mut self, to: &mut [u8]) -> io::Result<()> {
        self.left = self.left.checked_sub(to.len()).ok_or_else(|| self.wrong("it is shorter than it says"))?;
        self.file.read_exact(to).map_err(|e| at(&self.path, e))?;
        self.hash.update(to);
        Ok(())
    }

    /// All of the file, if it is the one meant.
    pub fn read(mut self) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; self.left];
        self.fill(&mut bytes)?;
        self.finish()?;
        Ok(bytes)
    }

    /// An error of this file. What is in it stays out of `what`, which goes to the log, as long
    /// as nobody knows whose it is.
    pub fn wrong(&self, what: &str) -> io::Error {
        at(&self.path, wrong(what))
    }

    /// Whether what was read is the file meant, from its beginning to its end.
    pub fn finish(self) -> io::Result<()> {
        match hex(&self.hash.finalize()) == self.pinned.sha256 {
            true => Ok(()),
            false => Err(at(&self.path, wrong("not the file meant"))),
        }
    }
}

/// The error `e`, with the file it is of.
fn at(path: &Path, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {e}", path.display()))
}

pub fn wrong(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.into())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write};

    #[test]
    fn a_file_that_grows_is_read_no_further() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("grows");
        fs::write(&path, b"eight by").unwrap();
        let pinned = Pinned { len: 8, sha256: hex(&Sha256::digest(b"eight by")).leak() };
        let mut reader = pinned.open(&path).unwrap();
        fs::File::options().append(true).open(&path).unwrap().write_all(&[0; 1000]).unwrap();
        reader.fill(&mut [0; 6]).unwrap();
        assert_eq!(reader.left(), 2);
        let error = reader.fill(&mut [0; 3]).unwrap_err();
        assert!(error.to_string().starts_with(path.to_str().unwrap()), "{error}");
        assert_eq!(pinned.open(&path).err().unwrap().kind(), io::ErrorKind::InvalidData);
    }
}
