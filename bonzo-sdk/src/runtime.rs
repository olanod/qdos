//! Runtime support for bonzo skills: panic handler and global allocator.
//!
//! Automatically included when a skill uses `use bonzo::runtime as _;`.
//! Only compiled for `riscv32` targets (gated by `#[cfg]` in lib.rs).

use core::alloc::{GlobalAlloc, Layout};

use crate::host;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

// -- Bump allocator backed by host sbrk (ecalli 9) --

struct SbrkAlloc;

unsafe impl GlobalAlloc for SbrkAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let size = layout.size().max(layout.align());
        let pages = ((size + 4095) / 4096) as u32;
        let base = unsafe { host::host_sbrk(pages) };
        if base == u32::MAX {
            core::ptr::null_mut()
        } else {
            base as *mut u8
        }
    }

    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {
        // Bump allocator — no deallocation.
    }
}

#[global_allocator]
static ALLOC: SbrkAlloc = SbrkAlloc;
