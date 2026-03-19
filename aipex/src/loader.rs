use javm::program::initialize_program;
use javm::vm::Pvm;
use javm::Gas;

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

/// Load a PVM blob and initialize it with the given input and gas budget.
pub fn load_skill(blob: &[u8], input: &[u8], gas: Gas) -> Option<Pvm> {
    initialize_program(blob, input, gas)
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
