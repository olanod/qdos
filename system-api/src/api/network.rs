use std::io;

use futures_core::Stream;

use super::no_response;
use crate::msg::network::{self, Event, Request, Response};
use crate::msg::{Envelope, Msg};
use crate::transport::Transport;

#[allow(async_fn_in_trait)]
pub trait NetworkApi: Transport {
    fn network_events(&mut self) -> impl Stream<Item = io::Result<(String, Event)>> + '_ {
        async_stream::try_stream! {
            self.subscribe("network/*").await?;
            loop {
                match self.recv_msg().await? {
                    Some(Envelope { topic, msg: Msg::Network(network::Msg::Event(event)) }) => yield (topic, event),
                    Some(_) => continue,
                    None => break,
                }
            }
        }
    }

    async fn list_interfaces(&mut self) -> io::Result<Vec<network::InterfaceInfo>> {
        self.publish(
            "network/request",
            Msg::Network(network::Msg::Request(Request::ListInterfaces)),
        )
        .await?;
        loop {
            match self.recv_msg().await? {
                Some(Envelope {
                    msg: Msg::Network(network::Msg::Response(Response::Interfaces(list))),
                    ..
                }) => break Ok(list),
                Some(_) => continue,
                None => break Err(no_response()),
            }
        }
    }

    async fn list_connections(&mut self) -> io::Result<Vec<network::ConnectionInfo>> {
        self.publish(
            "network/request",
            Msg::Network(network::Msg::Request(Request::ListConnections)),
        )
        .await?;
        loop {
            match self.recv_msg().await? {
                Some(Envelope {
                    msg: Msg::Network(network::Msg::Response(Response::Connections(list))),
                    ..
                }) => break Ok(list),
                Some(_) => continue,
                None => break Err(no_response()),
            }
        }
    }

    async fn connect_wired(&mut self, interface: &str) -> io::Result<()> {
        self.publish(
            "network/request",
            Msg::Network(network::Msg::Request(Request::ConnectWired {
                interface: interface.into(),
            })),
        )
        .await?;
        loop {
            match self.recv_msg().await? {
                Some(Envelope {
                    msg: Msg::Network(network::Msg::Response(Response::Ok)),
                    ..
                }) => break Ok(()),
                Some(Envelope {
                    msg: Msg::Network(network::Msg::Response(Response::Error(e))),
                    ..
                }) => break Err(io::Error::other(e)),
                Some(_) => continue,
                None => break Err(no_response()),
            }
        }
    }

    async fn connect_wifi(
        &mut self,
        interface: &str,
        ssid: &str,
        passphrase: &str,
    ) -> io::Result<()> {
        self.publish(
            "network/request",
            Msg::Network(network::Msg::Request(Request::ConnectWifi {
                interface: interface.into(),
                ssid: ssid.into(),
                passphrase: passphrase.into(),
            })),
        )
        .await?;
        loop {
            match self.recv_msg().await? {
                Some(Envelope {
                    msg: Msg::Network(network::Msg::Response(Response::Ok)),
                    ..
                }) => break Ok(()),
                Some(Envelope {
                    msg: Msg::Network(network::Msg::Response(Response::Error(e))),
                    ..
                }) => break Err(io::Error::other(e)),
                Some(_) => continue,
                None => break Err(no_response()),
            }
        }
    }

    async fn disconnect_interface(&mut self, interface: &str) -> io::Result<()> {
        self.publish(
            "network/request",
            Msg::Network(network::Msg::Request(Request::Disconnect {
                interface: interface.into(),
            })),
        )
        .await?;
        loop {
            match self.recv_msg().await? {
                Some(Envelope {
                    msg: Msg::Network(network::Msg::Response(Response::Ok)),
                    ..
                }) => break Ok(()),
                Some(Envelope {
                    msg: Msg::Network(network::Msg::Response(Response::Error(e))),
                    ..
                }) => break Err(io::Error::other(e)),
                Some(_) => continue,
                None => break Err(no_response()),
            }
        }
    }
}

impl<T: Transport> NetworkApi for T {}
