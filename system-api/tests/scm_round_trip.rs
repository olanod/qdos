//! End-to-end: qdos IPC messages round-trip through `ScmTransport` with a
//! real fd attached via SCM_RIGHTS, in both directions.
//!
//! This is the mechanism the daemon will use to hand device capabilities
//! (DRM lease, evdev, serial) to less-privileged clients.

use std::os::fd::{AsFd, OwnedFd};

use conduits::channel::ScmChannel;
use qdos_system_api::{ClientMsg, Envelope, ScmTransport, ServerMsg, system};
use tokio::net::UnixStream;

/// Daemon-side counterpart to [`ScmTransport`]: same channel, opposite
/// directions.
type DaemonChannel = ScmChannel<ServerMsg, ClientMsg>;

fn open_dev_null() -> OwnedFd {
    let file = std::fs::File::open("/dev/null").expect("open /dev/null");
    OwnedFd::from(file)
}

#[tokio::test(flavor = "current_thread")]
async fn client_publish_with_fd_round_trips() {
    let (a, b) = UnixStream::pair().expect("socketpair");
    let client: ScmTransport = ScmChannel::from_stream(a);
    let server: DaemonChannel = ScmChannel::from_stream(b);

    let fd = open_dev_null();
    let envelope = Envelope::new("system/shutdown", system::Event::Stopping);
    client
        .send_with_fds(&ClientMsg::Publish(envelope), &[fd.as_fd()])
        .await
        .expect("send_with_fds");

    let (got, mut fds) = server
        .recv_with_fds()
        .await
        .expect("recv")
        .expect("frame present");
    assert_eq!(fds.len(), 1, "expected one attached fd, got {}", fds.len());
    let ClientMsg::Publish(env) = got else {
        panic!("expected Publish, got {got:?}");
    };
    assert_eq!(env.topic, "system/shutdown");

    // The kernel duplicates the fd on delivery; it must be valid.
    let _ = std::fs::File::from(fds.pop().unwrap());
}

#[tokio::test(flavor = "current_thread")]
async fn server_delivery_with_fd_round_trips() {
    let (a, b) = UnixStream::pair().expect("socketpair");
    let client: ScmTransport = ScmChannel::from_stream(a);
    let server: DaemonChannel = ScmChannel::from_stream(b);

    let fd = open_dev_null();
    let envelope = Envelope::new("system/ready", system::Event::Ready);
    server
        .send_with_fds(&ServerMsg::Delivery(envelope), &[fd.as_fd()])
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
    assert_eq!(env.topic, "system/ready");
    let _ = std::fs::File::from(fds.pop().unwrap());
}

#[tokio::test(flavor = "current_thread")]
async fn plain_frames_carry_no_fds() {
    let (a, b) = UnixStream::pair().expect("socketpair");
    let client: ScmTransport = ScmChannel::from_stream(a);
    let server: DaemonChannel = ScmChannel::from_stream(b);

    client
        .send(&ClientMsg::Subscribe { pattern: "system/*".into() })
        .await
        .expect("send");
    let (got, fds) = server
        .recv_with_fds()
        .await
        .expect("recv")
        .expect("frame present");
    assert!(fds.is_empty());
    assert!(matches!(got, ClientMsg::Subscribe { .. }));
}
