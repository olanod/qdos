use futures_core::Stream;

use crate::msg::input::{self, Event};
use crate::msg::{Envelope, Msg};
use crate::transport::Transport;

#[allow(async_fn_in_trait)]
pub trait InputApi: Transport {
    /// Subscribe to all input events (`input/*`) from the system daemon.
    fn input_events(&mut self) -> impl Stream<Item = std::io::Result<(String, Event)>> + '_ {
        async_stream::try_stream! {
            self.subscribe("input/*").await?;
            loop {
                match self.recv_msg().await? {
                    Some(Envelope { topic, msg: Msg::Input(input::Msg::Event(event)) }) => {
                        yield (topic, event);
                    }
                    Some(_) => continue,
                    None => break,
                }
            }
        }
    }
}

impl<T: Transport> InputApi for T {}
