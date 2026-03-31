use futures_core::Stream;

use crate::msg::device::Event;
use crate::msg::{Envelope, Msg};
use crate::transport::Transport;

#[allow(async_fn_in_trait)]
pub trait DeviceApi: Transport {
    fn device_events(&mut self) -> impl Stream<Item = std::io::Result<(String, Event)>> + '_ {
        async_stream::try_stream! {
            self.subscribe("device/*").await?;
            loop {
                match self.recv_msg().await? {
                    Some(Envelope { topic, msg: Msg::Device(event) }) => yield (topic, event),
                    Some(_) => continue,
                    None => break,
                }
            }
        }
    }
}

impl<T: Transport> DeviceApi for T {}
