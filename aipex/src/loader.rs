use javm::memory::{Memory, PageAccess};
use javm::program::{self};
use javm::vm::Pvm;
use javm::{Gas, PVM_PAGE_SIZE};

/// Assemble the input buffer for a bonzo skill invocation.
///
/// Layout: `[state_len: u32 LE][state bytes][message bytes]`
///
/// If no prior state exists, state_len is 0 and no state bytes follow.
pub fn assemble_input(state: Option<&[u8]>, message: &[u8]) -> Vec<u8> {
    let state = state.unwrap_or(&[]);
    let state_len = state.len() as u32;
    let mut buf = Vec::with_capacity(4 + state.len() + message.len());
    buf.extend_from_slice(&state_len.to_le_bytes());
    buf.extend_from_slice(state);
    buf.extend_from_slice(message);
    buf
}

/// Load a PVM blob for a bonzo skill, using a layout that matches
/// the transpiler's address assumptions.
///
/// The grey-transpiler builds rodata/rwdata blobs assuming:
///   rodata base = stack_size (0x10000)
///   rwdata base = 2 * 0x10000 + zone_round(ro_size)
///
/// Standard `initialize_program` inserts args between stack and rodata,
/// which shifts all data addresses. This function uses a layout that puts
/// args AFTER the data sections so addresses match:
///
///   Layout: stack | roData | rwData | args | heap
pub fn load_skill(blob: &[u8], input: &[u8], gas: Gas) -> Option<Pvm> {
    // Parse the standard program blob to extract sections.
    let parsed = program::parse_standard_program(blob)?;

    const PVM_ZONE_SIZE: u32 = 1 << 16; // 64KB — must match grey-transpiler

    let zone_round = |x: u32| -> u32 {
        ((x + PVM_ZONE_SIZE - 1) / PVM_ZONE_SIZE) * PVM_ZONE_SIZE
    };
    let page_round = |x: u32| -> u32 {
        ((x + PVM_PAGE_SIZE - 1) / PVM_PAGE_SIZE) * PVM_PAGE_SIZE
    };

    // Layout: stack | roData | rwData | args | heap
    // Must match the transpiler's address assumptions:
    //   rodata base = stack_size (ZZ = 0x10000)
    //   rwdata base = 2*ZZ + zone_round(ro_size)
    let s = zone_round(parsed.stack_size);
    let ro_start = s; // rodata immediately after stack
    let rw_start = 2 * PVM_ZONE_SIZE + zone_round(parsed.ro_data.len() as u32);
    let arg_start = rw_start + page_round(parsed.rw_data.len() as u32);
    let heap_start = arg_start + page_round(input.len() as u32);
    let heap_end = heap_start + parsed.heap_pages as u32 * PVM_PAGE_SIZE;

    if (heap_end as u64) > (1u64 << 32) {
        return None;
    }

    let mut memory = Memory::new();

    // Map all pages as ReadWrite
    let total_pages = (heap_end + PVM_PAGE_SIZE - 1) / PVM_PAGE_SIZE;
    for i in 0..total_pages {
        memory.map_page(i, PageAccess::ReadWrite);
    }

    // Copy data into memory
    copy_data(&mut memory, ro_start, &parsed.ro_data);
    copy_data(&mut memory, rw_start, &parsed.rw_data);
    copy_data(&mut memory, arg_start, input);

    let mut registers = [0u64; 13];
    let halt_addr: u64 = (1u64 << 32) - (1u64 << 16);
    registers[0] = halt_addr; // RA
    registers[1] = s as u64;  // SP (top of stack)
    registers[7] = arg_start as u64;  // argument base
    registers[8] = input.len() as u64; // argument length

    tracing::debug!(
        "bonzo PVM init: stack=[0,{:#x}), ro={:#x}+{}, rw={:#x}+{}, args={:#x}+{}, heap={:#x}..{:#x}",
        s, ro_start, parsed.ro_data.len(), rw_start, parsed.rw_data.len(),
        arg_start, input.len(), heap_start, heap_end
    );

    let mut pvm = Pvm::new(
        parsed.code,
        parsed.bitmask,
        parsed.jump_table,
        registers,
        memory,
        gas,
    );
    pvm.heap_base = heap_start;
    pvm.heap_top = heap_end;

    Some(pvm)
}

/// Copy data into PVM memory at the given base address.
fn copy_data(memory: &mut Memory, base: u32, data: &[u8]) {
    if data.is_empty() {
        return;
    }
    for (i, chunk) in data.chunks(PVM_PAGE_SIZE as usize).enumerate() {
        let page_addr = base + i as u32 * PVM_PAGE_SIZE;
        memory.write_bytes(page_addr, chunk);
    }
}

/// Extract output from a halted PVM.
///
/// After a bonzo skill calls `host_output(buf, len)`, the buf pointer and
/// length are left in registers φ7 and φ8. We read from those.
pub fn extract_output(pvm: &Pvm, out_ptr: u32, out_len: u32) -> Option<Vec<u8>> {
    pvm.memory.read_bytes(out_ptr, out_len)
}

/// Parse the output buffer into (state, reply) components.
///
/// Layout: `[state_len: u32 LE][state bytes][reply bytes]`
pub fn split_output(output: &[u8]) -> Option<(&[u8], &[u8])> {
    if output.len() < 4 {
        return None;
    }
    let state_len = u32::from_le_bytes([output[0], output[1], output[2], output[3]]) as usize;
    if 4 + state_len > output.len() {
        return None;
    }
    let state = &output[4..4 + state_len];
    let reply = &output[4 + state_len..];
    Some((state, reply))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_abi;
    use javm::vm::ExitReason;

    /// Path to the echo skill ELF binary.
    const ECHO_ELF: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../skills/echo/target/riscv32em-unknown-none-elf/release/skill-echo"
    );

    fn load_echo_blob() -> Vec<u8> {
        let elf_data = std::fs::read(ECHO_ELF)
            .expect("echo skill ELF not found — run: cd skills/echo && cargo build --release");
        grey_transpiler::transpile_elf(&elf_data).expect("transpile failed")
    }

    /// Run a bonzo skill PVM with full host call handling and detailed tracing.
    fn run_skill_traced(blob: &[u8], input: &[u8], gas: Gas) -> (Vec<u8>, Vec<String>) {
        let mut pvm = load_skill(blob, input, gas).expect("failed to load PVM");
        let mut logs = Vec::new();
        let mut output = Vec::new();

        loop {
            let (reason, _gas_remaining) = pvm.run();
            match reason {
                ExitReason::Halt => {
                    eprintln!("[PVM] halted");
                    break;
                }
                ExitReason::OutOfGas => {
                    eprintln!("[PVM] out of gas at pc={:#x}", pvm.pc);
                    break;
                }
                ExitReason::HostCall(id) => {
                    let action = host_abi::handle_host_call(&mut pvm, id, input);
                    match action {
                        host_abi::HostAction::Continue => {}
                        host_abi::HostAction::Output { ptr, len } => {
                            eprintln!("[PVM] host_output: ptr={ptr:#x}, len={len}");
                            // Dump registers
                            eprintln!("[PVM] registers at host_output:");
                            for i in 0..13 {
                                eprintln!("  φ{i} = {:#010x} ({})", pvm.registers[i], pvm.registers[i]);
                            }
                            // Read the output
                            if let Some(data) = extract_output(&pvm, ptr, len) {
                                eprintln!("[PVM] output ({} bytes): {:02x?}", data.len(), &data);
                                output = data;
                            }
                            // Dump heap region around the output
                            eprintln!("[PVM] heap_top = {:#x}", pvm.heap_top);
                            // Dump stack pointer region (register 2 = sp)
                            let sp = pvm.registers[2] as u32;
                            eprintln!("[PVM] sp = {sp:#x}");
                            // Dump some stack memory for context
                            if let Some(stack) = pvm.memory.read_bytes(sp, 128) {
                                eprintln!("[PVM] stack at sp ({} bytes): {:02x?}", stack.len(), &stack);
                            }
                        }
                        host_abi::HostAction::Log(msg) => {
                            eprintln!("[PVM] log: {msg}");
                            logs.push(msg);
                        }
                        host_abi::HostAction::Emit(data) => {
                            eprintln!("[PVM] emit: {} bytes: {:02x?}", data.len(), &data);
                        }
                        host_abi::HostAction::Yield => {
                            eprintln!("[PVM] yield");
                        }
                        host_abi::HostAction::Async(id) => {
                            eprintln!("[PVM] async call {id} — not supported in test");
                            break;
                        }
                        host_abi::HostAction::Unknown(id) => {
                            eprintln!("[PVM] unknown ecalli {id}");
                            break;
                        }
                    }
                }
                ExitReason::Panic => {
                    eprintln!("[PVM] panic at pc={:#x}", pvm.pc);
                    break;
                }
                ExitReason::PageFault(addr) => {
                    eprintln!("[PVM] page fault at addr={addr:#x}, pc={:#x}", pvm.pc);
                    break;
                }
            }
        }

        (output, logs)
    }

    #[test]
    fn echo_skill_pvm_direct() {
        let blob = load_echo_blob();
        eprintln!("blob size: {} bytes", blob.len());

        // Build input manually: state_len=0 + EchoMsg::Echo { text: "hello" }
        // EchoMsg::Echo is variant 0 with an ArchivedString.
        // rkyv serialization of EchoMsg::Echo { text: "hello" }:
        //   [tag: u32 = 0][ArchivedString inline: "hello" + 0xff pad]
        //   = [00,00,00,00, 68,65,6c,6c,6f,ff,ff,ff]
        let msg_bytes: Vec<u8> = vec![
            0x00, 0x00, 0x00, 0x00, // tag = 0 (Echo)
            0x68, 0x65, 0x6c, 0x6c, 0x6f, 0xff, 0xff, 0xff, // "hello" inline
        ];
        eprintln!("message bytes ({} bytes): {:02x?}", msg_bytes.len(), &msg_bytes);

        let input = assemble_input(None, &msg_bytes);
        eprintln!("input ({} bytes): {:02x?}", input.len(), &input);

        let (output, logs) = run_skill_traced(&blob, &input, 1_000_000_000);

        // Verify logs
        assert!(logs.iter().any(|l| l.contains("echo")), "expected [echo] log, got: {:?}", logs);

        // Parse output
        let (state, reply) = split_output(&output).expect("malformed output");
        eprintln!("\n=== RESULTS ===");
        eprintln!("state ({} bytes): {:02x?}", state.len(), state);
        eprintln!("reply ({} bytes): {:02x?}", reply.len(), reply);
        eprintln!("expected: state=4 bytes [01,00,00,00], reply=12 bytes [00,00,00,00,68,65,6c,6c,6f,ff,ff,ff]");
    }
}
