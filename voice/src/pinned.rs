//! Files that are known by their hash, so that nobody else's is ever used: a file is read
//! once, and each part goes into the hash as it is read. A model's numbers are parsed on the
//! way, as there are too many for a second copy, but nothing comes of them unless the hash
//! is right at the end.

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
}

impl Pinned {
    /// Opens the file, to be read from its beginning to its end.
    pub fn open(&self, path: &Path) -> io::Result<Reader<'_>> {
        let file = File::open(path).map_err(|e| at(path, e))?;
        match file.metadata()?.len() == self.len as u64 {
            true => Ok(Reader { file, hash: Sha256::new(), pinned: self, path: path.into() }),
            false => Err(at(path, wrong("of another length than the one meant"))),
        }
    }

    /// The whole file, if it is the one meant.
    pub fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let mut reader = self.open(path)?;
        let mut bytes = vec![0; self.len];
        reader.fill(&mut bytes)?;
        reader.finish()?;
        Ok(bytes)
    }
}

impl Reader<'_> {
    /// The length the whole file has if it is the one meant.
    pub fn len(&self) -> usize {
        self.pinned.len
    }

    /// Reads the next bytes, as many as `to` takes.
    pub fn fill(&mut self, to: &mut [u8]) -> io::Result<()> {
        self.file.read_exact(to)?;
        self.hash.update(to);
        Ok(())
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
