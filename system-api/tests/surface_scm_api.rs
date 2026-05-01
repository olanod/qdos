//! End-to-end: `SurfaceScmApi::declare_surface_with_input` returns the
//! attached fd when the peer (acting as daemon) sends a Response::Declared
//! with SCM_RIGHTS, and returns None otherwise. No real daemon — just a
//! socketpair and a hand-rolled response on the server side.

#![cfg(all(feature = "transport-unix", feature = "surface", feature = "aipe"))]

use std::os::fd::{AsFd, OwnedFd};

use conduits::channel::ScmChannel;
use qdos_system_api::api::SurfaceScmApi;
use qdos_system_api::msg::surface::{
    self, ConduitHandle, Content, Declaration, Hints, PixelFormat, ProceduralKind, Response,
    Role, SurfaceId, Tone,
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

/// Echoing daemon: receives a Publish with possibly attached fds,
/// asserts how many came in, and replies Response::Declared with
/// `input_channel = Some` + an attached fd if the inbound carried any.
async fn echo_daemon(
    server: DaemonChannel,
    expected_inbound_fds: usize,
    response_input_fd: Option<OwnedFd>,
) {
    let (msg, inbound_fds) = server
        .recv_with_fds()
        .await
        .unwrap()
        .expect("got client msg");
    assert_eq!(
        inbound_fds.len(),
        expected_inbound_fds,
        "inbound fds count mismatch"
    );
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
            input_channel: response_input_fd.as_ref().map(|_| ConduitHandle(0)),
        })),
    ));
    let attached: Vec<_> = response_input_fd.iter().map(|f| f.as_fd()).collect();
    server.send_with_fds(&resp, &attached).await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn declare_with_io_attaches_request_fd_and_receives_response_fd() {
    let (a, b) = UnixStream::pair().unwrap();
    let mut client: ScmTransport = ScmChannel::from_stream(a);
    let server: DaemonChannel = ScmChannel::from_stream(b);

    let ring_fd = open_dev_null();
    let input_resp_fd = open_dev_null();
    // Daemon should see one inbound fd (the ring), reply with one fd (input).
    let daemon = tokio::spawn(echo_daemon(server, 1, Some(input_resp_fd)));

    let mut hints = Hints::default_for(Role::RawScene);
    hints.interactive = true;
    let decl = Declaration {
        role: Role::RawScene,
        content: Content::Pixels {
            ring: ConduitHandle(0),
            width: 800,
            height: 600,
            format: PixelFormat::Bgra8,
        },
        hints,
    };
    let (id, fd) = client
        .declare_surface_with_io(AipeId(1), decl, &[ring_fd.as_fd()])
        .await
        .expect("declare ok");
    daemon.await.unwrap();

    assert_eq!(id, SurfaceId(99));
    let fd = fd.expect("expected an input fd in response");
    let _ = std::fs::File::from(fd);
}

#[tokio::test(flavor = "current_thread")]
async fn declare_with_io_no_request_fds_no_response_fds() {
    let (a, b) = UnixStream::pair().unwrap();
    let mut client: ScmTransport = ScmChannel::from_stream(a);
    let server: DaemonChannel = ScmChannel::from_stream(b);

    // Daemon expects 0 inbound fds, replies with no fd.
    let daemon = tokio::spawn(echo_daemon(server, 0, None));

    let decl = Declaration {
        role: Role::StatusBadge,
        content: Content::Procedural(ProceduralKind::StatusDot { tone: Tone::Info }),
        hints: Hints::default_for(Role::StatusBadge),
    };
    let (id, fd) = client
        .declare_surface_with_io(AipeId(1), decl, &[])
        .await
        .expect("declare ok");
    daemon.await.unwrap();

    assert_eq!(id, SurfaceId(99));
    assert!(fd.is_none());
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
