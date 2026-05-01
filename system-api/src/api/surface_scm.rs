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
use std::os::fd::OwnedFd;

use conduits::channel::ScmChannel;

use crate::api::SurfaceApi;
use crate::msg::surface::{ConduitHandle, Declaration, SurfaceId};
use crate::msg::{AipeId, ClientMsg, ServerMsg};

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
}
