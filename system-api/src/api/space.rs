use std::io;

use futures_core::Stream;

use super::{no_response, unexpected};
use crate::msg::space::{self, CreateSpace, Event, Request, Response, SpaceInfo};
use crate::msg::{Envelope, H3Cell, Msg};
use crate::transport::Transport;

macro_rules! expect {
    ($self:ident, $pat:pat => $val:expr) => {
        match $self.recv().await? {
            Some(Envelope {
                msg: Msg::Space(space::Msg::Response($pat)),
                ..
            }) => Ok($val),
            Some(Envelope {
                msg: Msg::Space(space::Msg::Response(Response::Error(e))),
                ..
            }) => Err(io::Error::other(e)),
            Some(ref e) => Err(unexpected(e)),
            None => Err(no_response()),
        }
    };
}

#[allow(async_fn_in_trait)]
pub trait SpaceApi: Transport {
    async fn create_space(&mut self, req: CreateSpace) -> io::Result<SpaceInfo> {
        self.publish(
            "space.create",
            Msg::Space(space::Msg::Request(Request::Create(req))),
        )
        .await?;
        expect!(self, Response::Info(info) => info)
    }

    async fn get_space(&mut self, cell: H3Cell) -> io::Result<SpaceInfo> {
        self.publish(
            "space.get",
            Msg::Space(space::Msg::Request(Request::Get(cell))),
        )
        .await?;
        expect!(self, Response::Info(info) => info)
    }

    /// List spaces, optionally filtered by parent region.
    async fn list_spaces(&mut self, region: Option<H3Cell>) -> io::Result<Vec<SpaceInfo>> {
        self.publish(
            "space.list",
            Msg::Space(space::Msg::Request(Request::List(region))),
        )
        .await?;
        expect!(self, Response::Listed(list) => list)
    }

    async fn delete_space(&mut self, cell: H3Cell) -> io::Result<()> {
        self.publish(
            "space.delete",
            Msg::Space(space::Msg::Request(Request::Delete(cell))),
        )
        .await?;
        expect!(self, Response::Deleted => ())
    }

    fn space_events(&mut self) -> impl Stream<Item = io::Result<(String, Event)>> + '_ {
        async_stream::try_stream! {
            self.subscribe("space/*").await?;
            loop {
                match self.recv().await? {
                    Some(Envelope { topic, msg: Msg::Space(space::Msg::Event(event)) }) => yield (topic, event),
                    Some(_) => continue,
                    None => break,
                }
            }
        }
    }
}

impl<T: Transport> SpaceApi for T {}
