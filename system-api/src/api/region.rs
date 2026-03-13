use std::io;

use futures_core::Stream;

use super::{no_response, unexpected};
use crate::msg::region::{self, CreateRegion, Event, RegionInfo, Request, Response};
use crate::msg::{Envelope, H3Cell, Msg};
use crate::transport::Transport;

#[allow(async_fn_in_trait)]
pub trait RegionApi: Transport {
    async fn create_region(&mut self, req: CreateRegion) -> io::Result<RegionInfo> {
        self.publish(
            "region.create",
            Msg::Region(region::Msg::Request(Request::Create(req))),
        )
        .await?;
        match self.recv().await? {
            Some(Envelope {
                msg: Msg::Region(region::Msg::Response(Response::Info(info))),
                ..
            }) => Ok(info),
            Some(ref e) => Err(unexpected(e)),
            None => Err(no_response()),
        }
    }

    async fn get_region(&mut self, cell: H3Cell) -> io::Result<RegionInfo> {
        self.publish(
            "region.get",
            Msg::Region(region::Msg::Request(Request::Get(cell))),
        )
        .await?;
        match self.recv().await? {
            Some(Envelope {
                msg: Msg::Region(region::Msg::Response(Response::Info(info))),
                ..
            }) => Ok(info),
            Some(ref e) => Err(unexpected(e)),
            None => Err(no_response()),
        }
    }

    async fn list_regions(&mut self) -> io::Result<Vec<RegionInfo>> {
        self.publish(
            "region.list",
            Msg::Region(region::Msg::Request(Request::List)),
        )
        .await?;
        match self.recv().await? {
            Some(Envelope {
                msg: Msg::Region(region::Msg::Response(Response::Listed(list))),
                ..
            }) => Ok(list),
            Some(ref e) => Err(unexpected(e)),
            None => Err(no_response()),
        }
    }

    async fn delete_region(&mut self, cell: H3Cell) -> io::Result<()> {
        self.publish(
            "region.delete",
            Msg::Region(region::Msg::Request(Request::Delete(cell))),
        )
        .await?;
        match self.recv().await? {
            Some(Envelope {
                msg: Msg::Region(region::Msg::Response(Response::Deleted)),
                ..
            }) => Ok(()),
            Some(ref e) => Err(unexpected(e)),
            None => Err(no_response()),
        }
    }

    fn region_events(&mut self) -> impl Stream<Item = io::Result<(String, Event)>> + '_ {
        async_stream::try_stream! {
            self.subscribe("region.*").await?;
            loop {
                match self.recv().await? {
                    Some(Envelope { topic, msg: Msg::Region(region::Msg::Event(event)) }) => {
                        yield (topic, event);
                    }
                    Some(_) => continue,
                    None => break,
                }
            }
        }
    }
}

impl<T: Transport> RegionApi for T {}
