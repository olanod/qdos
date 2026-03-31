use std::io;

use futures_core::Stream;

use super::no_response;
use crate::msg::region::{self, CreateRegion, Event, RegionInfo, Request, Response};
use crate::msg::{Envelope, H3Cell, Msg};
use crate::transport::Transport;

macro_rules! expect {
    ($self:ident, $pat:pat => $val:expr) => {
        loop {
            match $self.recv_msg().await? {
                Some(Envelope {
                    msg: Msg::Region(region::Msg::Response($pat)),
                    ..
                }) => break Ok($val),
                Some(_) => continue,
                None => break Err(no_response()),
            }
        }
    };
}

#[allow(async_fn_in_trait)]
pub trait RegionApi: Transport {
    async fn create_region(&mut self, req: CreateRegion) -> io::Result<RegionInfo> {
        self.publish(
            "region/request",
            Msg::Region(region::Msg::Request(Request::Create(req))),
        )
        .await?;
        expect!(self, Response::Info(info) => info)
    }

    async fn get_region(&mut self, cell: H3Cell) -> io::Result<RegionInfo> {
        self.publish(
            "region/request",
            Msg::Region(region::Msg::Request(Request::Get(cell))),
        )
        .await?;
        expect!(self, Response::Info(info) => info)
    }

    async fn list_regions(&mut self) -> io::Result<Vec<RegionInfo>> {
        self.publish(
            "region/request",
            Msg::Region(region::Msg::Request(Request::List)),
        )
        .await?;
        expect!(self, Response::Listed(list) => list)
    }

    async fn delete_region(&mut self, cell: H3Cell) -> io::Result<()> {
        self.publish(
            "region/request",
            Msg::Region(region::Msg::Request(Request::Delete(cell))),
        )
        .await?;
        expect!(self, Response::Deleted => ())
    }

    fn region_events(&mut self) -> impl Stream<Item = io::Result<(String, Event)>> + '_ {
        async_stream::try_stream! {
            self.subscribe("region/*").await?;
            loop {
                match self.recv_msg().await? {
                    Some(Envelope { topic, msg: Msg::Region(region::Msg::Event(event)) }) => yield (topic, event),
                    Some(_) => continue,
                    None => break,
                }
            }
        }
    }
}

impl<T: Transport> RegionApi for T {}
