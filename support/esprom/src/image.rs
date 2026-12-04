//! What the companion's firmware calls its identity, read from the image that flashes
//! it: an image for offset 0 of the flash, as `just firmware` writes it (Espressif's
//! bootloader, a partition table at `0x8000`, the app).
//!
//! The identity is the SHA-256 that the image's builder appends to the app, of all the
//! app's bytes before it (ESP-IDF's "App Image Format", where it is for "detecting
//! corruption"). The firmware reads the same 32 bytes from its booted partition and checks them against
//! the app's bytes in its flash. It covers the app alone, not the bootloader or the
//! partition table.

use sha2::{Digest, Sha256};
use std::fmt;

const TABLE: usize = 0x8000;
/// ESP-IDF's partition table: 32-byte entries starting with this magic, at most
/// `0xC00` bytes of them.
const ENTRY_MAGIC: [u8; 2] = [0xAA, 0x50];
const TABLE_LEN: usize = 0xC00;
const APP: u8 = 0;
const FACTORY: u8 = 0;
const OTA_0: u8 = 0x10;

const IMAGE_MAGIC: u8 = 0xE9;
/// The image header and its extension, whose last byte says whether a hash follows.
const HEADER_LEN: usize = 24;

/// Why an image has no identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadImage(&'static str);

impl fmt::Display for BadImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for BadImage {}

/// The identity of the firmware in `image`, checked: the hash appended to the app
/// that the bootloader boots when the flash holds no OTA data, which is the factory
/// app, or else `ota_0`.
pub fn identity(image: &[u8]) -> Result<[u8; 32], BadImage> {
    let table = image.get(TABLE..).ok_or(BadImage("no partition table"))?;
    let apps = table
        .chunks_exact(32)
        .take(TABLE_LEN / 32)
        .take_while(|e| e.starts_with(&ENTRY_MAGIC))
        .filter_map(|e| match *e {
            [_, _, APP, subtype, o0, o1, o2, o3, ..] => Some((subtype, u32::from_le_bytes([o0, o1, o2, o3]))),
            _ => None,
        });
    let booted = |wanted| apps.clone().find_map(|(subtype, offset)| (subtype == wanted).then_some(offset));
    let offset = booted(FACTORY).or_else(|| booted(OTA_0)).ok_or(BadImage("no factory or ota_0 partition"))?;
    let app = usize::try_from(offset).ok().and_then(|o| image.get(o..)).ok_or(BadImage("the app is past the image's end"))?;
    app_digest(app)
}

/// The SHA-256 appended to the app image at the start of `app`, checked.
fn app_digest(app: &[u8]) -> Result<[u8; 32], BadImage> {
    let short = BadImage("the app is cut short");
    let header = app.get(..HEADER_LEN).ok_or(short)?;
    let (&[magic, segments, ..], Some(&hashed)) = (header, header.last()) else { return Err(short) };
    if magic != IMAGE_MAGIC {
        return Err(BadImage("no app image at its partition"));
    }
    if hashed != 1 {
        return Err(BadImage("the app has no hash appended"));
    }
    let mut end = HEADER_LEN;
    for _ in 0..segments {
        let len = match app.get(end..end + 8).ok_or(short)? {
            &[_, _, _, _, l0, l1, l2, l3] => u32::from_le_bytes([l0, l1, l2, l3]),
            _ => return Err(short),
        };
        end = usize::try_from(len).ok().and_then(|len| (end + 8).checked_add(len)).ok_or(short)?;
    }
    // A checksum byte ends a 16-byte block; the hash follows it.
    let end = (end + 1).next_multiple_of(16);
    let (body, digest) = (app.get(..end).ok_or(short)?, app.get(end..end + 32).ok_or(short)?);
    let digest: [u8; 32] = digest.try_into().map_err(|_| short)?;
    if Sha256::digest(body).as_slice() != digest {
        return Err(BadImage("the app's appended hash does not match it"));
    }
    Ok(digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An image laid out as espflash writes one, with a factory app at `0x10000` of two
    /// segments.
    fn image() -> (Vec<u8>, [u8; 32]) {
        let mut out = vec![0xFF; 0x10000];
        let entry = |subtype: u8, offset: u32| {
            let mut e = [0u8; 32];
            e[..4].copy_from_slice(&[0xAA, 0x50, APP, subtype]);
            e[4..8].copy_from_slice(&offset.to_le_bytes());
            e
        };
        out[TABLE..TABLE + 32].copy_from_slice(&[[0xAA, 0x50, 1, 2].as_slice(), &[0; 28]].concat());
        out[TABLE + 32..TABLE + 64].copy_from_slice(&entry(FACTORY, 0x10000));
        let mut app = vec![IMAGE_MAGIC, 2];
        app.resize(HEADER_LEN, 0);
        app[HEADER_LEN - 1] = 1;
        for len in [12u32, 40] {
            app.extend(0x3C00_0000u32.to_le_bytes());
            app.extend(len.to_le_bytes());
            app.extend((0..len).map(|i| i as u8 | 1));
        }
        app.resize((app.len() + 1).next_multiple_of(16) - 1, 0);
        app.push(0xEF);
        let digest: [u8; 32] = Sha256::digest(&app).into();
        app.extend(digest);
        out.extend(app);
        (out, digest)
    }

    #[test]
    fn the_identity_is_the_apps_appended_hash() {
        let (image, digest) = image();
        assert_eq!(identity(&image), Ok(digest));
    }

    #[test]
    fn a_changed_app_has_none() {
        let (image, _) = image();
        for at in [0x10000 + HEADER_LEN + 20, image.len() - 1] {
            let mut image = image.clone();
            image[at] ^= 1;
            assert_eq!(identity(&image), Err(BadImage("the app's appended hash does not match it")), "{at:#x}");
        }
    }

    #[test]
    fn a_cut_image_has_none() {
        let (image, _) = image();
        for len in [0, TABLE + 16, 0x10000 + 8, 0x10000 + HEADER_LEN + 30, image.len() - 1] {
            assert!(identity(&image[..len]).is_err(), "{len:#x}");
        }
    }

    #[test]
    fn without_a_factory_app_ota_0_counts() {
        let (mut image, digest) = image();
        // ota_1 first, in the flash's last 64 KiB, then ota_0 where the factory app was.
        let ota_0 = [&[0xAA, 0x50, APP, OTA_0][..], &image[TABLE + 36..TABLE + 64]].concat();
        let ota_1 = [&[0xAA, 0x50, APP, OTA_0 + 1][..], &0xFF_0000u32.to_le_bytes(), &[0; 24]].concat();
        image[TABLE + 32..TABLE + 96].copy_from_slice(&[ota_1, ota_0].concat());
        assert_eq!(identity(&image), Ok(digest));
        image[TABLE + 64 + 3] = OTA_0 + 2;
        assert_eq!(identity(&image), Err(BadImage("no factory or ota_0 partition")));
    }
}
