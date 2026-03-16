use std::io;

use futures_core::Stream;

use super::{no_response, unexpected};
use crate::msg::machine::{self, Event, MachineInfo, Request, Response};
use crate::msg::{AipeId, Envelope, Msg};
use crate::transport::Transport;

#[allow(async_fn_in_trait)]
pub trait MachineApi: Transport {
    /// Allocate a linux container for an aipe.
    async fn allocate_machine(&mut self, aipe: AipeId) -> io::Result<MachineInfo> {
        self.publish(
            "machine.allocate",
            Msg::Machine(machine::Msg::Request(Request::Allocate {
                aipe,
                bundle: None,
            })),
        )
        .await?;
        match self.recv().await? {
            Some(Envelope {
                msg: Msg::Machine(machine::Msg::Response(Response::Info(info))),
                ..
            }) => Ok(info),
            Some(ref e) => Err(unexpected(e)),
            None => Err(no_response()),
        }
    }

    /// Release an aipe's machine.
    async fn release_machine(&mut self, aipe: AipeId) -> io::Result<()> {
        self.publish(
            "machine.release",
            Msg::Machine(machine::Msg::Request(Request::Release { aipe })),
        )
        .await?;
        match self.recv().await? {
            Some(Envelope {
                msg: Msg::Machine(machine::Msg::Response(Response::Released)),
                ..
            }) => Ok(()),
            Some(ref e) => Err(unexpected(e)),
            None => Err(no_response()),
        }
    }

    /// Query machine status for an aipe.
    async fn machine_status(&mut self, aipe: AipeId) -> io::Result<MachineInfo> {
        self.publish(
            "machine.status",
            Msg::Machine(machine::Msg::Request(Request::Status { aipe })),
        )
        .await?;
        match self.recv().await? {
            Some(Envelope {
                msg: Msg::Machine(machine::Msg::Response(Response::Info(info))),
                ..
            }) => Ok(info),
            Some(ref e) => Err(unexpected(e)),
            None => Err(no_response()),
        }
    }

    fn machine_events(&mut self) -> impl Stream<Item = io::Result<(String, Event)>> + '_ {
        async_stream::try_stream! {
            self.subscribe("machine.*").await?;
            loop {
                match self.recv().await? {
                    Some(Envelope { topic, msg: Msg::Machine(machine::Msg::Event(event)) }) => {
                        yield (topic, event);
                    }
                    Some(_) => continue,
                    None => break,
                }
            }
        }
    }
}

impl<T: Transport> MachineApi for T {}
