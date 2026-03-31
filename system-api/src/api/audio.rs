use std::io;

use futures_core::Stream;

use super::no_response;
use crate::msg::audio::{self, Event, Request, Response};
use crate::msg::{Envelope, Msg};
use crate::transport::Transport;

#[allow(async_fn_in_trait)]
pub trait AudioApi: Transport {
    fn audio_events(&mut self) -> impl Stream<Item = io::Result<(String, Event)>> + '_ {
        async_stream::try_stream! {
            self.subscribe("audio/*").await?;
            loop {
                match self.recv_msg().await? {
                    Some(Envelope { topic, msg: Msg::Audio(audio::Msg::Event(event)) }) => yield (topic, event),
                    Some(_) => continue,
                    None => break,
                }
            }
        }
    }

    async fn list_cards(&mut self) -> io::Result<Vec<audio::CardInfo>> {
        self.publish(
            "audio/request",
            Msg::Audio(audio::Msg::Request(Request::ListCards)),
        )
        .await?;
        loop {
            match self.recv_msg().await? {
                Some(Envelope {
                    msg: Msg::Audio(audio::Msg::Response(Response::Cards(list))),
                    ..
                }) => break Ok(list),
                Some(_) => continue,
                None => break Err(no_response()),
            }
        }
    }

    async fn list_captures(&mut self, card: u32) -> io::Result<Vec<audio::CaptureDevice>> {
        self.publish(
            "audio/request",
            Msg::Audio(audio::Msg::Request(Request::ListCaptures { card })),
        )
        .await?;
        loop {
            match self.recv_msg().await? {
                Some(Envelope {
                    msg: Msg::Audio(audio::Msg::Response(Response::Captures(list))),
                    ..
                }) => break Ok(list),
                Some(_) => continue,
                None => break Err(no_response()),
            }
        }
    }

    async fn list_playbacks(&mut self, card: u32) -> io::Result<Vec<audio::PlaybackDevice>> {
        self.publish(
            "audio/request",
            Msg::Audio(audio::Msg::Request(Request::ListPlaybacks { card })),
        )
        .await?;
        loop {
            match self.recv_msg().await? {
                Some(Envelope {
                    msg: Msg::Audio(audio::Msg::Response(Response::Playbacks(list))),
                    ..
                }) => break Ok(list),
                Some(_) => continue,
                None => break Err(no_response()),
            }
        }
    }
}

impl<T: Transport> AudioApi for T {}
