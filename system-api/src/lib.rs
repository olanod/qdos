pub mod api;
pub mod msg;
pub mod transport;

#[cfg(feature = "transport-unix")]
pub mod frame;
#[cfg(feature = "transport-unix")]
pub mod unix;

#[cfg(feature = "transport-mock")]
pub mod mock;

pub use msg::{ClientMsg, Envelope, Msg, ServerMsg, device, system};
pub use transport::Transport;

#[cfg(feature = "transport-unix")]
pub use unix::UnixTransport;
#[cfg(feature = "transport-mock")]
pub use mock::MockTransport;

#[cfg(feature = "device")]
pub use api::DeviceApi;
#[cfg(feature = "system")]
pub use api::SystemApi;

pub const SOCKET_PATH: &str = "/run/qdos/system.sock";
