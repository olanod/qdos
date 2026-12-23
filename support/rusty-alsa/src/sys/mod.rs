#[allow(dead_code)]
pub mod ctl_abi;
#[allow(dead_code)]
pub mod ioctl;
#[allow(dead_code)]
pub mod pcm_abi;

use core::fmt::{self, Write};

use rustix::ioctl::Opcode;

use crate::error::{Error, Result};

/// The path of a device file, which fits the longest: a stream's, with both its numbers
/// of ten digits.
pub(crate) struct Path {
    bytes: [u8; 40],
    len: usize,
}

/// The path that `args` spell.
pub(crate) fn path(args: fmt::Arguments<'_>) -> Result<Path> {
    let mut path = Path {
        bytes: [0; 40],
        len: 0,
    };
    path.write_fmt(args).map_err(|_| Error::InvalidParam)?;
    Ok(path)
}

impl Path {
    pub(crate) fn as_bytes(&self) -> &[u8] {
        self.bytes.get(..self.len).unwrap_or_default()
    }
}

impl Write for Path {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let room = self
            .bytes
            .get_mut(self.len..)
            .and_then(|left| left.get_mut(..s.len()));
        room.ok_or(fmt::Error)?.copy_from_slice(s.as_bytes());
        self.len += s.len();
        Ok(())
    }
}

/// The `N` bytes at `at`, if `bytes` has them.
pub(crate) fn bytes_at<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..)?.first_chunk().copied()
}

/// The text of `bytes`, up to its first NUL; empty if it is not UTF-8.
pub(crate) fn text(bytes: &[u8]) -> &str {
    let text = bytes.split(|&b| b == 0).next().unwrap_or_default();
    core::str::from_utf8(text).unwrap_or_default()
}

/// Convert milliseconds to a rustix `Timespec`.
pub(crate) fn ms_to_timespec(ms: u32) -> rustix::event::Timespec {
    rustix::event::Timespec {
        tv_sec: (ms / 1000) as i64,
        tv_nsec: ((ms % 1000) as i64) * 1_000_000,
    }
}

/// No-arg ioctl helper.
///
/// # Safety
/// Caller must ensure the opcode is valid for the file descriptor.
pub(crate) unsafe fn ioctl_none<const CMD: Opcode>(
    fd: &impl rustix::fd::AsFd,
) -> crate::Result<()> {
    unsafe { rustix::ioctl::ioctl(fd, rustix::ioctl::NoArg::<CMD>::new()) }
        .map_err(crate::Error::from)
}

/// Read-write ioctl helper.
///
/// # Safety
/// Caller must ensure the opcode and value type match the kernel ABI.
pub(crate) unsafe fn ioctl_update<const CMD: Opcode, T>(
    fd: &impl rustix::fd::AsFd,
    val: &mut T,
) -> crate::Result<()> {
    unsafe { rustix::ioctl::ioctl(fd, rustix::ioctl::Updater::<CMD, T>::new(val)) }
        .map_err(crate::Error::from)
}

#[cfg(test)]
mod tests {
    use super::path;
    use crate::error::Error;

    #[test]
    fn the_longest_path_fits_and_a_longer_one_is_refused() {
        let max = u32::MAX;
        let longest = path(format_args!("/dev/snd/pcmC{max}D{max}p"));
        let spelled = longest.map(|path| path.as_bytes() == b"/dev/snd/pcmC4294967295D4294967295p");
        assert_eq!(spelled, Ok(true));

        let longer = path(format_args!("{:41}", 0));
        assert_eq!(longer.err(), Some(Error::InvalidParam));
    }
}
