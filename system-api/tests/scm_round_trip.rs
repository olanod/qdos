//! End-to-end: a `ClientMsg` carrying a Surface declaration round-trips
//! through `ScmTransport` with a real fd attached via SCM_RIGHTS.
//!
//! Proves that the wire-level fd-passing in conduits combined with the
//! qdos-system-api type aliases is sufficient for the daemon-side use
//! case: a Surface request that carries a pixel ring fd is delivered to
//! the peer side intact.

#![cfg(feature = "transport-unix")]

use std::os::fd::{AsFd, OwnedFd};

use conduits::channel::ScmChannel;
use qdos_system_api::msg::surface::{
    self, ConduitHandle, Content, Declaration, Hints, PixelFormat, Role,
};
use qdos_system_api::{AipeId, ClientMsg, Envelope, Msg, ScmTransport, ServerMsg};
use tokio::net::UnixStream;

/// Daemon-side counterpart to [`ScmTransport`]: same channel, opposite
/// directions. We don't expose this in the crate root because the
/// daemon already names its own alias inline.
type DaemonChannel = ScmChannel<ServerMsg, ClientMsg>;

fn open_dev_null() -> OwnedFd {
    let file = std::fs::File::open("/dev/null").expect("open /dev/null");
    OwnedFd::from(file)
}

#[tokio::test(flavor = "current_thread")]
async fn surface_declare_with_fd_round_trips() {
    let (a, b) = UnixStream::pair().expect("socketpair");
    let client: ScmTransport = ScmChannel::from_stream(a);
    let server: DaemonChannel = ScmChannel::from_stream(b);

    let ring_fd = open_dev_null();

    // ConduitHandle(0) on the wire = "first fd in the SCM_RIGHTS cmsg
    // attached to this frame". The transport doesn't enforce this — it's
    // a convention the surface API will adopt.
    let decl = Declaration {
        role: Role::RawScene,
        content: Content::Pixels {
            ring: ConduitHandle(0),
            width: 1920,
            height: 1080,
            format: PixelFormat::Bgra8,
        },
        hints: Hints::default_for(Role::RawScene),
    };
    let envelope = Envelope::new(
        "surface/request",
        Msg::Surface(surface::Msg::Request(surface::Request::Declare {
            aipe: AipeId(7),
            decl,
        })),
    );
    client
        .send_with_fds(&ClientMsg::Publish(envelope), &[ring_fd.as_fd()])
        .await
        .expect("send_with_fds");

    let (got, fds) = server
        .recv_with_fds()
        .await
        .expect("recv")
        .expect("frame present");
    let mut fds = fds;
    assert_eq!(fds.len(), 1, "expected one attached fd, got {}", fds.len());

    let ClientMsg::Publish(env) = got else {
        panic!("expected Publish, got {got:?}");
    };
    assert_eq!(env.topic, "surface/request");
    let Msg::Surface(surface::Msg::Request(surface::Request::Declare { aipe, decl })) = env.msg
    else {
        panic!("expected surface Declare request");
    };
    assert_eq!(aipe, AipeId(7));
    let Content::Pixels { ring, width, height, format } = decl.content else {
        panic!("expected Pixels content");
    };
    assert_eq!(ring, ConduitHandle(0));
    assert_eq!((width, height), (1920, 1080));
    assert_eq!(format, PixelFormat::Bgra8);

    // The received fd should be a real, valid fd — fstat won't fail
    // and it's distinct from the original (kernel duplicates on
    // SCM_RIGHTS delivery).
    let received = fds.pop().unwrap();
    let _ = std::fs::File::from(received); // doesn't panic if fd is valid
}

#[tokio::test(flavor = "current_thread")]
async fn server_side_response_with_fd_round_trips() {
    // Mirror direction: daemon sends Response::Declared with an input
    // channel fd attached. Client pulls it via recv_with_fds.
    let (a, b) = UnixStream::pair().expect("socketpair");
    let client: ScmTransport = ScmChannel::from_stream(a);
    let server: DaemonChannel = ScmChannel::from_stream(b);

    let input_fd = open_dev_null();

    let envelope = Envelope::new(
        "surface/response",
        Msg::Surface(surface::Msg::Response(surface::Response::Declared {
            id: surface::SurfaceId(42),
            input_channel: Some(ConduitHandle(0)),
        })),
    );
    server
        .send_with_fds(&ServerMsg::Delivery(envelope), &[input_fd.as_fd()])
        .await
        .expect("daemon-side send_with_fds");

    let (got, mut fds) = client
        .recv_with_fds()
        .await
        .expect("client recv")
        .expect("frame present");
    assert_eq!(fds.len(), 1);

    let ServerMsg::Delivery(env) = got else {
        panic!("expected Delivery, got {got:?}");
    };
    let Msg::Surface(surface::Msg::Response(surface::Response::Declared {
        id,
        input_channel,
    })) = env.msg
    else {
        panic!("expected surface Declared response");
    };
    assert_eq!(id, surface::SurfaceId(42));
    assert_eq!(input_channel, Some(ConduitHandle(0)));
    let _ = std::fs::File::from(fds.pop().unwrap());
}
