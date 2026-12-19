//! The evdev ioctls, and the bitmaps they fill.

use std::ffi::c_void;

use rustix::fd::BorrowedFd;
use rustix::io::Errno;
use rustix::ioctl::{Direction, Ioctl, IoctlOutput, Opcode, opcode};

use crate::error::{Error, Result};

const E: u8 = b'E';

// EVIOCGNAME(len) _IOC(_IOC_READ, 'E', 0x06, len)
// EVIOCGBIT(ev, len) _IOC(_IOC_READ, 'E', 0x20 + ev, len)
//
// Both have a runtime-determined length, so we can't use rustix's const-opcode
// helpers — we implement `Ioctl` directly with a runtime opcode.

/// Variable-length read ioctl that fills a `&mut [u8]` from the kernel.
pub(crate) struct ReadBytes<'a> {
    opcode: Opcode,
    buf: &'a mut [u8],
}

/// The most an ioctl's opcode says it reads: its size field has 14 bits.
pub(crate) const MAX_SIZE: usize = (1 << 14) - 1;

impl<'a> ReadBytes<'a> {
    /// The read ioctl `nr` into `buf`, at most `MAX_SIZE` bytes of it, which
    /// its opcode says.
    fn new(nr: u8, buf: &'a mut [u8]) -> Self {
        let len = buf.len().min(MAX_SIZE);
        let buf = buf.get_mut(..len).unwrap_or_default();
        Self { opcode: opcode::from_components(Direction::Read, E, nr, buf.len()), buf }
    }

    /// `EVIOCGNAME(len)` — fetches the device name string.
    pub(crate) fn name(buf: &'a mut [u8]) -> Self {
        Self::new(0x06, buf)
    }

    /// `EVIOCGBIT(0, len)` — fetches the supported event-type bitmap.
    pub(crate) fn supported_event_types(buf: &'a mut [u8]) -> Self {
        Self::new(0x20, buf)
    }

    /// `EVIOCGBIT(ev_type, len)` — fetches the supported codes bitmap for a
    /// given event type (e.g. `EV_KEY`, `EV_ABS`).
    pub(crate) fn supported_codes(ev_type: u8, buf: &'a mut [u8]) -> Self {
        debug_assert!(ev_type <= 0x1f);
        Self::new(0x20 + ev_type, buf)
    }
}

// SAFETY: the opcode is a read of `buf.len()` bytes, which the kernel writes at
// most into `as_ptr`, `buf` itself, borrowed mutably for as long as `self` is.
unsafe impl<'a> Ioctl for ReadBytes<'a> {
    type Output = usize;
    const IS_MUTATING: bool = true;

    fn opcode(&self) -> Opcode {
        self.opcode
    }

    fn as_ptr(&mut self) -> *mut c_void {
        self.buf.as_mut_ptr().cast()
    }

    unsafe fn output_from_ptr(out: IoctlOutput, _ptr: *mut c_void) -> rustix::io::Result<Self::Output> {
        if out < 0 { Err(Errno::from_raw_os_error(-out)) } else { Ok(out as usize) }
    }
}

/// Run a `ReadBytes` ioctl and return the number of bytes the kernel wrote.
pub(crate) fn read_bytes(fd: BorrowedFd<'_>, ioc: ReadBytes<'_>) -> Result<usize> {
    // SAFETY: the opcode is the read of `ioc`'s buffer, of its length.
    unsafe { rustix::ioctl::ioctl(fd, ioc) }.map_err(Error::from)
}

/// `_IOW('E', 0x91, int)`, as `<linux/input.h>` has it.
const EVIOCREVOKE: Opcode = opcode::write::<std::ffi::c_int>(E, 0x91);

/// `EVIOCREVOKE`: evdev refuses any argument but a null one.
pub(crate) fn revoke(fd: BorrowedFd<'_>) -> Result<()> {
    // SAFETY: the opcode is evdev's revoke, which takes no memory.
    unsafe { rustix::ioctl::ioctl(fd, rustix::ioctl::NoArg::<EVIOCREVOKE>::new()) }.map_err(Error::from)
}

/// Test whether bit `n` is set in a little-endian byte bitmap.
#[inline]
pub(crate) fn bit_set(bits: &[u8], n: usize) -> bool {
    let byte = n / 8;
    let mask = 1u8 << (n % 8);
    bits.get(byte).is_some_and(|b| (b & mask) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The value the C macro gives on x86_64 and aarch64.
    #[test]
    fn eviocrevoke_is_the_kernels() {
        assert_eq!(EVIOCREVOKE, 0x4004_4591);
    }

    /// EVIOCGNAME(256) as the C macro gives it; a buffer larger than an opcode
    /// can say is read as far as it can.
    #[test]
    fn a_read_says_its_length_as_far_as_it_can() {
        assert_eq!(ReadBytes::name(&mut [0; 256]).opcode, 0x8100_4506);
        let mut large = vec![0; 20_000];
        let read = ReadBytes::name(&mut large);
        assert_eq!((read.buf.len(), read.opcode), (MAX_SIZE, 0xbfff_4506));
    }
}
