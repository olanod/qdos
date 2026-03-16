use futures_core::Stream;

use crate::msg::{Envelope, Msg, storage};
use crate::transport::Transport;

#[allow(async_fn_in_trait)]
pub trait StorageApi: Transport {
    fn storage_events(
        &mut self,
    ) -> impl Stream<Item = std::io::Result<(String, storage::Event)>> + '_ {
        async_stream::try_stream! {
            self.subscribe("storage.*").await?;
            loop {
                match self.recv().await? {
                    Some(Envelope { topic, msg: Msg::Storage(storage::Msg::Event(event)) }) => yield (topic, event),
                    Some(_) => continue,
                    None => break,
                }
            }
        }
    }
}

impl<T: Transport> StorageApi for T {}
