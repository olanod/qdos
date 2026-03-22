//! PVM host ABI — syscall wrappers for skill ↔ host communication.
//!
//! Each function maps to a PVM ecalli instruction. On RISC-V targets they
//! compile to `li t0, <id>; ecall` which the transpiler converts to `ecalli <id>`.
//!
//! Ecalli IDs:
//!   0 = host_input   — read input buffer
//!   1 = host_output  — write output buffer
//!   2 = host_emit    — emit event
//!   3 = host_log     — log message
//!   9 = host_sbrk    — allocate heap pages

/// Read the input buffer (state + message) from the host.
///
/// First call with `(null, 0)` to get the input length, then call again with
/// a buffer of sufficient size to receive the data.
#[inline(always)]
pub unsafe fn host_input(buf: *mut u8, len: u32) -> u32 {
    let result: u32;
    unsafe {
        core::arch::asm!(
            "li t0, 0",
            "ecall",
            in("a0") buf,
            in("a1") len,
            lateout("a0") result,
            out("t0") _,
            clobber_abi("C"),
        );
    }
    result
}

/// Write the output buffer (new state + reply) to the host.
#[inline(always)]
pub unsafe fn host_output(buf: *const u8, len: u32) {
    unsafe {
        core::arch::asm!(
            "li t0, 1",
            "ecall",
            in("a0") buf,
            in("a1") len,
            out("t0") _,
            clobber_abi("C"),
        );
    }
}

/// Emit an event to the host.
#[inline(always)]
pub unsafe fn host_emit(buf: *const u8, len: u32) {
    unsafe {
        core::arch::asm!(
            "li t0, 2",
            "ecall",
            in("a0") buf,
            in("a1") len,
            out("t0") _,
            clobber_abi("C"),
        );
    }
}

/// Log a message to the host.
#[inline(always)]
pub unsafe fn host_log(buf: *const u8, len: u32) {
    unsafe {
        core::arch::asm!(
            "li t0, 3",
            "ecall",
            in("a0") buf,
            in("a1") len,
            out("t0") _,
            clobber_abi("C"),
        );
    }
}

/// Request heap pages from the host (sbrk).
///
/// Returns the base address of the new region, or `u32::MAX` on failure.
#[inline(always)]
pub unsafe fn host_sbrk(pages: u32) -> u32 {
    let result: u32;
    unsafe {
        core::arch::asm!(
            "li t0, 9",
            "ecall",
            in("a0") pages,
            lateout("a0") result,
            out("t0") _,
            clobber_abi("C"),
        );
    }
    result
}
