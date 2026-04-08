use std::io;

use super::no_response;
use crate::msg::log::{self, Filter, LogEntry, Request, Response};
use crate::msg::{Envelope, Msg};
use crate::transport::Transport;

macro_rules! expect {
    ($self:ident, $pat:pat => $val:expr) => {
        loop {
            match $self.recv_msg().await? {
                Some(Envelope {
                    msg: Msg::Log(log::Msg::Response($pat)),
                    ..
                }) => break Ok($val),
                Some(Envelope {
                    msg: Msg::Log(log::Msg::Response(Response::Error(e))),
                    ..
                }) => break Err(io::Error::other(e)),
                Some(_) => continue,
                None => break Err(no_response()),
            }
        }
    };
}

#[allow(async_fn_in_trait)]
pub trait LogApi: Transport {
    async fn query_logs(&mut self, filter: Filter) -> io::Result<Vec<LogEntry>> {
        self.publish(
            "log/request",
            Msg::Log(log::Msg::Request(Request::Query(filter))),
        )
        .await?;
        expect!(self, Response::Entries(list) => list)
    }
}

impl<T: Transport> LogApi for T {}
