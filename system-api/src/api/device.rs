use std::io;

use crate::msg::device::Event;
use crate::msg::Envelope;
use crate::transport::Transport;

#[allow(async_fn_in_trait)]
pub trait DeviceApi: Transport {
    async fn subscribe_devices(&mut self) -> io::Result<()> {
        self.subscribe("device.*").await
    }

    async fn unsubscribe_devices(&mut self) -> io::Result<()> {
        self.unsubscribe("device.*").await
    }

    async fn recv_device_event(&mut self) -> io::Result<Option<(String, Event)>> {
        match self.recv().await? {
            Some(Envelope {
                topic,
                msg: crate::msg::Msg::Device(event),
            }) => Ok(Some((topic, event))),
            Some(_) => Ok(None),
            None => Ok(None),
        }
    }
}

impl<T: Transport> DeviceApi for T {}
