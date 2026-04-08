use std::io;

use conduits::Channel;

use crate::msg::{ClientMsg, Envelope, H3Cell, Msg, ServerMsg};

/// qdos IPC protocol over a [`Channel`].
///
/// All higher-level methods have default implementations that delegate
/// to [`Channel::send`] and [`Channel::recv`].
#[allow(async_fn_in_trait)]
pub trait Transport: Channel<Send = ClientMsg, Recv = ServerMsg> {
    async fn subscribe(&mut self, pattern: &str) -> io::Result<()> {
        self.send(&ClientMsg::Subscribe {
            pattern: pattern.into(),
        })
        .await?;
        self.expect_ack().await
    }

    async fn unsubscribe(&mut self, pattern: &str) -> io::Result<()> {
        self.send(&ClientMsg::Unsubscribe {
            pattern: pattern.into(),
        })
        .await?;
        self.expect_ack().await
    }

    async fn publish(&mut self, topic: &str, msg: Msg) -> io::Result<()> {
        self.send(&ClientMsg::Publish(Envelope::new(topic, msg)))
            .await
    }

    async fn set_context(&mut self, space: H3Cell) -> io::Result<H3Cell> {
        self.send(&ClientMsg::SetContext { space }).await?;
        // Drain broker deliveries that arrive before ContextSet — the daemon's
        // client proxy mailbox can interleave them.
        loop {
            match self.recv().await? {
                Some(ServerMsg::ContextSet(cell)) => return Ok(cell),
                Some(ServerMsg::Error(e)) => return Err(io::Error::other(e)),
                Some(ServerMsg::Delivery(_)) | Some(ServerMsg::Ack) => continue,
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "connection closed while awaiting ContextSet",
                    ));
                }
            }
        }
    }

    async fn recv_msg(&mut self) -> io::Result<Option<Envelope>> {
        match self.recv().await? {
            Some(ServerMsg::Delivery(envelope)) => Ok(Some(envelope)),
            Some(ServerMsg::Error(e)) => Err(io::Error::other(e)),
            Some(ServerMsg::Ack) | Some(ServerMsg::ContextSet(_)) | None => Ok(None),
        }
    }

    async fn expect_ack(&mut self) -> io::Result<()> {
        // Drain broker deliveries that may interleave with the Ack for a
        // Subscribe/Unsubscribe. The daemon's client proxy dispatches
        // subscribe confirmations and broker deliveries through the same
        // actor mailbox, so either can arrive first.
        loop {
            match self.recv().await? {
                Some(ServerMsg::Ack) => return Ok(()),
                Some(ServerMsg::Error(e)) => return Err(io::Error::other(e)),
                Some(ServerMsg::Delivery(_)) | Some(ServerMsg::ContextSet(_)) => continue,
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "connection closed while awaiting Ack",
                    ));
                }
            }
        }
    }
}

/// Blanket impl: any `Channel<Send=ClientMsg, Recv=ServerMsg>` is a `Transport`.
impl<T: Channel<Send = ClientMsg, Recv = ServerMsg>> Transport for T {}
