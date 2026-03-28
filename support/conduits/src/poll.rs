//! Runtime-agnostic fd readiness helpers.
//!
//! These use `std::future::poll_fn` with a short blocking `rustix::event::poll`
//! (1 ms timeout) as a yield point. With a reactor wrapping via `AsyncFd`, the
//! waker fires on readiness and the 1 ms timeout is never reached. Without a
//! reactor, this degrades to a 1 ms poll loop — acceptable for real-time media.

use std::future::poll_fn;
use std::os::unix::io::BorrowedFd;
use std::task::Poll;

use rustix::event::{PollFd, PollFlags, poll};

const POLL_TIMEOUT: rustix::event::Timespec = rustix::event::Timespec {
    tv_sec: 0,
    tv_nsec: 1_000_000, // 1 ms
};

/// Wait for an fd to become readable.
pub(crate) async fn wait_readable(fd: BorrowedFd<'_>) {
    poll_fn(|cx| {
        let mut pfds = [PollFd::new(&fd, PollFlags::IN)];
        match poll(&mut pfds, Some(&POLL_TIMEOUT)) {
            Ok(n) if n > 0 => Poll::Ready(()),
            _ => {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }
    })
    .await
}

/// Wait for an fd to become writable.
pub(crate) async fn wait_writable(fd: BorrowedFd<'_>) {
    poll_fn(|cx| {
        let mut pfds = [PollFd::new(&fd, PollFlags::OUT)];
        match poll(&mut pfds, Some(&POLL_TIMEOUT)) {
            Ok(n) if n > 0 => Poll::Ready(()),
            _ => {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }
    })
    .await
}
