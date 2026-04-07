use futures_core::Stream;

use crate::msg::system::{self, Event};
use crate::msg::{Envelope, Msg};
use crate::transport::Transport;

#[allow(async_fn_in_trait)]
pub trait SystemApi: Transport {
    fn system_events(&mut self) -> impl Stream<Item = std::io::Result<(String, Event)>> + '_ {
        async_stream::try_stream! {
            self.subscribe("system/*").await?;
            loop {
                match self.recv_msg().await? {
                    Some(Envelope { topic, msg: Msg::System(system::Msg::Event(event)) }) => {
                        yield (topic, event);
                    }
                    Some(_) => continue,
                    None => break,
                }
            }
        }
    }
}

impl<T: Transport> SystemApi for T {}
