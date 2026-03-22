use javm::vm::Pvm;
use javm::PVM_PAGE_SIZE;
use tracing::{debug, warn};

/// Ecalli identifiers for the bonzo host ABI.
pub mod ecalli {
    pub const HOST_INPUT: u32 = 0;
    pub const HOST_OUTPUT: u32 = 1;
    pub const HOST_EMIT: u32 = 2;
    pub const HOST_LOG: u32 = 3;
    // 4 = db_get (async, deferred)
    // 5 = db_put (async, deferred)
    // 6 = skill_call (async, deferred)
    // 7 = prove (async, deferred)
    pub const YIELD: u32 = 8;
    pub const SBRK: u32 = 9;
}

/// Result of handling a synchronous host call.
pub enum HostAction {
    /// Call handled, resume PVM execution.
    Continue,
    /// Skill produced output at (ptr, len). Expect Halt next.
    Output { ptr: u32, len: u32 },
    /// Skill emitted an event.
    Emit(Vec<u8>),
    /// Skill logged a message.
    Log(String),
    /// Yield — reschedule this fiber.
    Yield,
    /// Async ecalli (4-7) — caller must block fiber and handle.
    Async(u32),
    /// Unknown ecalli — caller must handle.
    Unknown(u32),
}

/// Handle a synchronous host call.
///
/// `input_data` is the assembled input buffer (for host_input).
/// Reads/writes PVM registers and memory directly.
pub fn handle_host_call(pvm: &mut Pvm, call_id: u32, input_data: &[u8]) -> HostAction {
    match call_id {
        ecalli::HOST_INPUT => {
            // φ7 = buf ptr, φ8 = buf capacity
            // Returns: φ7 = actual input length
            //
            // When called with cap=0, returns the total input size without
            // writing anything (size query). The skill uses this to allocate
            // a buffer, then calls again with the real pointer and capacity.
            let buf = pvm.registers[7] as u32;
            let cap = pvm.registers[8] as u32;
            let to_write = input_data.len().min(cap as usize);
            if to_write > 0 {
                pvm.memory.write_bytes(buf, &input_data[..to_write]);
            }
            pvm.registers[7] = input_data.len() as u64;
            HostAction::Continue
        }

        ecalli::HOST_OUTPUT => {
            // φ7 = buf ptr, φ8 = buf length
            let ptr = pvm.registers[7] as u32;
            let len = pvm.registers[8] as u32;
            HostAction::Output { ptr, len }
        }

        ecalli::HOST_EMIT => {
            // φ7 = buf ptr, φ8 = buf length
            let ptr = pvm.registers[7] as u32;
            let len = pvm.registers[8] as u32;
            let data = pvm.memory.read_bytes(ptr, len).unwrap_or_default();
            HostAction::Emit(data)
        }

        ecalli::HOST_LOG => {
            // φ7 = buf ptr, φ8 = buf length
            let ptr = pvm.registers[7] as u32;
            let len = pvm.registers[8] as u32;
            let bytes = pvm.memory.read_bytes(ptr, len).unwrap_or_default();
            let msg = String::from_utf8_lossy(&bytes).into_owned();
            HostAction::Log(msg)
        }

        ecalli::SBRK => {
            // φ7 = pages requested → φ7 = new base (or u64::MAX on failure)
            let pages = pvm.registers[7] as u32;
            debug!("sbrk: pages={pages}, heap_top={:#x}", pvm.heap_top);
            let new_base = pvm.heap_top;

            // Cap sbrk at 256 pages (1MB) per call
            if pages > 256 {
                warn!("sbrk: refusing {pages} pages (max 256)");
                pvm.registers[7] = u64::MAX;
                return HostAction::Continue;
            }

            let new_top = new_base + pages * PVM_PAGE_SIZE;

            // Check 32-bit overflow
            if new_top < new_base || new_top > 0x8000_0000 {
                pvm.registers[7] = u64::MAX;
            } else {
                // Map new pages as ReadWrite
                for i in 0..pages {
                    let page_addr = (new_base / PVM_PAGE_SIZE) + i;
                    pvm.memory
                        .map_page(page_addr, javm::memory::PageAccess::ReadWrite);
                }
                pvm.heap_top = new_top;
                pvm.registers[7] = new_base as u64;
            }
            HostAction::Continue
        }

        ecalli::YIELD => HostAction::Yield,

        4..=7 => HostAction::Async(call_id),

        id => HostAction::Unknown(id),
    }
}

