//! `TIOCMGET` and `TIOCMSET` by hand: rustix has no wrapper for the modem lines.

use rustix::ioctl::{Getter, Opcode, Setter, ioctl};
use std::{ffi::c_int, io, os::fd::AsFd};

// The asm-generic values, which x86-64 and aarch64 use; mips, powerpc, sparc and
// alpha have their own.
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
compile_error!("TIOCMGET and TIOCMSET are written for x86-64 and aarch64 only");
const TIOCMGET: Opcode = 0x5415;
const TIOCMSET: Opcode = 0x5418;
const TIOCM_DTR: c_int = 0x002;
const TIOCM_RTS: c_int = 0x004;

/// Sets DTR and RTS in one `TIOCMSET`, keeping the other bits as they are. The
/// `cdc_acm` driver sends the chip both lines in one request.
pub fn set(fd: impl AsFd, dtr: bool, rts: bool) -> io::Result<()> {
    // SAFETY: TIOCMGET writes one int.
    let bits = unsafe { ioctl(&fd, Getter::<TIOCMGET, c_int>::new()) }?;
    let bits = bits & !(TIOCM_DTR | TIOCM_RTS) | if dtr { TIOCM_DTR } else { 0 } | if rts { TIOCM_RTS } else { 0 };
    // SAFETY: TIOCMSET reads one int.
    unsafe { ioctl(&fd, Setter::<TIOCMSET, c_int>::new(bits)) }?;
    Ok(())
}
