use std::io;

use crate::msg::system::Event;
use crate::msg::Envelope;
use crate::transport::Transport;

#[allow(async_fn_in_trait)]
pub trait SystemApi: Transport {
    async fn subscribe_system(&mut self) -> io::Result<()> {
        self.subscribe("system.*").await
    }

    async fn unsubscribe_system(&mut self) -> io::Result<()> {
        self.unsubscribe("system.*").await
    }

    async fn recv_system_event(&mut self) -> io::Result<Option<(String, Event)>> {
        match self.recv().await? {
            Some(Envelope {
                topic,
                msg: crate::msg::Msg::System(event),
            }) => Ok(Some((topic, event))),
            Some(_) => Ok(None),
            None => Ok(None),
        }
    }
}

impl<T: Transport> SystemApi for T {}
