//! SCM_RIGHTS-aware surface declarations.
//!
//! [`SurfaceApi::declare_surface`] returns the wire-level
//! `Option<ConduitHandle>` — an opaque token that says "the Nth fd in
//! the SCM_RIGHTS cmsg attached to this response". To get the actual
//! [`OwnedFd`] you need a channel that captured the fd via `recvmsg`,
//! i.e. an [`ScmChannel`].
//!
//! [`SurfaceScmApi::declare_surface_with_input`] wraps the dance:
//! issue the declare, then drain any fds the reader buffered while
//! receiving the response. Returns `(SurfaceId, Option<OwnedFd>)`,
//! ready for the caller to wrap the fd in another [`ScmChannel`] for
//! `InputEvent` reception.
//!
//! Use this only on a *single-task* `ScmChannel`. On a channel shared
//! across tasks (e.g. a reader task + dispatch loop), `recv` and
//! `drain_pending_fds` race — fds might land on the wrong call. The
//! caller should hold a private `ScmTransport` for the declare or
//! plumb fds out of their reader task explicitly.
//!
//! [`ScmChannel`]: conduits::channel::ScmChannel

use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};

use conduits::channel::ScmChannel;

use crate::api::SurfaceApi;
use crate::msg::surface::{self, ConduitHandle, Declaration, Response, SurfaceId};
use crate::msg::{AipeId, ClientMsg, Envelope, Msg, ServerMsg};

/// Fd-aware extension to [`SurfaceApi`] available on
/// [`crate::ScmTransport`] (and any other `ScmChannel<ClientMsg,
/// ServerMsg>`).
#[allow(async_fn_in_trait)]
pub trait SurfaceScmApi {
    /// Declare a surface and return any input-channel fd the daemon
    /// attached via SCM_RIGHTS. `Some` exactly when
    /// `decl.hints.interactive` and the daemon successfully created a
    /// socketpair.
    async fn declare_surface_with_input(
        &mut self,
        aipe: AipeId,
        decl: Declaration,
    ) -> io::Result<(SurfaceId, Option<OwnedFd>)>;

    /// General fd-aware declare: attach `request_fds` (typically a
    /// pixel-ring memfd referenced by `Content::Pixels { ring:
    /// ConduitHandle(0), .. }`) to the request, and return both the
    /// allocated `SurfaceId` and any fd the daemon attached to the
    /// response (input channel for `hints.interactive`).
    async fn declare_surface_with_io(
        &mut self,
        aipe: AipeId,
        decl: Declaration,
        request_fds: &[BorrowedFd<'_>],
    ) -> io::Result<(SurfaceId, Option<OwnedFd>)>;
}

impl SurfaceScmApi for ScmChannel<ClientMsg, ServerMsg> {
    async fn declare_surface_with_input(
        &mut self,
        aipe: AipeId,
        decl: Declaration,
    ) -> io::Result<(SurfaceId, Option<OwnedFd>)> {
        // SurfaceApi::declare_surface drives publish + recv via the
        // Channel impl, which under the hood is recvmsg+cmsg — any fd
        // attached to the response lands in the channel's pending_fds.
        let (id, handle) = SurfaceApi::declare_surface(self, aipe, decl).await?;
        let fd = match handle {
            Some(ConduitHandle(_)) => self.drain_pending_fds().await.into_iter().next(),
            None => None,
        };
        Ok((id, fd))
    }

    async fn declare_surface_with_io(
        &mut self,
        aipe: AipeId,
        decl: Declaration,
        request_fds: &[BorrowedFd<'_>],
    ) -> io::Result<(SurfaceId, Option<OwnedFd>)> {
        // Inline the publish + expect dance because SurfaceApi's
        // default uses self.publish (no fds). We call send_with_fds
        // directly so the daemon receives the ring fd in the same
        // recvmsg cmsg as the request frame.
        let req = surface::Request::Declare { aipe, decl };
        let env = Envelope::new(
            "surface/request",
            Msg::Surface(surface::Msg::Request(req)),
        );
        self.send_with_fds(&ClientMsg::Publish(env), request_fds)
            .await?;

        loop {
            let Some((msg, fds)) = self.recv_with_fds().await? else {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "no response",
                ));
            };
            match msg {
                ServerMsg::Delivery(env) => match env.msg {
                    Msg::Surface(surface::Msg::Response(Response::Declared {
                        id,
                        input_channel,
                    })) => {
                        let resp_fd = match input_channel {
                            Some(ConduitHandle(_)) => fds.into_iter().next(),
                            None => None,
                        };
                        return Ok((id, resp_fd));
                    }
                    Msg::Surface(surface::Msg::Response(Response::Error(e))) => {
                        return Err(io::Error::other(e));
                    }
                    _ => continue, // unrelated delivery, keep looping
                },
                ServerMsg::Error(e) => return Err(io::Error::other(e)),
                ServerMsg::Ack | ServerMsg::ContextSet(_) => continue,
            }
        }
    }
}
