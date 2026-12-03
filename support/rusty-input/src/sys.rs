//! evdev kernel ABI: `struct input_event`, ioctls, helpers.
//!
//! Everything in this module is crate-internal. The only types we re-export
//! are [`InputEvent`] and [`INPUT_EVENT_SIZE`] (via `lib.rs`).

use core::ffi::c_void;

use rustix::fd::{AsFd, BorrowedFd};
use rustix::io::Errno;
use rustix::ioctl::{Direction, Ioctl, IoctlOutput, Opcode, opcode};

use crate::error::{Error, Result};

/// `struct input_event` from `<linux/input.h>` (post-libc 2.34 form, 64-bit time).
///
/// On 64-bit Linux this is 24 bytes total. The kernel always uses
/// `__kernel_long_t` for the timeval fields, which is `i64` on x86_64
/// and aarch64 (the platforms we target).
///
/// All fields are integer-typed, so the struct has no padding bytes and no
/// uninitialized memory — [`as_bytes_mut`] is therefore sound.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct InputEvent {
    pub tv_sec: i64,
    pub tv_usec: i64,
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}

pub const INPUT_EVENT_SIZE: usize = core::mem::size_of::<InputEvent>();

/// Reinterpret an [`InputEvent`] as a mutable byte array for raw I/O.
///
/// # Safety argument
///
/// [`InputEvent`] is `#[repr(C)]` with only integer-typed fields and no
/// implicit padding (24 bytes = 8 + 8 + 2 + 2 + 4 on 64-bit). Every byte
/// of the value is meaningful, and initializing an `InputEvent` via
/// `Default` zero-initializes the whole struct. Converting to `&mut [u8]`
/// therefore never exposes uninitialized memory and any byte pattern the
/// kernel writes back is a valid `InputEvent`.
pub(crate) fn as_bytes_mut(ev: &mut InputEvent) -> &mut [u8; INPUT_EVENT_SIZE] {
    // Safety: see the safety argument above.
    unsafe { &mut *(ev as *mut InputEvent as *mut [u8; INPUT_EVENT_SIZE]) }
}

/// Reinterpret an [`InputEvent`] as a shared byte slice for raw I/O.
#[cfg(feature = "uinput")]
pub(crate) fn as_bytes(ev: &InputEvent) -> &[u8; INPUT_EVENT_SIZE] {
    // Safety: see `as_bytes_mut`.
    unsafe { &*(ev as *const InputEvent as *const [u8; INPUT_EVENT_SIZE]) }
}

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

impl<'a> ReadBytes<'a> {
    /// `EVIOCGNAME(len)` — fetches the device name string.
    pub(crate) fn name(buf: &'a mut [u8]) -> Self {
        Self {
            opcode: opcode::from_components(Direction::Read, E, 0x06, buf.len()),
            buf,
        }
    }

    /// `EVIOCGBIT(0, len)` — fetches the supported event-type bitmap.
    pub(crate) fn supported_event_types(buf: &'a mut [u8]) -> Self {
        Self {
            opcode: opcode::from_components(Direction::Read, E, 0x20, buf.len()),
            buf,
        }
    }

    /// `EVIOCGBIT(ev_type, len)` — fetches the supported codes bitmap for a
    /// given event type (e.g. `EV_KEY`, `EV_ABS`).
    pub(crate) fn supported_codes(ev_type: u8, buf: &'a mut [u8]) -> Self {
        debug_assert!(ev_type <= 0x1f);
        Self {
            opcode: opcode::from_components(
                Direction::Read,
                E,
                0x20 + ev_type,
                buf.len(),
            ),
            buf,
        }
    }
}

unsafe impl<'a> Ioctl for ReadBytes<'a> {
    type Output = usize;
    const IS_MUTATING: bool = true;

    fn opcode(&self) -> Opcode {
        self.opcode
    }

    fn as_ptr(&mut self) -> *mut c_void {
        self.buf.as_mut_ptr().cast()
    }

    unsafe fn output_from_ptr(
        out: IoctlOutput,
        _ptr: *mut c_void,
    ) -> rustix::io::Result<Self::Output> {
        if out < 0 {
            Err(Errno::from_raw_os_error(-out))
        } else {
            Ok(out as usize)
        }
    }
}

/// Run a `ReadBytes` ioctl and return the number of bytes the kernel wrote.
pub(crate) fn read_bytes(fd: BorrowedFd<'_>, ioc: ReadBytes<'_>) -> Result<usize> {
    unsafe { rustix::ioctl::ioctl(fd, ioc) }.map_err(Error::from)
}

/// `_IOW('E', 0x91, int)`, as `<linux/input.h>` has it.
const EVIOCREVOKE: Opcode = opcode::write::<core::ffi::c_int>(E, 0x91);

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

/// Read a `struct input_event` from `fd` (blocking or non-blocking depending
/// on how the fd was opened). Returns `None` on `EAGAIN`.
///
/// A read of 0 bytes is treated as [`Error::Disconnected`] — the device file
/// was closed or the device went away mid-loop.
pub(crate) fn read_event(fd: &impl AsFd) -> Result<Option<InputEvent>> {
    let mut ev = InputEvent::default();
    match rustix::io::read(fd, as_bytes_mut(&mut ev)) {
        Ok(n) if n == INPUT_EVENT_SIZE => Ok(Some(ev)),
        Ok(0) => Err(Error::Disconnected),
        Ok(_) => Err(Error::ShortRead),
        Err(Errno::AGAIN) => Ok(None),
        Err(e) => Err(Error::from(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The value the C macro gives on x86_64 and aarch64.
    #[test]
    fn eviocrevoke_is_the_kernels() {
        assert_eq!(EVIOCREVOKE, 0x4004_4591);
    }
}
