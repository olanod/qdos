mod handlers;
mod state;

// Input will be routed from Slint, not from libinput directly.
// The libinput input module is not needed for the embedded compositor.

pub use state::start;
