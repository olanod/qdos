//! SCM_RIGHTS fd-passing helpers over a tokio Unix stream.
//!
//! Use these primitives when a control message needs to hand a file
//! descriptor to the peer (typically a memfd-backed conduit ring or one
//! end of a socketpair). The fds are attached to the *first byte* of
//! the byte payload via `SCM_RIGHTS`; the receiver must use [`recv_with_fds`]
//! to pull them. Plain `read()` on a stream with pending SCM_RIGHTS will
//! silently drop the fds, so any channel that may receive fds should
//! receive *every* frame through this path.
//!
//! These functions operate on the unsplit [`tokio::net::UnixStream`].
//! For a length-prefixed framer that integrates fd-passing, see
//! [`super::ScmChannel`].
//!
//! # Wire behavior
//!
//! - Sender does one `sendmsg` per frame with fds in the cmsg.
//! - Receiver does one `recvmsg` per read attempt; received fds are
//!   returned alongside the read bytes. If no fds were attached, the
//!   ancillary buffer is empty.
//! - SOCK_STREAM has no message boundaries, so partial reads are
//!   possible — fds attach to whichever bytes arrive first. Callers
//!   should size their read buffer to cover at least the length prefix
//!   so any fds attached to a frame head are captured atomically with it.

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd};

use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags,
};
use tokio::io::Interest;
use tokio::net::UnixStream;

/// Maximum number of fds we'll attach to or receive from a single frame.
/// 8 is plenty for our use case (typically 1 fd per frame); the cmsg
/// buffer is sized accordingly.
pub const MAX_FDS_PER_FRAME: usize = 8;

/// Send `bytes` with `fds` attached as SCM_RIGHTS.
///
/// Returns the number of bytes actually written. The kernel attaches
/// the fds to those leading bytes; if the call returns less than
/// `bytes.len()`, the *next* send must NOT include the fds again —
/// they're already in flight. Callers should drive partial sends to
/// completion with plain writes.
pub async fn send_with_fds(
    stream: &UnixStream,
    bytes: &[u8],
    fds: &[BorrowedFd<'_>],
) -> io::Result<usize> {
    if fds.len() > MAX_FDS_PER_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "too many fds: {} (max {MAX_FDS_PER_FRAME})",
                fds.len()
            ),
        ));
    }

    loop {
        stream.writable().await?;
        // Build the cmsg fresh each iteration: SendAncillaryBuffer is
        // not reusable across calls.
        let mut cmsg_space = [MaybeUninit::<u8>::uninit(); cmsg_space_for_fds(MAX_FDS_PER_FRAME)];
        let mut cmsg = SendAncillaryBuffer::new(&mut cmsg_space);
        if !fds.is_empty() {
            let pushed = cmsg.push(SendAncillaryMessage::ScmRights(fds));
            if !pushed {
                return Err(io::Error::other(
                    "SendAncillaryBuffer rejected ScmRights — buffer too small",
                ));
            }
        }
        let iov = [IoSlice::new(bytes)];
        match stream.try_io(Interest::WRITABLE, || {
            rustix::net::sendmsg(stream, &iov, &mut cmsg, SendFlags::NOSIGNAL)
                .map_err(|e| io::Error::from_raw_os_error(e.raw_os_error()))
        }) {
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Receive into `buf`, returning `(bytes_read, fds)`. Always uses
/// `recvmsg` with an ancillary buffer so any in-flight SCM_RIGHTS
/// fds are captured rather than silently dropped by the kernel.
pub async fn recv_with_fds(
    stream: &UnixStream,
    buf: &mut [u8],
) -> io::Result<(usize, Vec<OwnedFd>)> {
    loop {
        stream.readable().await?;
        let mut cmsg_space = [MaybeUninit::<u8>::uninit(); cmsg_space_for_fds(MAX_FDS_PER_FRAME)];
        let mut cmsg = RecvAncillaryBuffer::new(&mut cmsg_space);
        let mut iov = [IoSliceMut::new(buf)];

        match stream.try_io(Interest::READABLE, || {
            rustix::net::recvmsg(stream, &mut iov, &mut cmsg, RecvFlags::CMSG_CLOEXEC)
                .map_err(|e| io::Error::from_raw_os_error(e.raw_os_error()))
        }) {
            Ok(ret) => {
                let n = ret.bytes;
                let mut fds: Vec<OwnedFd> = Vec::new();
                for msg in cmsg.drain() {
                    if let RecvAncillaryMessage::ScmRights(rights) = msg {
                        for fd in rights {
                            fds.push(fd);
                        }
                    }
                }
                return Ok((n, fds));
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Compute the cmsg space needed to carry `n` SCM_RIGHTS fds.
///
/// Linux's `CMSG_SPACE(sizeof(int) * n)` boils down to header (16 B
/// aligned) + n * 4 + alignment slack. We over-allocate slightly to
/// stay correct across libc variants; the buffer is on-stack and tiny.
const fn cmsg_space_for_fds(n: usize) -> usize {
    // 32 bytes of header/alignment padding + 4 bytes per fd, rounded up
    // to 16 to match cmsghdr alignment guarantees.
    let raw = 32 + n * 4;
    (raw + 15) & !15
}

/// Drain any pending fds that were attached to a leading byte that
/// `recv_with_fds` already consumed. Useful when the caller buffered
/// part of a frame and wants to pick up fds before reading the body.
///
/// Returns immediately (does not block) if the stream has no readable
/// data and no pending ancillary messages.
pub fn try_recv_pending_fds(stream: &UnixStream) -> io::Result<Vec<OwnedFd>> {
    let mut buf = [0u8; 1];
    let mut iov = [IoSliceMut::new(&mut buf)];
    let mut cmsg_space = [MaybeUninit::<u8>::uninit(); cmsg_space_for_fds(MAX_FDS_PER_FRAME)];
    let mut cmsg = RecvAncillaryBuffer::new(&mut cmsg_space);
    match stream.try_io(Interest::READABLE, || {
        rustix::net::recvmsg(
            stream,
            &mut iov,
            &mut cmsg,
            RecvFlags::CMSG_CLOEXEC | RecvFlags::PEEK,
        )
        .map_err(|e| io::Error::from_raw_os_error(e.raw_os_error()))
    }) {
        Ok(_) => {
            let mut fds: Vec<OwnedFd> = Vec::new();
            for msg in cmsg.drain() {
                if let RecvAncillaryMessage::ScmRights(rights) = msg {
                    for fd in rights {
                        fds.push(fd);
                    }
                }
            }
            Ok(fds)
        }
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

// Suppress unused-fd warning on AsRawFd.
const _: fn(&UnixStream) = |s| {
    let _ = s.as_raw_fd();
};
