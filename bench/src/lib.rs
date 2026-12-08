//! The bench tool's parts: the board's serial console held for one step
//! ([`console`]), a USB stick written without root ([`stick`]) and the CRC-32 U-Boot
//! prints ([`crc32`]).

#![deny(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod console;
pub mod stick;

use std::io::{self, Read};

/// The CRC-32 (IEEE, zlib's) of what `r` holds, as U-Boot's `crc32` command computes it.
pub fn crc32(r: impl Read) -> io::Result<u32> {
    let mut crc = crc32fast::Hasher::new();
    chunks(r, |chunk| {
        crc.update(chunk);
        Ok(())
    })?;
    Ok(crc.finalize())
}

/// Reads `r` to its end, hands each chunk to `each`, and returns the length read.
fn chunks(mut r: impl Read, mut each: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<u64> {
    let (mut buf, mut len) = (vec![0; 4 << 20], 0);
    loop {
        match r.read(&mut buf) {
            Ok(0) => return Ok(len),
            Ok(n) => {
                each(buf.get(..n).unwrap_or_default())?;
                len += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn crc32_is_ieee() {
        assert_eq!(super::crc32(&b"123456789"[..]).unwrap(), 0xcbf4_3926);
    }
}
