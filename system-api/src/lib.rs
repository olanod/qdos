pub mod client;
pub mod frame;
pub mod msg;

pub use msg::{ClientMsg, Envelope, Msg, ServerMsg, device, system};

pub const SOCKET_PATH: &str = "/run/qdos/system.sock";
