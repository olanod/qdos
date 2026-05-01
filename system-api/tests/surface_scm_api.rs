//! End-to-end: `SurfaceScmApi::declare_surface_with_input` returns the
//! attached fd when the peer (acting as daemon) sends a Response::Declared
//! with SCM_RIGHTS, and returns None otherwise. No real daemon — just a
//! socketpair and a hand-rolled response on the server side.

#![cfg(all(feature = "transport-unix", feature = "surface", feature = "aipe"))]

use std::os::fd::{AsFd, OwnedFd};

use conduits::channel::ScmChannel;
use qdos_system_api::api::SurfaceScmApi;
use qdos_system_api::msg::surface::{
    self, ConduitHandle, Content, Declaration, Hints, ProceduralKind, Response, Role, SurfaceId,
    Tone,
};
use qdos_system_api::{AipeId, ClientMsg, Envelope, Msg, ScmTransport, ServerMsg};
use tokio::net::UnixStream;

type DaemonChannel = ScmChannel<ServerMsg, ClientMsg>;

fn open_dev_null() -> OwnedFd {
    OwnedFd::from(std::fs::File::open("/dev/null").unwrap())
}

/// Daemon-side: read one ClientMsg::Publish (the declare request),
/// reply with Response::Declared { input_channel } and (optionally) an
/// fd. Same shape as the real SurfaceManager except synchronous and
/// minimal.
async fn fake_daemon(server: DaemonChannel, input_fd: Option<OwnedFd>) {
    let msg = server.recv().await.unwrap().expect("got client msg");
    let ClientMsg::Publish(env) = msg else {
        panic!("expected Publish");
    };
    let Msg::Surface(surface::Msg::Request(surface::Request::Declare { .. })) = env.msg else {
        panic!("expected Declare");
    };
    let resp = ServerMsg::Delivery(Envelope::new(
        "surface/response",
        Msg::Surface(surface::Msg::Response(Response::Declared {
            id: SurfaceId(99),
            input_channel: input_fd.as_ref().map(|_| ConduitHandle(0)),
        })),
    ));
    let attached: Vec<_> = input_fd.iter().map(|f| f.as_fd()).collect();
    server.send_with_fds(&resp, &attached).await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn declare_with_input_returns_attached_fd() {
    let (a, b) = UnixStream::pair().unwrap();
    let mut client: ScmTransport = ScmChannel::from_stream(a);
    let server: DaemonChannel = ScmChannel::from_stream(b);

    let fd = open_dev_null();
    let daemon = tokio::spawn(fake_daemon(server, Some(fd)));

    let mut hints = Hints::default_for(Role::SpatialCard);
    hints.interactive = true;
    let decl = Declaration {
        role: Role::SpatialCard,
        content: Content::Procedural(ProceduralKind::AipeAvatar),
        hints,
    };
    let (id, fd) = client
        .declare_surface_with_input(AipeId(1), decl)
        .await
        .expect("declare ok");
    daemon.await.unwrap();

    assert_eq!(id, SurfaceId(99));
    let fd = fd.expect("expected an fd");
    let _ = std::fs::File::from(fd); // doesn't panic = valid fd
}

#[tokio::test(flavor = "current_thread")]
async fn declare_without_input_returns_none() {
    let (a, b) = UnixStream::pair().unwrap();
    let mut client: ScmTransport = ScmChannel::from_stream(a);
    let server: DaemonChannel = ScmChannel::from_stream(b);

    let daemon = tokio::spawn(fake_daemon(server, None));

    let decl = Declaration {
        role: Role::StatusBadge,
        content: Content::Procedural(ProceduralKind::StatusDot { tone: Tone::Info }),
        hints: Hints::default_for(Role::StatusBadge),
    };
    let (id, fd) = client
        .declare_surface_with_input(AipeId(1), decl)
        .await
        .expect("declare ok");
    daemon.await.unwrap();

    assert_eq!(id, SurfaceId(99));
    assert!(fd.is_none(), "expected no fd, got Some");
}
