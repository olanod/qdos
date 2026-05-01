//! Smoke test for surface request/response + SCM_RIGHTS fd hand-off.
//!
//! Connects to the qdos system daemon over `ScmTransport`, declares
//! a non-interactive surface (no fd expected), then declares an
//! interactive one and asserts the daemon attached an input-channel
//! fd via SCM_RIGHTS that we can drain off the channel. Then withdraws
//! both and exits.
//!
//! Run with `just d` already up:
//!     QDOS_SOCKET=/tmp/qdos/system.sock \
//!         cargo run -p qdos-system-api --example surface_smoke
//!
//! With `RUST_LOG=info just d`, the daemon logs
//! `surface: SurfaceId(N) interactive — attaching input fd via SCM_RIGHTS`
//! at the moment the fd attaches.
//!
//! planet-aipe (subscribed to surface/*) will see the broadcast
//! Event::Declared / Updated / Withdrawn and emit them as Evt to Bevy.

use std::time::Duration;

use qdos_system_api::api::SurfaceApi;
use qdos_system_api::msg::surface::{
    Content, Declaration, Hints, ProceduralKind, Role, Tone,
};
use qdos_system_api::transport::Transport;
use qdos_system_api::{AipeId, ScmTransport};

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    let path = qdos_system_api::socket_path();
    println!("connecting to {path}");
    let mut transport = ScmTransport::connect(&path).await?;

    // Subscribe to surface/* so broker-broadcast events flow back too
    // (the request/response path itself goes direct now and doesn't
    // need a subscription).
    transport.subscribe("surface/*").await?;

    let aipe = AipeId(0);

    // ── Non-interactive: should NOT carry an fd ─────────────────────
    let decl = Declaration {
        role: Role::StatusBadge,
        content: Content::Procedural(ProceduralKind::StatusDot { tone: Tone::Info }),
        hints: Hints::default_for(Role::StatusBadge),
    };
    let (id_a, input) = transport.declare_surface(aipe, decl).await?;
    println!("declared {id_a:?} (non-interactive, input_channel={input:?})");
    let pending = transport.drain_pending_fds().await;
    assert!(pending.is_empty(), "non-interactive shouldn't attach fds");

    std::thread::sleep(Duration::from_millis(200));

    // ── Interactive: SHOULD carry an input-channel fd ──────────────
    let mut hints = Hints::default_for(Role::SpatialCard);
    hints.interactive = true;
    let decl = Declaration {
        role: Role::SpatialCard,
        content: Content::Procedural(ProceduralKind::AipeAvatar),
        hints,
    };
    let (id_b, input) = transport.declare_surface(aipe, decl).await?;
    println!("declared {id_b:?} (interactive, input_channel={input:?})");
    let mut fds = transport.drain_pending_fds().await;
    assert_eq!(
        fds.len(),
        1,
        "interactive declare should produce exactly one fd, got {}",
        fds.len()
    );
    let input_fd = fds.pop().unwrap();
    println!("  ✓ pulled fd from SCM_RIGHTS: {input_fd:?}");
    // Drop it to close the daemon's notion of the input channel
    // cleanly. (No InputEvent producer wired up yet, so there's
    // nothing to read from this fd today.)
    drop(input_fd);

    std::thread::sleep(Duration::from_millis(200));

    transport.withdraw_surface(id_a).await?;
    transport.withdraw_surface(id_b).await?;
    println!("withdrew {id_a:?}, {id_b:?}");

    // Grace period for the daemon to flush event broadcasts before we
    // close the socket.
    std::thread::sleep(Duration::from_millis(200));

    Ok(())
}
