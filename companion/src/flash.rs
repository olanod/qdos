//! The flash that the system process orders: its firmware written into the MCU
//! through the chip's ROM, with `esprom` (`docs/how-it-works.md`, "The companion").
//! The companion decides nothing: what to write, and when, is the system's.

use std::{fmt, fs::File, os::unix::fs::FileExt};

use esprom::{Error, Lines, Port, Region, Rom, enter_download, run_firmware};
use serde::{Deserialize, Serialize};

/// The largest image taken: a quarter of the companion's 16 MiB of memory, twenty
/// times the T4-S3's 200 KB, and over a minute of writing at the ROM's 17 s a MiB.
pub const IMAGE_MAX: usize = 4 << 20;

/// What the system process asks of the companion, as one postcard message per
/// datagram.
#[derive(Debug, Serialize, Deserialize)]
pub enum Command {
    /// Write the image in `firmware` at offset 0 of a flash of `flash_size` bytes,
    /// check it, and reset into it.
    Flash {
        flash_size: u32,
        #[serde(with = "conduits::fd")]
        firmware: File,
    },
}

impl conduits::Message for Command {
    /// A variant, a `u32` of up to 5 bytes and a descriptor's index.
    const MAX_LEN: usize = 7;
    /// The firmware.
    const MAX_FDS: usize = 1;
}

/// Why a flash failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fault {
    /// The image could not be read, is larger than [`IMAGE_MAX`] or does not fit the
    /// flash: the chip was not touched.
    Image,
    /// The reset lines could not be set.
    Lines,
    /// No ROM answered, or too much else did.
    NoRom,
    /// Not a plain ESP32-S3: secure boot, secure download or flash encryption is on.
    /// Nothing was written.
    Chip,
    /// The ROM did not answer a command in time, or not as it should.
    Reply,
    /// The ROM refused a command.
    Refused,
    /// The ROM's MD5 of the flash is not the image's.
    Mismatch,
    /// The tty failed, or hung up.
    Tty,
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Fault::Image => "the image cannot be read, is too large or does not fit the flash",
            Fault::Lines => "the reset lines cannot be set",
            Fault::NoRom => "no ROM answered",
            Fault::Chip => "the chip has secure boot, secure download or flash encryption on",
            Fault::Reply => "the ROM did not answer as it should",
            Fault::Refused => "the ROM refused a command",
            Fault::Mismatch => "the flash does not hold what was written",
            Fault::Tty => "the tty failed",
        })
    }
}

impl std::error::Error for Fault {}

impl From<Error> for Fault {
    fn from(e: Error) -> Self {
        match e {
            Error::Io(_) => Fault::Tty,
            Error::Invalid(_) => Fault::Image,
            Error::NoSync | Error::Noise => Fault::NoRom,
            Error::Chip(_) => Fault::Chip,
            Error::Timeout(_) | Error::Malformed(_) => Fault::Reply,
            Error::Refused { .. } => Fault::Refused,
            Error::Mismatch { .. } => Fault::Mismatch,
        }
    }
}

/// Writes `image` at offset 0 of the chip's flash of `flash_size` bytes through its
/// ROM, checks it by the ROM's MD5 and resets into it. The arguments are checked
/// before the chip is reset. If the ROM cannot be reached or refuses the chip,
/// nothing was written and the chip is reset into the firmware it holds; a write
/// that fails leaves it in download mode.
pub fn flash<D: Lines + Port>(device: &mut D, image: &[u8], flash_size: u32) -> Result<(), Fault> {
    let regions = [Region { offset: 0, data: image }];
    esprom::check(flash_size, &regions)?;
    enter_download(device).map_err(|_| Fault::Lines)?;
    let mut rom = match Rom::connect(&mut *device) {
        Ok(rom) => rom,
        Err(e) => {
            // Best effort: lines that just worked bring back what it ran.
            let _ = run_firmware(device);
            return Err(e.into());
        }
    };
    rom.flash(flash_size, &regions)?;
    run_firmware(device).map_err(|_| Fault::Lines)
}

/// The image in `file`, from its start whatever the offset the system's descriptor
/// is at, if it is no larger than [`IMAGE_MAX`].
pub fn read_image(file: &File) -> Result<Vec<u8>, Fault> {
    let (mut image, mut chunk) = (Vec::new(), vec![0; 64 << 10]);
    loop {
        match file.read_at(&mut chunk, image.len() as u64) {
            Ok(0) => return Ok(image),
            Ok(n) => image.extend_from_slice(chunk.get(..n).ok_or(Fault::Image)?),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return Err(Fault::Image),
        }
        if image.len() > IMAGE_MAX {
            return Err(Fault::Image);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conduits::Datagram;
    use std::io::Write;

    #[test]
    fn an_image_is_read_whole_from_its_start_up_to_the_limit() {
        let mut file = tempfile::tempfile().unwrap();
        let bytes: Vec<u8> = (0..300_000u32).map(|i| i as u8).collect();
        file.write_all(&bytes).unwrap();
        // The descriptor's offset is at the end, where the write left it.
        assert_eq!(read_image(&file), Ok(bytes));
        file.set_len(IMAGE_MAX as u64).unwrap();
        assert_eq!(read_image(&file).map(|i| i.len()), Ok(IMAGE_MAX));
        file.set_len(IMAGE_MAX as u64 + 1).unwrap();
        assert_eq!(read_image(&file), Err(Fault::Image));
        file.set_len(0).unwrap();
        assert_eq!(read_image(&file), Ok(vec![]));
    }

    #[test]
    fn commands_fit_their_limit() {
        let largest = Command::Flash { flash_size: u32::MAX, firmware: tempfile::tempfile().unwrap() };
        assert_eq!(format!("{:?}", Datagram::new(&largest).unwrap()), "Datagram { len: 7, fds: 1 }");
    }
}
