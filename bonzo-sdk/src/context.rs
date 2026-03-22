/// Context passed to message handlers. Provides access to host capabilities.
pub struct Context {
    _private: (),
}

impl Context {
    pub(crate) fn new() -> Self {
        Self { _private: () }
    }

    /// Emit an event to the host (for long-running tasks / streaming).
    #[cfg(target_arch = "riscv32")]
    pub fn emit(&mut self, event: &[u8]) {
        unsafe { crate::host::host_emit(event.as_ptr(), event.len() as u32) }
    }

    /// Log a message.
    #[cfg(target_arch = "riscv32")]
    pub fn log(&mut self, msg: &str) {
        unsafe { crate::host::host_log(msg.as_ptr(), msg.len() as u32) }
    }


    // Stubs for type-checking on non-PVM targets (cargo check on host).
    #[cfg(not(target_arch = "riscv32"))]
    pub fn emit(&mut self, _event: &[u8]) {}

    #[cfg(not(target_arch = "riscv32"))]
    pub fn log(&mut self, _msg: &str) {}

}
