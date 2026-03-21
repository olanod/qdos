//! Shim for libc symbols that c-scape/eyra doesn't implement.
//! These are needed by `libcontainer` (via `nix` crate) at link time.
//! Each function performs the raw Linux syscall directly.

use core::arch::asm;
use core::ffi::{c_char, c_int, c_long, c_ulong, c_void};

// ---------------------------------------------------------------------------
// Raw syscall helpers — one per argument count, per architecture
// ---------------------------------------------------------------------------

macro_rules! define_syscalls {
    (aarch64) => {
        unsafe fn syscall1(nr: c_long, a0: c_long) -> c_long {
            let ret: c_long;
            unsafe {
                asm!("svc 0", in("x8") nr, inlateout("x0") a0 => ret, options(nostack));
            }
            ret
        }
        unsafe fn syscall2(nr: c_long, a0: c_long, a1: c_long) -> c_long {
            let ret: c_long;
            unsafe {
                asm!("svc 0", in("x8") nr, inlateout("x0") a0 => ret, in("x1") a1, options(nostack));
            }
            ret
        }
        #[allow(dead_code)]
        unsafe fn syscall3(nr: c_long, a0: c_long, a1: c_long, a2: c_long) -> c_long {
            let ret: c_long;
            unsafe {
                asm!("svc 0", in("x8") nr, inlateout("x0") a0 => ret, in("x1") a1, in("x2") a2, options(nostack));
            }
            ret
        }
        unsafe fn syscall5(nr: c_long, a0: c_long, a1: c_long, a2: c_long, a3: c_long, a4: c_long) -> c_long {
            let ret: c_long;
            unsafe {
                asm!("svc 0", in("x8") nr, inlateout("x0") a0 => ret, in("x1") a1, in("x2") a2, in("x3") a3, in("x4") a4, options(nostack));
            }
            ret
        }
    };
    (x86_64) => {
        unsafe fn syscall1(nr: c_long, a0: c_long) -> c_long {
            let ret: c_long;
            unsafe {
                asm!("syscall", in("rax") nr, inlateout("rdi") a0 => _, lateout("rax") ret, lateout("rcx") _, lateout("r11") _, options(nostack));
            }
            ret
        }
        unsafe fn syscall2(nr: c_long, a0: c_long, a1: c_long) -> c_long {
            let ret: c_long;
            unsafe {
                asm!("syscall", in("rax") nr, inlateout("rdi") a0 => _, in("rsi") a1, lateout("rax") ret, lateout("rcx") _, lateout("r11") _, options(nostack));
            }
            ret
        }
        #[allow(dead_code)]
        unsafe fn syscall3(nr: c_long, a0: c_long, a1: c_long, a2: c_long) -> c_long {
            let ret: c_long;
            unsafe {
                asm!("syscall", in("rax") nr, inlateout("rdi") a0 => _, in("rsi") a1, in("rdx") a2, lateout("rax") ret, lateout("rcx") _, lateout("r11") _, options(nostack));
            }
            ret
        }
        unsafe fn syscall5(nr: c_long, a0: c_long, a1: c_long, a2: c_long, a3: c_long, a4: c_long) -> c_long {
            let ret: c_long;
            unsafe {
                asm!("syscall", in("rax") nr, inlateout("rdi") a0 => _, in("rsi") a1, in("rdx") a2, in("r10") a3, in("r8") a4, lateout("rax") ret, lateout("rcx") _, lateout("r11") _, options(nostack));
            }
            ret
        }
    };
}

#[cfg(target_arch = "aarch64")]
define_syscalls!(aarch64);
#[cfg(target_arch = "x86_64")]
define_syscalls!(x86_64);

// ---------------------------------------------------------------------------
// Syscall numbers
// ---------------------------------------------------------------------------

#[cfg(target_arch = "aarch64")]
mod nr {
    use core::ffi::c_long;
    pub const MOUNT: c_long = 40;
    pub const UMOUNT2: c_long = 39;
    pub const PERSONALITY: c_long = 92;
    pub const UNSHARE: c_long = 97;
    pub const SETDOMAINNAME: c_long = 162;
    pub const CLONE: c_long = 220;
    pub const SETNS: c_long = 268;
}

#[cfg(target_arch = "x86_64")]
mod nr {
    use core::ffi::c_long;
    pub const MOUNT: c_long = 165;
    pub const UMOUNT2: c_long = 166;
    pub const PERSONALITY: c_long = 135;
    pub const UNSHARE: c_long = 272;
    pub const SETDOMAINNAME: c_long = 171;
    pub const CLONE: c_long = 56;
    pub const SETNS: c_long = 308;
}

// ---------------------------------------------------------------------------
// Errno helpers
// ---------------------------------------------------------------------------

unsafe extern "C" {
    fn __errno_location() -> *mut c_int;
}

fn set_errno(val: c_int) {
    unsafe {
        *__errno_location() = val;
    }
}

/// Convert raw syscall return to libc convention: -1 + errno on error.
fn ret(r: c_long) -> c_int {
    if (-4096..0).contains(&r) {
        set_errno(-r as c_int);
        -1
    } else {
        r as c_int
    }
}

// ---------------------------------------------------------------------------
// Exported C symbols
// ---------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mount(
    src: *const c_char,
    target: *const c_char,
    fstype: *const c_char,
    flags: c_ulong,
    data: *const c_void,
) -> c_int {
    ret(unsafe {
        syscall5(
            nr::MOUNT,
            src as c_long,
            target as c_long,
            fstype as c_long,
            flags as c_long,
            data as c_long,
        )
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn umount2(target: *const c_char, flags: c_int) -> c_int {
    ret(unsafe { syscall2(nr::UMOUNT2, target as c_long, flags as c_long) })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn setns(fd: c_int, nstype: c_int) -> c_int {
    ret(unsafe { syscall2(nr::SETNS, fd as c_long, nstype as c_long) })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn unshare(flags: c_int) -> c_int {
    ret(unsafe { syscall1(nr::UNSHARE, flags as c_long) })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn setdomainname(name: *const c_char, len: usize) -> c_int {
    ret(unsafe { syscall2(nr::SETDOMAINNAME, name as c_long, len as c_long) })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn personality(persona: c_ulong) -> c_int {
    ret(unsafe { syscall1(nr::PERSONALITY, persona as c_long) })
}

/// libc `clone` wrapper: sets up child stack, calls the clone syscall,
/// and arranges for `fn(arg)` to execute in the child.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn clone(
    cb: Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
    child_stack: *mut c_void,
    flags: c_int,
    arg: *mut c_void,
) -> c_int {
    let func = match cb {
        Some(f) => f,
        None => {
            set_errno(22); // EINVAL
            return -1;
        }
    };

    if child_stack.is_null() {
        set_errno(22); // EINVAL
        return -1;
    }

    // Place fn pointer and arg on the child stack (grows downward).
    let stack = child_stack as *mut c_long;
    let stack = unsafe { stack.offset(-2) };
    unsafe {
        core::ptr::write(stack.offset(0), func as c_long);
        core::ptr::write(stack.offset(1), arg as c_long);
    }

    #[cfg(target_arch = "aarch64")]
    {
        let r: c_long;
        unsafe {
            asm!(
                "svc 0",
                "cbnz x0, 2f",
                // child: call fn(arg) from stack
                "ldp x1, x0, [sp]",
                "blr x1",
                "mov x8, #93", // SYS_exit
                "svc 0",
                "2:",
                in("x8") nr::CLONE as u64,
                inlateout("x0") flags as c_long => r,
                in("x1") stack,
                in("x2") 0u64,
                in("x3") 0u64,
                in("x4") 0u64,
                lateout("x1") _,
            );
        }
        ret(r)
    }

    #[cfg(target_arch = "x86_64")]
    {
        let r: c_long;
        unsafe {
            asm!(
                "syscall",
                "test rax, rax",
                "jnz 2f",
                // Child: rsp points to our prepared stack.
                // stack[0] = fn, stack[1] = arg
                "pop r9",         // r9 = fn
                "pop rdi",        // rdi = arg (first argument to fn)
                "call r9",        // call fn(arg)
                "mov rdi, rax",   // exit code = fn return value
                "mov rax, 60",    // SYS_exit
                "syscall",
                "2:",
                in("rax") nr::CLONE as u64,
                inlateout("rdi") flags as c_long => _,
                in("rsi") stack,
                in("rdx") 0u64,   // parent_tid
                in("r10") 0u64,   // tls
                in("r8") 0u64,    // child_tid
                lateout("rax") r,
                lateout("rcx") _,
                lateout("r11") _,
            );
        }
        ret(r)
    }
}
