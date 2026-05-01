//! Smoke test for surface event delivery.
//!
//! Connects to the qdos system daemon, declares a surface, updates its
//! hints, then withdraws it. Each step publishes a broker broadcast
//! that subscribed clients (e.g. planet-aipe) will receive on
//! `surface/declared`, `surface/updated`, `surface/withdrawn`.
//!
//! Run with `just d` already up:
//!     QDOS_SOCKET=/tmp/qdos/system.sock \
//!         cargo run -p qdos-system-api --example surface_smoke

use std::time::Duration;

use qdos_system_api::api::SurfaceApi;
use qdos_system_api::msg::surface::{
    Anchor, Content, Declaration, Depth, Hints, ProceduralKind, Role, Size, Tone,
};
use qdos_system_api::transport::Transport;
use qdos_system_api::{AipeId, UnixTransport};

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    let path = qdos_system_api::socket_path();
    println!("connecting to {path}");
    let mut transport = UnixTransport::connect(&path).await?;

    // The daemon publishes Response::Declared on `surface/response` —
    // we have to be subscribed before we send the request, or the
    // broker delivers the response to no one and we hang.
    transport.subscribe("surface/*").await?;

    // Any AipeId works — the daemon's SurfaceManager doesn't validate
    // ownership today, it just allocates an id and broadcasts.
    let aipe = AipeId(0);

    let decl = Declaration {
        role: Role::StatusBadge,
        content: Content::Procedural(ProceduralKind::StatusDot { tone: Tone::Info }),
        hints: Hints::default_for(Role::StatusBadge),
    };
    let (id, _input) = transport.declare_surface(aipe, decl).await?;
    println!("declared {id:?}");

    std::thread::sleep(Duration::from_millis(500));

    let mut new_hints = Hints::default_for(Role::StatusBadge);
    new_hints.anchor = Anchor::World {
        x: 1.0,
        y: 2.0,
        z: 3.0,
    };
    new_hints.depth = Depth::Foreground;
    new_hints.size = Size::Fixed { w: 64.0, h: 64.0 };
    new_hints.priority = 10;
    transport.update_surface(id, None, Some(new_hints)).await?;
    println!("updated {id:?}");

    std::thread::sleep(Duration::from_millis(500));

    transport.withdraw_surface(id).await?;
    println!("withdrew {id:?}");

    // Tiny grace period so the daemon has flushed the Withdrawn
    // broadcast before we drop the socket.
    std::thread::sleep(Duration::from_millis(200));

    Ok(())
}
