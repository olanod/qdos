use std::io;

use super::no_response;
use crate::msg::surface::{
    self, ConduitHandle, Content, Declaration, Hints, Request, Response, SurfaceId, SurfaceInfo,
};
use crate::msg::{AipeId, Envelope, Msg};
use crate::transport::Transport;

fn req(r: Request) -> Msg {
    Msg::Surface(surface::Msg::Request(r))
}

/// Expect a specific Response variant; loop past unrelated deliveries.
/// `Response::Error(_)` short-circuits to an `io::Error`, otherwise the
/// caller would hang forever waiting for a response that's never coming.
macro_rules! expect {
    ($self:ident, $pat:pat => $val:expr) => {
        loop {
            match $self.recv_msg().await? {
                Some(Envelope {
                    msg: Msg::Surface(surface::Msg::Response($pat)),
                    ..
                }) => break Ok($val),
                Some(Envelope {
                    msg: Msg::Surface(surface::Msg::Response(Response::Error(e))),
                    ..
                }) => break Err(std::io::Error::other(e)),
                Some(_) => continue,
                None => break Err(no_response()),
            }
        }
    };
}

#[allow(async_fn_in_trait)]
pub trait SurfaceApi: Transport {
    /// Declare a new surface owned by `aipe`. On success returns
    /// `(SurfaceId, optional input channel handle)`. The input
    /// channel is `Some` only when `decl.hints.interactive` is true;
    /// the aipe opens its end of that channel to receive
    /// `InputEvent`s targeted at this surface.
    async fn declare_surface(
        &mut self,
        aipe: AipeId,
        decl: Declaration,
    ) -> io::Result<(SurfaceId, Option<ConduitHandle>)> {
        self.publish("surface/request", req(Request::Declare { aipe, decl }))
            .await?;
        expect!(self, Response::Declared { id, input_channel } => (id, input_channel))
    }

    /// Update an existing surface. Either field may be `None` to
    /// leave it unchanged.
    async fn update_surface(
        &mut self,
        id: SurfaceId,
        content: Option<Content>,
        hints: Option<Hints>,
    ) -> io::Result<()> {
        self.publish("surface/request", req(Request::Update { id, content, hints }))
            .await?;
        expect!(self, Response::Updated => ())
    }

    /// Withdraw a surface — OS stops rendering it and closes any
    /// associated conduit.
    async fn withdraw_surface(&mut self, id: SurfaceId) -> io::Result<()> {
        self.publish("surface/request", req(Request::Withdraw(id)))
            .await?;
        expect!(self, Response::Withdrawn => ())
    }

    /// List surfaces an aipe currently owns.
    async fn list_surfaces(&mut self, aipe: AipeId) -> io::Result<Vec<SurfaceInfo>> {
        self.publish("surface/request", req(Request::List(aipe)))
            .await?;
        expect!(self, Response::Listed(list) => list)
    }
}

impl<T: Transport> SurfaceApi for T {}
