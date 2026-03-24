use std::io;

use futures_core::Stream;

use super::{no_response, unexpected};
use crate::msg::space::{self, CreateSpace, Event, Request, Response, SpaceInfo};
use crate::msg::{Envelope, H3Cell, Msg};
use crate::transport::Transport;

#[allow(async_fn_in_trait)]
pub trait SpaceApi: Transport {
    async fn create_space(&mut self, req: CreateSpace) -> io::Result<SpaceInfo> {
        self.publish(
            "space.create",
            Msg::Space(space::Msg::Request(Request::Create(req))),
        )
        .await?;
        match self.recv().await? {
            Some(Envelope { msg: Msg::Space(space::Msg::Response(Response::Info(info))), .. }) => Ok(info),
            Some(Envelope { msg: Msg::Space(space::Msg::Response(Response::Error(e))), .. }) => Err(io::Error::other(e)),
            Some(ref e) => Err(unexpected(e)),
            None => Err(no_response()),
        }
    }

    async fn get_space(&mut self, cell: H3Cell) -> io::Result<SpaceInfo> {
        self.publish(
            "space.get",
            Msg::Space(space::Msg::Request(Request::Get(cell))),
        )
        .await?;
        match self.recv().await? {
            Some(Envelope { msg: Msg::Space(space::Msg::Response(Response::Info(info))), .. }) => Ok(info),
            Some(Envelope { msg: Msg::Space(space::Msg::Response(Response::Error(e))), .. }) => Err(io::Error::other(e)),
            Some(ref e) => Err(unexpected(e)),
            None => Err(no_response()),
        }
    }

    /// List spaces, optionally filtered by parent region.
    async fn list_spaces(&mut self, region: Option<H3Cell>) -> io::Result<Vec<SpaceInfo>> {
        self.publish(
            "space.list",
            Msg::Space(space::Msg::Request(Request::List(region))),
        )
        .await?;
        match self.recv().await? {
            Some(Envelope { msg: Msg::Space(space::Msg::Response(Response::Listed(list))), .. }) => Ok(list),
            Some(Envelope { msg: Msg::Space(space::Msg::Response(Response::Error(e))), .. }) => Err(io::Error::other(e)),
            Some(ref e) => Err(unexpected(e)),
            None => Err(no_response()),
        }
    }

    async fn delete_space(&mut self, cell: H3Cell) -> io::Result<()> {
        self.publish(
            "space.delete",
            Msg::Space(space::Msg::Request(Request::Delete(cell))),
        )
        .await?;
        match self.recv().await? {
            Some(Envelope { msg: Msg::Space(space::Msg::Response(Response::Deleted)), .. }) => Ok(()),
            Some(Envelope { msg: Msg::Space(space::Msg::Response(Response::Error(e))), .. }) => Err(io::Error::other(e)),
            Some(ref e) => Err(unexpected(e)),
            None => Err(no_response()),
        }
    }

    fn space_events(&mut self) -> impl Stream<Item = io::Result<(String, Event)>> + '_ {
        async_stream::try_stream! {
            self.subscribe("space.*").await?;
            loop {
                match self.recv().await? {
                    Some(Envelope { topic, msg: Msg::Space(space::Msg::Event(event)) }) => {
                        yield (topic, event);
                    }
                    Some(_) => continue,
                    None => break,
                }
            }
        }
    }
}

impl<T: Transport> SpaceApi for T {}
