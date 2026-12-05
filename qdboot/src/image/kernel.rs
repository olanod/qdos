//! The raw arm64 `Image` U-Boot's `booti` starts.

use flate2::read::GzDecoder;
use std::io::{self, Read};

/// `ARM\x64` at byte 56 of a raw arm64 kernel image.
const ARM64_MAGIC: (usize, &[u8]) = (56, b"ARMd");

/// The raw `Image` in `kernel`, which `booti` wants: the kernel itself, the gzip
/// payload of an EFI zboot image, which is how Alpine packages `linux-virt` and
/// `linux-lts`, or a gzip file, which is how Radxa packages its A733 kernel.
pub fn arm64_image(kernel: &[u8]) -> io::Result<Vec<u8>> {
    let is_image = |b: &[u8]| b.get(ARM64_MAGIC.0..ARM64_MAGIC.0 + 4) == Some(ARM64_MAGIC.1);
    if is_image(kernel) {
        return Ok(kernel.to_vec());
    }
    let image = zboot_payload(kernel).or_else(|| gunzip(kernel)).ok_or_else(|| {
        io::Error::other("the kernel is neither a raw arm64 Image, an EFI zboot image with a gzip payload nor gzip")
    })??;
    if !is_image(&image) {
        return Err(io::Error::other("the kernel's compressed payload is not an arm64 Image"));
    }
    Ok(image)
}

/// The unpacked bytes of a gzip file, or `None` if `kernel` is not one.
fn gunzip(kernel: &[u8]) -> Option<io::Result<Vec<u8>>> {
    let mut image = Vec::new();
    kernel.starts_with(&[0x1f, 0x8b]).then(|| GzDecoder::new(kernel).read_to_end(&mut image).map(|_| image))
}

/// The unpacked payload of a gzip zboot image, or `None` if `kernel` is not one. The
/// header (`drivers/firmware/efi/libstub/zboot-header.S`): `MZ`, at 4 `zimg`, at 8 the
/// payload's offset and at 12 its size (both u32 LE), at 24 the compression type.
fn zboot_payload(kernel: &[u8]) -> Option<io::Result<Vec<u8>>> {
    let u32_at = |at: usize| Some(u32::from_le_bytes(kernel.get(at..at + 4)?.try_into().ok()?) as usize);
    if !kernel.starts_with(b"MZ") || kernel.get(4..8)? != b"zimg" || kernel.get(24..29)? != b"gzip\0" {
        return None;
    }
    let (offset, size) = (u32_at(8)?, u32_at(12)?);
    let payload = kernel.get(offset..offset.checked_add(size)?)?;
    let mut image = Vec::new();
    Some(GzDecoder::new(payload).read_to_end(&mut image).map(|_| image))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    fn raw_image() -> Vec<u8> {
        let mut image = vec![0x11; 4096];
        image[56..60].copy_from_slice(b"ARMd");
        image
    }

    fn zboot(payload: &[u8]) -> Vec<u8> {
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(payload).unwrap();
        let gz = gz.finish().unwrap();
        let mut kernel = vec![0; 512];
        kernel[..2].copy_from_slice(b"MZ");
        kernel[4..8].copy_from_slice(b"zimg");
        kernel[8..12].copy_from_slice(&512u32.to_le_bytes());
        kernel[12..16].copy_from_slice(&(gz.len() as u32).to_le_bytes());
        kernel[24..29].copy_from_slice(b"gzip\0");
        kernel.extend_from_slice(&gz);
        kernel
    }

    #[test]
    fn a_raw_image_is_kept() {
        assert_eq!(arm64_image(&raw_image()).unwrap(), raw_image());
    }

    fn gzip(payload: &[u8]) -> Vec<u8> {
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(payload).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn zboot_is_unpacked() {
        assert_eq!(arm64_image(&zboot(&raw_image())).unwrap(), raw_image());
    }

    #[test]
    fn gzip_is_unpacked() {
        assert_eq!(arm64_image(&gzip(&raw_image())).unwrap(), raw_image());
    }

    #[test]
    fn anything_else_is_refused() {
        for kernel in [&b""[..], &[0; 4096], &zboot(&[0; 4096]), &gzip(&[0; 4096])] {
            assert!(arm64_image(kernel).is_err());
        }
        for mut truncated in [zboot(&raw_image()), gzip(&raw_image())] {
            truncated.truncate(truncated.len() - 1);
            assert!(arm64_image(&truncated).is_err());
        }
    }
}
