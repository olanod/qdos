//! Update bundles: a signed manifest and the image of a slot partition, and how one is
//! written to the inactive slot (`docs/how-it-works.md`, "Updates").
//!
//! A bundle, in this order:
//!
//! | bytes | content |
//! |---|---|
//! | 8 | [`MAGIC`] |
//! | 2 | the manifest's length `n`, little-endian, at most [`MANIFEST_MAX`] |
//! | `n` | the [`Manifest`], in postcard |
//! | 29792 | an SLH-DSA-SHA2-256s signature over [`MAGIC`] followed by the manifest's bytes |
//! | `image_len` | the image: the slot partition, cut after its last used block |
//!
//! The signed message starts with the tag, so a signature made by the same key over
//! another kind of object (the companion's firmware will have its own tag) cannot pass
//! for one over a slot image.
//!
//! The signature is SLH-DSA (FIPS 205), hash-based, with the parameter set
//! SLH-DSA-SHA2-256s: pure, not pre-hashed, with an empty context, and deterministic,
//! so the same key gives the same bundle for the same image. The format before,
//! `QDSLOT01`, was signed with Ed25519; its tag is not [`MAGIC`], so it is refused.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::{
    fmt,
    fs::File,
    io::{self, Read, Write},
    ops::Range,
    os::unix::fs::FileExt,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
pub use slh_dsa::signature::Keypair;
use slh_dsa::{
    Sha2_256s, Signature,
    signature::{Signer, Verifier},
};

/// The key bundles are signed with.
pub type SigningKey = slh_dsa::SigningKey<Sha2_256s>;
/// The key bundles are checked with.
pub type VerifyingKey = slh_dsa::VerifyingKey<Sha2_256s>;

/// The format tag, which also opens the signed message.
pub const MAGIC: [u8; 8] = *b"QDSLOT02";
/// The longest manifest a reader takes.
pub const MANIFEST_MAX: usize = 1024;
/// The longest board name.
pub const BOARD_MAX: usize = 64;
/// The unit of an image, and the first block, which is written last.
pub const BLOCK: u64 = 4096;
/// The length of a signature.
pub const SIGNATURE: usize = 29_792;
/// The length of a public key: PK.seed, then PK.root.
pub const PUBLIC_KEY: usize = 64;
/// The length of a secret key: SK.seed, SK.prf, then the public key.
pub const SECRET_KEY: usize = 128;
/// The length of the seeds a key pair is made from: SK.seed, SK.prf, PK.seed.
pub const SEEDS: usize = 96;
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

/// What the device accepts: bundles signed with `key` for `board`, at any version.
#[derive(Clone, Copy, Debug)]
pub struct Accept<'a> {
    pub key: &'a VerifyingKey,
    pub board: &'a str,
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

/// The key pair of `seeds`, which the caller draws from a random source as
/// `slh_keygen` does (FIPS 205, algorithm 21).
pub fn key_pair(seeds: &[u8; SEEDS]) -> SigningKey {
    let (sk_seed, rest) = seeds.split_at(SEEDS / 3);
    let (sk_prf, pk_seed) = rest.split_at(SEEDS / 3);
    SigningKey::slh_keygen_internal(sk_seed, sk_prf, pk_seed)
}

/// The secret key `bytes` encode, if its public half is the one its seeds give.
pub fn secret_key(bytes: &[u8]) -> Option<SigningKey> {
    let key = key_pair(bytes.first_chunk()?);
    (key.to_bytes()[..] == *bytes).then_some(key)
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
    let signature = sign(key, &[&MAGIC[..], &manifest].concat());
    out.write_all(&MAGIC)?;
    out.write_all(&(manifest.len() as u16).to_le_bytes())?;
    out.write_all(&manifest)?;
    out.write_all(&signature)?;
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
/// it holds, then the manifest, which must decode with no byte left over and name the
/// board `accept` takes. `bundle` is left at the image's first byte.
pub fn read_header(bundle: &mut impl Read, accept: &Accept) -> Result<Verified, Error> {
    let mut header = [0; MAGIC.len() + 2];
    read_exact(bundle, &mut header)?;
    let [tag @ .., len_0, len_1] = header;
    if tag != MAGIC {
        return Err(Error::Magic);
    }
    let len = u16::from_le_bytes([len_0, len_1]) as usize;
    if len > MANIFEST_MAX {
        return Err(Error::ManifestLength(len));
    }
    let mut bytes = vec![0; len];
    read_exact(bundle, &mut bytes)?;
    let mut signature = vec![0; SIGNATURE];
    read_exact(bundle, &mut signature)?;
    let message = [&MAGIC[..], &bytes].concat();
    if !verify(accept.key, &message, &signature) {
        return Err(Error::Signature);
    }
    let manifest = manifest(&bytes, accept)?;
    Ok(Verified { manifest, id: Sha256::digest(&message).into() })
}

/// The manifest of the signed `bytes`, if they decode with no byte left over and name
/// the board `accept` takes.
fn manifest(bytes: &[u8], accept: &Accept) -> Result<Manifest, Error> {
    let manifest = match postcard::take_from_bytes::<Manifest>(bytes) {
        Ok((manifest, [])) => manifest,
        _ => return Err(Error::Manifest),
    };
    if manifest.board != accept.board {
        return Err(Error::Board(manifest.board));
    }
    Ok(manifest)
}

/// Reads the image of `manifest`, the next `image_len` bytes of `bundle`, and compares
/// its hash with the manifest's, writing nothing: a bad copy of a bundle, such as one
/// on a stick pulled out in the middle of its write, is told before a slot is touched.
/// An image that does not fit a slot of `slot_size` bytes in whole blocks is not read.
pub fn check_image(bundle: &mut impl Read, manifest: &Manifest, slot_size: u64) -> Result<(), Error> {
    let len = manifest.image_len;
    if !whole_blocks(len) || len > slot_size {
        return Err(Error::ImageLength(len));
    }
    let mut first = [0; BLOCK as usize];
    read_exact(bundle, &mut first)?;
    let mut hash = Sha256::new_with_prefix(first);
    let mut buf = vec![];
    for (_, chunk) in chunks(len) {
        buf.resize(chunk, 0);
        read_exact(bundle, &mut buf)?;
        hash.update(&buf);
    }
    match hash.finalize()[..] == manifest.image_sha256 {
        true => Ok(()),
        false => Err(Error::Hash),
    }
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
    let mut buf = vec![];
    for (at, chunk) in chunks(len) {
        buf.resize(chunk, 0);
        read_exact(bundle, &mut buf)?;
        hash.update(&buf);
        slot.write_at(&buf, at).map_err(Error::Slot)?;
    }
    slot.sync().map_err(Error::Slot)?;
    if hash.finalize()[..] != manifest.image_sha256 {
        return Err(Error::Hash);
    }

    if hash_back(slot, len, Sha256::new_with_prefix(first)).map_err(Error::Slot)? != manifest.image_sha256 {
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
    Ok(hash_back(slot, len, Sha256::new_with_prefix(first))? == *sha256)
}

/// `hash` continued over what `slot` reads back of the first `len` bytes after the
/// first block.
fn hash_back(slot: &mut impl Slot, len: u64, mut hash: Sha256) -> io::Result<[u8; 32]> {
    let mut buf = vec![];
    for (at, chunk) in chunks(len) {
        buf.resize(chunk, 0);
        slot.read_back(&mut buf, at)?;
        hash.update(&buf);
    }
    Ok(hash.finalize().into())
}

// Not generic, so that tests built unoptimised call the optimised build of these.

fn sign(key: &SigningKey, message: &[u8]) -> Vec<u8> {
    key.sign(message).to_bytes().to_vec()
}

fn verify(key: &VerifyingKey, message: &[u8], signature: &[u8]) -> bool {
    Signature::try_from(signature).is_ok_and(|signature| key.verify(message, &signature).is_ok())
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

#[cfg(test)]
mod tests {
    use super::*;

    /// What a signature lets through to the decoder: any bytes, and a valid manifest
    /// with one byte changed. The decoder must not panic, and takes only a manifest of
    /// the board. (Signed, as in the integration tests, each of these would take a third
    /// of a second.)
    #[test]
    fn any_signed_bytes_reach_the_decoder() {
        let key = VerifyingKey::try_from(&[0; PUBLIC_KEY][..]).unwrap();
        let accept = Accept { key: &key, board: "b" };
        let valid = Manifest { board: "b".into(), version: 6, image_len: BLOCK, image_sha256: [3; 32] };
        let valid = postcard::to_allocvec(&valid).unwrap();
        let mut state = 0u64;
        // splitmix64
        let mut next = || {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let z = (state ^ (state >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        };
        let mut accepted = 0;
        for i in 0..4000 {
            let bytes = match i % 2 {
                0 => (0..next() % 200).map(|_| next() as u8).collect(),
                _ => {
                    let mut bytes = valid.clone();
                    let at = next() as usize % bytes.len();
                    bytes[at] ^= (next() % 255 + 1) as u8;
                    bytes
                }
            };
            if let Ok(manifest) = manifest(&bytes, &accept) {
                assert_eq!(manifest.board, "b", "{manifest:?}");
                accepted += 1;
            }
        }
        // Changes of the version, the length or the hash.
        assert!(accepted > 0);
        assert_eq!(manifest(&valid, &accept).unwrap().version, 6);
    }
}
