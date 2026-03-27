//! Raw Linux syscall wrappers — no libc dependency.

use core::ffi::c_long;

macro_rules! define_syscalls {
    (aarch64) => {
        const SYS_OPENAT: c_long = 56;
        const SYS_CLOSE: c_long = 57;
        const SYS_IOCTL: c_long = 29;
        const SYS_PPOLL: c_long = 73;

        unsafe fn syscall2(nr: c_long, a0: c_long, a1: c_long) -> c_long {
            let ret: c_long;
            unsafe {
                core::arch::asm!("svc 0",
                    in("x8") nr,
                    inlateout("x0") a0 => ret,
                    in("x1") a1,
                    options(nostack),
                );
            }
            ret
        }

        unsafe fn syscall3(nr: c_long, a0: c_long, a1: c_long, a2: c_long) -> c_long {
            let ret: c_long;
            unsafe {
                core::arch::asm!("svc 0",
                    in("x8") nr,
                    inlateout("x0") a0 => ret,
                    in("x1") a1,
                    in("x2") a2,
                    options(nostack),
                );
            }
            ret
        }

        unsafe fn syscall4(nr: c_long, a0: c_long, a1: c_long, a2: c_long, a3: c_long) -> c_long {
            let ret: c_long;
            unsafe {
                core::arch::asm!("svc 0",
                    in("x8") nr,
                    inlateout("x0") a0 => ret,
                    in("x1") a1,
                    in("x2") a2,
                    in("x3") a3,
                    options(nostack),
                );
            }
            ret
        }

        unsafe fn syscall5(nr: c_long, a0: c_long, a1: c_long, a2: c_long, a3: c_long, a4: c_long) -> c_long {
            let ret: c_long;
            unsafe {
                core::arch::asm!("svc 0",
                    in("x8") nr,
                    inlateout("x0") a0 => ret,
                    in("x1") a1,
                    in("x2") a2,
                    in("x3") a3,
                    in("x4") a4,
                    options(nostack),
                );
            }
            ret
        }
    };
    (x86_64) => {
        const SYS_OPENAT: c_long = 257;
        const SYS_CLOSE: c_long = 3;
        const SYS_IOCTL: c_long = 16;
        const SYS_PPOLL: c_long = 271;

        unsafe fn syscall2(nr: c_long, a0: c_long, a1: c_long) -> c_long {
            let ret: c_long;
            unsafe {
                core::arch::asm!("syscall",
                    in("rax") nr,
                    inlateout("rdi") a0 => _,
                    in("rsi") a1,
                    lateout("rax") ret,
                    lateout("rcx") _, lateout("r11") _,
                    options(nostack),
                );
            }
            ret
        }

        unsafe fn syscall3(nr: c_long, a0: c_long, a1: c_long, a2: c_long) -> c_long {
            let ret: c_long;
            unsafe {
                core::arch::asm!("syscall",
                    in("rax") nr,
                    inlateout("rdi") a0 => _,
                    in("rsi") a1,
                    in("rdx") a2,
                    lateout("rax") ret,
                    lateout("rcx") _, lateout("r11") _,
                    options(nostack),
                );
            }
            ret
        }

        unsafe fn syscall4(nr: c_long, a0: c_long, a1: c_long, a2: c_long, a3: c_long) -> c_long {
            let ret: c_long;
            unsafe {
                core::arch::asm!("syscall",
                    in("rax") nr,
                    inlateout("rdi") a0 => _,
                    in("rsi") a1,
                    in("rdx") a2,
                    in("r10") a3,
                    lateout("rax") ret,
                    lateout("rcx") _, lateout("r11") _,
                    options(nostack),
                );
            }
            ret
        }

        unsafe fn syscall5(nr: c_long, a0: c_long, a1: c_long, a2: c_long, a3: c_long, a4: c_long) -> c_long {
            let ret: c_long;
            unsafe {
                core::arch::asm!("syscall",
                    in("rax") nr,
                    inlateout("rdi") a0 => _,
                    in("rsi") a1,
                    in("rdx") a2,
                    in("r10") a3,
                    in("r8") a4,
                    lateout("rax") ret,
                    lateout("rcx") _, lateout("r11") _,
                    options(nostack),
                );
            }
            ret
        }
    };
}

#[cfg(target_arch = "aarch64")]
define_syscalls!(aarch64);
#[cfg(target_arch = "x86_64")]
define_syscalls!(x86_64);

// AT_FDCWD = -100, O_RDWR = 2, O_NONBLOCK = 2048, O_CLOEXEC = 0o2000000
const AT_FDCWD: c_long = -100;
const O_RDWR: c_long = 2;
const O_RDONLY: c_long = 0;
const O_WRONLY: c_long = 1;
const O_NONBLOCK: c_long = 2048;
const O_CLOEXEC: c_long = 0o2000000;

/// Convert negative errno return to Result.
fn check(ret: c_long) -> Result<c_long, i32> {
    if ret < 0 { Err(-ret as i32) } else { Ok(ret) }
}

pub fn open(path: &[u8], flags: i32) -> Result<i32, i32> {
    assert!(path.last() == Some(&0), "path must be null-terminated");
    let ret = unsafe {
        syscall4(
            SYS_OPENAT,
            AT_FDCWD,
            path.as_ptr() as c_long,
            (flags as c_long) | O_CLOEXEC,
            0,
        )
    };
    check(ret).map(|fd| fd as i32)
}

pub fn open_rdwr(path: &[u8]) -> Result<i32, i32> {
    open(path, O_RDWR as i32)
}

pub fn open_read(path: &[u8]) -> Result<i32, i32> {
    open(path, O_RDONLY as i32)
}

pub fn open_write(path: &[u8]) -> Result<i32, i32> {
    open(path, O_WRONLY as i32)
}

pub fn open_nonblock(path: &[u8], flags: i32) -> Result<i32, i32> {
    open(path, flags | O_NONBLOCK as i32)
}

pub fn close(fd: i32) -> Result<(), i32> {
    // close takes 1 arg but we use syscall2 (extra arg ignored by kernel)
    let ret = unsafe { syscall2(SYS_CLOSE, fd as c_long, 0) };
    check(ret).map(|_| ())
}

/// Raw ioctl syscall.
pub unsafe fn ioctl(fd: i32, cmd: u32, arg: *mut u8) -> Result<i32, i32> {
    let ret = unsafe {
        syscall3(SYS_IOCTL, fd as c_long, cmd as c_long, arg as c_long)
    };
    check(ret).map(|r| r as i32)
}

/// ioctl with no argument (e.g. PREPARE, START, DROP).
pub unsafe fn ioctl_none(fd: i32, cmd: u32) -> Result<(), i32> {
    let ret = unsafe {
        syscall3(SYS_IOCTL, fd as c_long, cmd as c_long, 0)
    };
    check(ret).map(|_| ())
}

/// ioctl with typed argument.
pub unsafe fn ioctl_ref<T>(fd: i32, cmd: u32, arg: &mut T) -> Result<i32, i32> {
    unsafe { ioctl(fd, cmd, arg as *mut T as *mut u8) }
}

#[repr(C)]
pub struct PollFd {
    pub fd: i32,
    pub events: i16,
    pub revents: i16,
}

#[repr(C)]
pub struct Timespec {
    pub tv_sec: i64,
    pub tv_nsec: i64,
}

pub const POLLIN: i16 = 0x0001;
pub const POLLOUT: i16 = 0x0004;
pub const POLLERR: i16 = 0x0008;

/// Poll with timeout. Returns number of ready fds.
pub fn ppoll(fds: &mut [PollFd], timeout_ms: Option<u32>) -> Result<i32, i32> {
    let (ts_ptr, ts) = match timeout_ms {
        Some(ms) => {
            let ts = Timespec {
                tv_sec: (ms / 1000) as i64,
                tv_nsec: ((ms % 1000) * 1_000_000) as i64,
            };
            (&ts as *const Timespec, ts)
        }
        None => (core::ptr::null(), Timespec { tv_sec: 0, tv_nsec: 0 }),
    };
    let ret = unsafe {
        syscall5(
            SYS_PPOLL,
            fds.as_mut_ptr() as c_long,
            fds.len() as c_long,
            ts_ptr as c_long,
            0, // sigmask = NULL
            0, // sigsetsize (unused when sigmask is NULL)
        )
    };
    check(ret).map(|n| n as i32)
}
