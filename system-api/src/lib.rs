pub mod api;
pub mod msg;
pub mod transport;

/// Re-export conduits framing for direct use by the daemon.
#[cfg(feature = "transport-unix")]
pub use conduits::channel::frame;
#[cfg(feature = "transport-unix")]
pub mod unix;

pub use msg::{
    ClientMsg, Envelope, Msg, ServerMsg, audio, device, display, input, install, network, storage,
    system,
};
pub use transport::Transport;

#[cfg(feature = "transport-unix")]
pub use unix::{ScmTransport, UnixTransport};

#[cfg(feature = "audio")]
pub use api::AudioApi;
#[cfg(feature = "device")]
pub use api::DeviceApi;
#[cfg(feature = "input")]
pub use api::InputApi;
#[cfg(feature = "log")]
pub use api::LogApi;
#[cfg(feature = "network")]
pub use api::NetworkApi;
#[cfg(feature = "storage")]
pub use api::StorageApi;
#[cfg(feature = "system")]
pub use api::SystemApi;

pub const SOCKET_PATH: &str = "/run/qdos/system.sock";

/// Returns the IPC socket path, checking `QDOS_SOCKET` env var first.
pub fn socket_path() -> String {
    std::env::var("QDOS_SOCKET").unwrap_or_else(|_| SOCKET_PATH.into())
}
