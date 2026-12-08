//! Images laid out as `just firmware` writes them, each with the identity its
//! firmware would send. The tests of the crates that carry or flash one use it
//! through `#[path]`; it needs `sha2`.

use sha2::{Digest, Sha256};

/// Where the partition table is, and the factory app it names.
const TABLE: usize = 0x8000;
const APP: usize = 0x10000;

/// An image for offset 0 of the flash: a partition table at `0x8000` naming a
/// factory app at `0x10000`, whose one segment holds `len` bytes made from `seed`,
/// with its SHA-256 appended as espflash appends it. Returns it and that hash.
pub fn image(seed: u8, len: u32) -> (Vec<u8>, [u8; 32]) {
    let mut out = vec![0xFF; APP];
    // Type app, subtype factory, at APP.
    let entry = [&[0xAA, 0x50, 0, 0][..], &(APP as u32).to_le_bytes(), &[0; 24]].concat();
    out[TABLE..TABLE + 32].copy_from_slice(&entry);
    // The app's header (magic, one segment, ..., a hash appended), and its segment.
    let mut app = vec![0xE9, 1];
    app.resize(24, 0);
    app[23] = 1;
    app.extend(0x3C00_0000u32.to_le_bytes());
    app.extend(len.to_le_bytes());
    app.extend((0..len).map(|i| (i as u8).wrapping_mul(31) ^ seed));
    app.resize((app.len() + 1).next_multiple_of(16) - 1, 0);
    app.push(0xEF);
    let digest: [u8; 32] = Sha256::digest(&app).into();
    app.extend(digest);
    out.extend(app);
    (out, digest)
}
