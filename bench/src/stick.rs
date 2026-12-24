//! A file written to the start of a removable disk without root.

use sha2::{Digest, Sha256};
use std::{
    error::Error,
    fs::File,
    io::{Read, Seek, Write},
    path::Path,
};
use udisks::UDisks;

/// Writes `file` to the start of the disk `device` (`sdb`), whose size must be
/// `size` bytes, so that a wrong name cannot overwrite another disk, then reads it
/// back and compares the SHA-256s.
pub fn write(file: &Path, device: &str, size: u64) -> Result<(), Box<dyn Error>> {
    let name = device.strip_prefix("/dev/").unwrap_or(device);
    let src = File::open(file)?;
    if src.metadata()?.len() > size {
        return Err(format!("{} is larger than {name}", file.display()).into());
    }
    let mut disk = UDisks::connect()?.open(name, size)?;
    let mut want = Sha256::new();
    let len = crate::chunks(src, |chunk| {
        want.update(chunk);
        disk.write_all(chunk)
    })?;
    disk.flush()?;
    let want = hex(&want.finalize());
    println!("wrote {len} bytes, sha256 {want}");
    disk.rewind()?;
    let mut got = Sha256::new();
    let read = crate::chunks(disk.take(len), |chunk| {
        got.update(chunk);
        Ok(())
    })?;
    let got = hex(&got.finalize());
    if read < len {
        return Err(format!("read back only {read} bytes").into());
    }
    if got != want {
        return Err(format!("read back sha256 {got}: differs").into());
    }
    println!("read back, the same");
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
