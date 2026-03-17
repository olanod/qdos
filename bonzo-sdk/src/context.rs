use crate::host;

/// Context passed to message handlers. Provides access to host capabilities.
pub struct Context {
    _private: (),
}

impl Context {
    pub(crate) fn new() -> Self {
        Self { _private: () }
    }

    /// Emit an event to the host (for long-running tasks / streaming).
    pub fn emit(&mut self, event: &[u8]) {
        unsafe { host::host_emit(event.as_ptr(), event.len() as u32) }
    }

    /// Log a message.
    pub fn log(&mut self, msg: &str) {
        unsafe { host::host_log(msg.as_ptr(), msg.len() as u32) }
    }
}
