#[allow(dead_code)]
pub mod ctl_abi;
#[allow(dead_code)]
pub mod ioctl;
#[allow(dead_code)]
pub mod pcm_abi;

use rustix::ioctl::Opcode;

/// Format a u32 as decimal ASCII into `buf`. Returns bytes written.
pub(crate) fn fmt_u32(buf: &mut [u8], val: u32) -> usize {
    if val == 0 {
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
    for j in 0..len {
        buf[j] = tmp[len - 1 - j];
    }
    len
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
