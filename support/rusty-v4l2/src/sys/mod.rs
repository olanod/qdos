#[allow(dead_code)]
pub mod abi;
#[allow(dead_code)]
pub mod ioctl;

use rustix::ioctl::Opcode;

/// No-arg ioctl helper.
///
/// # Safety
/// Caller must ensure the opcode is valid for the file descriptor.
#[allow(dead_code)]
pub(crate) unsafe fn ioctl_none<const CMD: Opcode>(
    fd: &impl rustix::fd::AsFd,
) -> crate::Result<()> {
    unsafe { rustix::ioctl::ioctl(fd, rustix::ioctl::NoArg::<CMD>::new()) }
        .map_err(crate::Error::from)
}

/// Read-write ioctl helper (kernel reads and writes the struct).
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

/// Format a u32 as decimal ASCII into `buf`. Returns bytes written.
///
/// # Panics
/// Panics if `buf` is too small to hold the decimal representation (max 10 digits).
pub(crate) fn fmt_u32(buf: &mut [u8], val: u32) -> usize {
    if val == 0 {
        assert!(!buf.is_empty(), "fmt_u32: buffer too small");
        buf[0] = b'0';
        return 1;
    }
    let mut tmp = [0u8; 10];
    let mut n = val;
    let mut len = 0;
    while n > 0 {
        tmp[len] = b'0' + (n % 10) as u8;
        n /= 10;
        len += 1;
    }
    assert!(buf.len() >= len, "fmt_u32: buffer too small");
    for j in 0..len {
        buf[j] = tmp[len - 1 - j];
    }
    len
}
