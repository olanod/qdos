//! Update bundles: a signed manifest and the image of a slot partition, and how one is
//! written to the inactive slot (`docs/boot-updates.md`, "Writing a slot").
//!
//! A bundle, in this order:
//!
//! | bytes | content |
//! |---|---|
//! | 8 | [`MAGIC`] |
//! | 2 | the manifest's length `n`, little-endian, at most [`MANIFEST_MAX`] |
//! | `n` | the [`Manifest`], in postcard |
//! | 64 | an ed25519 signature over [`MAGIC`] followed by the manifest's bytes |
//! | `image_len` | the image: the slot partition, cut after its last used block |
//!
//! The signed message starts with the tag, so a signature made by the same key over
//! another kind of object (the companion's firmware will have its own tag) cannot pass
//! for one over a slot image.

use std::{
    fmt,
    fs::File,
    io::{self, Read, Write},
    ops::Range,
    os::unix::fs::FileExt,
};

use ed25519_dalek::{Signature, Signer};
pub use ed25519_dalek::{SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The format tag, which also opens the signed message.
pub const MAGIC: [u8; 8] = *b"QDSLOT01";
/// The longest manifest a reader takes.
pub const MANIFEST_MAX: usize = 1024;
/// The longest board name.
pub const BOARD_MAX: usize = 64;
/// The unit of an image, and the first block, which is written last.
pub const BLOCK: u64 = 4096;
const SIGNATURE: usize = 64;
/// How much of the image is held in memory at a time.
const CHUNK: u64 = 1 << 20;

/// What a bundle says about its image.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// The board the image is for, as the device names itself.
    pub board: String,
    pub version: u64,
    /// The image's length in bytes: whole blocks, at least one.
    pub image_len: u64,
    pub image_sha256: [u8; 32],
}

/// Which versions a device takes. The policy is not decided, so the caller says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Versions {
    Any,
    /// Only versions greater than this one.
    Above(u64),
}

/// What the device accepts.
#[derive(Clone, Copy, Debug)]
pub struct Accept<'a> {
    pub key: &'a VerifyingKey,
    pub board: &'a str,
    pub versions: Versions,
}

/// Why a bundle was not applied.
#[derive(Debug)]
pub enum Error {
    /// Reading the bundle failed.
    Read(io::Error),
    /// The bundle ended before its image did.
    Truncated,
    /// It does not start with [`MAGIC`].
    Magic,
    /// The header gives a manifest longer than [`MANIFEST_MAX`].
    ManifestLength(usize),
    /// The signature does not hold for the key.
    Signature,
    /// Signed, but not a manifest of this format, or with bytes after it.
    Manifest,
    /// The manifest names another board.
    Board(String),
    /// The version is one the caller refuses.
    Version(u64),
    /// The image is not whole blocks, is empty, or is larger than the slot.
    ImageLength(u64),
    /// The image is not the one the manifest names.
    Hash,
    /// What the slot gives back is not what was written.
    ReadBack,
    /// Writing, syncing or reading the slot failed.
    Slot(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(e) => write!(f, "reading the bundle: {e}"),
            Self::Truncated => f.write_str("the bundle ends before its image does"),
            Self::Magic => f.write_str("not a slot bundle"),
            Self::ManifestLength(n) => write!(f, "a manifest of {n} bytes, at most {MANIFEST_MAX} allowed"),
            Self::Signature => f.write_str("the bundle's signature does not hold"),
            Self::Manifest => f.write_str("the signed manifest cannot be read"),
            Self::Board(board) => write!(f, "the bundle is for board {board:?}"),
            Self::Version(v) => write!(f, "version {v} is refused"),
            Self::ImageLength(n) => write!(f, "an image of {n} bytes does not fit the slot in whole blocks"),
            Self::Hash => f.write_str("the image does not match the manifest's hash"),
            Self::ReadBack => f.write_str("the slot does not read back what was written"),
            Self::Slot(e) => write!(f, "the slot failed: {e}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read(e) | Self::Slot(e) => Some(e),
            _ => None,
        }
    }
}

/// The partition an image is written to.
pub trait Slot {
    /// Its size in bytes.
    fn size(&self) -> u64;
    /// Writes all of `buf` at `offset` from the slot's start.
    fn write_at(&mut self, buf: &[u8], offset: u64) -> io::Result<()>;
    /// Fills `buf` from `offset`, to check what was written. To catch a bad medium it
    /// has to read past the page cache; [`FileSlot`] does not.
    fn read_back(&mut self, buf: &mut [u8], offset: u64) -> io::Result<()>;
    /// Returns once what was written is on the medium, as far as the kernel can tell.
    fn sync(&mut self) -> io::Result<()>;
}

/// A byte range of a file: a partition of an image file, or all of a block device.
pub struct FileSlot<'a> {
    file: &'a File,
    range: Range<u64>,
}

impl<'a> FileSlot<'a> {
    pub fn new(file: &'a File, range: Range<u64>) -> Self {
        Self { file, range }
    }

    /// The file offset of `len` bytes at `offset`, if they lie inside the slot.
    fn at(&self, offset: u64, len: usize) -> io::Result<u64> {
        match offset.checked_add(len as u64) {
            Some(end) if end <= self.size() => Ok(self.range.start + offset),
            _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "outside the slot")),
        }
    }
}

impl Slot for FileSlot<'_> {
    fn size(&self) -> u64 {
        self.range.end.saturating_sub(self.range.start)
    }

    fn write_at(&mut self, buf: &[u8], offset: u64) -> io::Result<()> {
        self.file.write_all_at(buf, self.at(offset, buf.len())?)
    }

    /// Reads through the page cache, which still holds what was just written: this
    /// cannot see a medium that lost it.
    fn read_back(&mut self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        self.file.read_exact_at(buf, self.at(offset, buf.len())?)
    }

    fn sync(&mut self) -> io::Result<()> {
        self.file.sync_data()
    }
}

/// Writes a bundle of `image` for `board` at `version`, signed with `key`.
pub fn write(out: &mut impl Write, board: &str, version: u64, image: &[u8], key: &SigningKey) -> io::Result<()> {
    let invalid = |what: String| Err(io::Error::new(io::ErrorKind::InvalidInput, what));
    if board.len() > BOARD_MAX {
        return invalid(format!("board name of {} bytes, at most {BOARD_MAX} allowed", board.len()));
    }
    let image_len = image.len() as u64;
    if !whole_blocks(image_len) {
        return invalid(format!("an image of {image_len} bytes is not whole blocks of {BLOCK}"));
    }
    let manifest = Manifest { board: board.into(), version, image_len, image_sha256: Sha256::digest(image).into() };
    let manifest = postcard::to_allocvec(&manifest).map_err(io::Error::other)?;
    let signature = key.sign(&[&MAGIC[..], &manifest].concat());
    out.write_all(&MAGIC)?;
    out.write_all(&(manifest.len() as u16).to_le_bytes())?;
    out.write_all(&manifest)?;
    out.write_all(&signature.to_bytes())?;
    out.write_all(image)
}

/// A bundle whose header [`read_header`] verified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verified {
    pub manifest: Manifest,
    /// The SHA-256 of the signed message, the tag followed by the manifest's bytes: it
    /// names the bundle, and through the manifest's hash its image too.
    pub id: [u8; 32],
}

/// Reads the header, the manifest and the signature from `bundle`, and checks them
/// against `accept`: the signature first, nothing but the 10-byte header parsed before
/// it holds, then the manifest, which must decode with no byte left over, name the
/// board and a version `accept` takes. `bundle` is left at the image's first byte.
pub fn read_header(bundle: &mut impl Read, accept: &Accept) -> Result<Verified, Error> {
    let mut header = [0; MAGIC.len() + 2];
    read_exact(bundle, &mut header)?;
    if header[..MAGIC.len()] != MAGIC {
        return Err(Error::Magic);
    }
    let len = u16::from_le_bytes([header[8], header[9]]) as usize;
    if len > MANIFEST_MAX {
        return Err(Error::ManifestLength(len));
    }
    let mut message = MAGIC.to_vec();
    message.resize(MAGIC.len() + len, 0);
    read_exact(bundle, &mut message[MAGIC.len()..])?;
    let mut signature = [0; SIGNATURE];
    read_exact(bundle, &mut signature)?;
    accept
        .key
        .verify_strict(&message, &Signature::from_bytes(&signature))
        .map_err(|_| Error::Signature)?;

    let manifest = match postcard::take_from_bytes::<Manifest>(&message[MAGIC.len()..]) {
        Ok((manifest, [])) => manifest,
        _ => return Err(Error::Manifest),
    };
    if manifest.board != accept.board {
        return Err(Error::Board(manifest.board));
    }
    if let Versions::Above(n) = accept.versions
        && manifest.version <= n
    {
        return Err(Error::Version(manifest.version));
    }
    Ok(Verified { manifest, id: Sha256::digest(&message).into() })
}

/// Writes the image of `manifest`, the next `image_len` bytes of `bundle`, to `slot`,
/// in the order of "Writing a slot": the length checked against the slot; the slot's
/// first block wiped and synced; the rest of the image written, hashed on the way, and
/// synced; the hash compared; the written range read back and its hash compared; the
/// first block written and synced. What follows the image in `bundle` is not read: a
/// drive is longer than the bundle on it.
///
/// After an error the slot's first block is zeros, so U-Boot finds no filesystem in
/// it, unless the error came before the wipe was written or from the last sync.
/// Nothing is armed: that is the caller's step, after this returned `Ok`.
///
/// Limits of the read-back: it covers all but the first block, which is written after
/// it and never read back; and it is only as good as [`Slot::read_back`]. On a
/// [`FileSlot`] it reads the page cache, which still holds what was just written, so
/// it cannot fail for a bad medium; it catches little more than a write that went
/// somewhere else.
pub fn write_image(bundle: &mut impl Read, manifest: &Manifest, slot: &mut impl Slot) -> Result<(), Error> {
    let len = manifest.image_len;
    if !whole_blocks(len) || len > slot.size() {
        return Err(Error::ImageLength(len));
    }

    slot.write_at(&[0; BLOCK as usize], 0).map_err(Error::Slot)?;
    slot.sync().map_err(Error::Slot)?;

    let mut first = [0; BLOCK as usize];
    read_exact(bundle, &mut first)?;
    let mut hash = Sha256::new_with_prefix(first);
    let mut buf = vec![0; CHUNK.min(len) as usize];
    for (at, chunk) in chunks(len) {
        let buf = &mut buf[..chunk];
        read_exact(bundle, buf)?;
        hash.update(&*buf);
        slot.write_at(buf, at).map_err(Error::Slot)?;
    }
    slot.sync().map_err(Error::Slot)?;
    if hash.finalize()[..] != manifest.image_sha256 {
        return Err(Error::Hash);
    }

    if hash_back(slot, len, Sha256::new_with_prefix(first), &mut buf).map_err(Error::Slot)? != manifest.image_sha256 {
        return Err(Error::ReadBack);
    }

    slot.write_at(&first, 0).map_err(Error::Slot)?;
    slot.sync().map_err(Error::Slot)?;
    Ok(())
}

/// Whether `slot` starts with an image of `len` bytes whose SHA-256 is `sha256`, first
/// block included, as far as [`Slot::read_back`] can tell.
pub fn holds(slot: &mut impl Slot, len: u64, sha256: &[u8; 32]) -> io::Result<bool> {
    if !whole_blocks(len) || len > slot.size() {
        return Ok(false);
    }
    let mut first = [0; BLOCK as usize];
    slot.read_back(&mut first, 0)?;
    let mut buf = vec![0; CHUNK.min(len) as usize];
    Ok(hash_back(slot, len, Sha256::new_with_prefix(first), &mut buf)? == *sha256)
}

/// `hash` continued over what `slot` reads back of the first `len` bytes after the
/// first block, through `buf`.
fn hash_back(slot: &mut impl Slot, len: u64, mut hash: Sha256, buf: &mut [u8]) -> io::Result<[u8; 32]> {
    for (at, chunk) in chunks(len) {
        let buf = &mut buf[..chunk];
        slot.read_back(buf, at)?;
        hash.update(&*buf);
    }
    Ok(hash.finalize().into())
}

/// Whether an image of `len` bytes is whole blocks, at least one.
fn whole_blocks(len: u64) -> bool {
    len != 0 && len.is_multiple_of(BLOCK)
}

/// The offsets and lengths of the pieces of an image of `len` bytes after its first block.
fn chunks(len: u64) -> impl Iterator<Item = (u64, usize)> {
    (BLOCK..len).step_by(CHUNK as usize).map(move |at| (at, CHUNK.min(len - at) as usize))
}

fn read_exact(bundle: &mut impl Read, buf: &mut [u8]) -> Result<(), Error> {
    bundle.read_exact(buf).map_err(|e| match e.kind() {
        io::ErrorKind::UnexpectedEof => Error::Truncated,
        _ => Error::Read(e),
    })
}
