// PVM host ABI imports.
// Provided by the host runtime when executing a skill binary.

unsafe extern "C" {
    /// Read input buffer (state + message) from host.
    /// Writes up to `len` bytes into `buf`, returns actual bytes written.
    pub fn host_input(buf: *mut u8, len: u32) -> u32;

    /// Write output buffer (new state + reply) to host.
    pub fn host_output(buf: *const u8, len: u32);

    /// Emit an event to the host.
    pub fn host_emit(buf: *const u8, len: u32);

    /// Log a message.
    pub fn host_log(buf: *const u8, len: u32);
}
