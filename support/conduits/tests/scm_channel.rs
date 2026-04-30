//! End-to-end test for `ScmChannel`: a length-prefixed rkyv frame
//! that carries an attached fd via SCM_RIGHTS.

#![cfg(feature = "channel")]

use std::os::fd::{AsFd, OwnedFd};

use rkyv::{Archive, Deserialize, Serialize};
use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use rustix::mm::{MapFlags, ProtFlags, mmap};
use tokio::net::UnixStream;

use conduits::channel::ScmChannel;

#[derive(Clone, Debug, Archive, Serialize, Deserialize, PartialEq)]
pub struct DeclareSurface {
    pub width: u32,
    pub height: u32,
    pub note: String,
}

fn make_memfd(payload: &[u8]) -> OwnedFd {
    let fd = memfd_create("scm-channel-test", MemfdFlags::CLOEXEC).expect("memfd_create");
    ftruncate(&fd, payload.len() as u64).expect("ftruncate");
    let ptr = unsafe {
        mmap(
            std::ptr::null_mut(),
            payload.len(),
            ProtFlags::READ | ProtFlags::WRITE,
            MapFlags::SHARED,
            &fd,
            0,
        )
        .expect("mmap")
    } as *mut u8;
    unsafe {
        std::ptr::copy_nonoverlapping(payload.as_ptr(), ptr, payload.len());
        rustix::mm::munmap(ptr.cast(), payload.len()).expect("munmap");
    }
    fd
}

fn read_via_mmap(fd: &OwnedFd, len: usize) -> Vec<u8> {
    let ptr = unsafe {
        mmap(
            std::ptr::null_mut(),
            len,
            ProtFlags::READ,
            MapFlags::SHARED,
            fd,
            0,
        )
        .expect("mmap")
    } as *const u8;
    let mut out = vec![0u8; len];
    unsafe {
        std::ptr::copy_nonoverlapping(ptr, out.as_mut_ptr(), len);
        rustix::mm::munmap(ptr.cast_mut().cast(), len).expect("munmap");
    }
    out
}

#[tokio::test(flavor = "current_thread")]
async fn frame_with_attached_fd_round_trips() {
    let (a, b) = UnixStream::pair().expect("socketpair");
    let client: ScmChannel<DeclareSurface, DeclareSurface> = ScmChannel::from_stream(a);
    let server: ScmChannel<DeclareSurface, DeclareSurface> = ScmChannel::from_stream(b);

    let payload = b"surface backing memory";
    let memfd = make_memfd(payload);

    let msg = DeclareSurface {
        width: 1920,
        height: 1080,
        note: "with attached ring".into(),
    };
    client
        .send_with_fds(&msg, &[memfd.as_fd()])
        .await
        .expect("send_with_fds");

    let (got_msg, mut fds) = server
        .recv_with_fds()
        .await
        .expect("recv")
        .expect("frame present");
    assert_eq!(got_msg, msg);
    assert_eq!(fds.len(), 1);
    let received = fds.pop().unwrap();
    assert_eq!(read_via_mmap(&received, payload.len()), payload);
}

#[tokio::test(flavor = "current_thread")]
async fn plain_frame_passes_through_with_no_fds() {
    let (a, b) = UnixStream::pair().expect("socketpair");
    let client: ScmChannel<DeclareSurface, DeclareSurface> = ScmChannel::from_stream(a);
    let server: ScmChannel<DeclareSurface, DeclareSurface> = ScmChannel::from_stream(b);

    let msg = DeclareSurface {
        width: 800,
        height: 600,
        note: "no fd".into(),
    };
    client.send(&msg).await.expect("send");
    let got = server.recv().await.expect("recv").expect("frame present");
    assert_eq!(got, msg);
    let pending = server.drain_pending_fds().await;
    assert!(pending.is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn fds_buffered_when_recv_doesnt_collect_them() {
    let (a, b) = UnixStream::pair().expect("socketpair");
    let client: ScmChannel<DeclareSurface, DeclareSurface> = ScmChannel::from_stream(a);
    let server: ScmChannel<DeclareSurface, DeclareSurface> = ScmChannel::from_stream(b);

    let payload = b"buffered fd test";
    let memfd = make_memfd(payload);
    let msg = DeclareSurface {
        width: 1, height: 1, note: "buffered".into(),
    };
    client.send_with_fds(&msg, &[memfd.as_fd()]).await.expect("send");

    // Receive via plain `recv` — fds should be queued, not lost.
    let got = server.recv().await.expect("recv").expect("present");
    assert_eq!(got, msg);

    let mut pending = server.drain_pending_fds().await;
    assert_eq!(pending.len(), 1);
    let received = pending.pop().unwrap();
    assert_eq!(read_via_mmap(&received, payload.len()), payload);
}
