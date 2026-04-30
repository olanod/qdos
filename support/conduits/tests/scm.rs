//! SCM_RIGHTS round-trip test: hand a memfd from one side of a
//! socketpair to the other, verify they share memory.

#![cfg(feature = "channel")]

use std::os::fd::{AsFd, OwnedFd};

use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use rustix::mm::{MapFlags, ProtFlags, mmap};
use tokio::net::UnixStream;

use conduits::channel::scm;

fn make_memfd(payload: &[u8]) -> OwnedFd {
    let fd = memfd_create("conduits-scm-test", MemfdFlags::CLOEXEC).expect("memfd_create");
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
        .expect("mmap producer")
    } as *mut u8;
    unsafe {
        std::ptr::copy_nonoverlapping(payload.as_ptr(), ptr, payload.len());
        rustix::mm::munmap(ptr.cast(), payload.len()).expect("munmap producer");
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
        .expect("mmap consumer")
    } as *const u8;
    let mut out = vec![0u8; len];
    unsafe {
        std::ptr::copy_nonoverlapping(ptr, out.as_mut_ptr(), len);
        rustix::mm::munmap(ptr.cast_mut().cast(), len).expect("munmap consumer");
    }
    out
}

#[tokio::test(flavor = "current_thread")]
async fn fd_round_trip_via_socketpair() {
    let (a, b) = UnixStream::pair().expect("socketpair");

    let payload = b"hello via shared memory";
    let memfd = make_memfd(payload);

    // Sender attaches the memfd as SCM_RIGHTS to a 5-byte cookie.
    let cookie = b"COOKI";
    let n = scm::send_with_fds(&a, cookie, &[memfd.as_fd()])
        .await
        .expect("send_with_fds");
    assert_eq!(n, cookie.len());

    let mut buf = [0u8; 5];
    let (read_n, mut fds) = scm::recv_with_fds(&b, &mut buf)
        .await
        .expect("recv_with_fds");
    assert_eq!(read_n, cookie.len());
    assert_eq!(&buf, cookie);
    assert_eq!(fds.len(), 1);

    let received = fds.pop().unwrap();
    let got = read_via_mmap(&received, payload.len());
    assert_eq!(got, payload);
}

#[tokio::test(flavor = "current_thread")]
async fn recv_returns_empty_fds_when_none_attached() {
    let (a, b) = UnixStream::pair().expect("socketpair");

    let n = scm::send_with_fds(&a, b"plain", &[])
        .await
        .expect("send_with_fds");
    assert_eq!(n, 5);

    let mut buf = [0u8; 5];
    let (read_n, fds) = scm::recv_with_fds(&b, &mut buf)
        .await
        .expect("recv_with_fds");
    assert_eq!(read_n, 5);
    assert_eq!(&buf, b"plain");
    assert!(fds.is_empty());
}
