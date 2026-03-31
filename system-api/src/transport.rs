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
        match self.recv().await? {
            Some(ServerMsg::ContextSet(cell)) => Ok(cell),
            Some(ServerMsg::Error(e)) => Err(io::Error::other(e)),
            other => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("expected ContextSet, got {other:?}"),
            )),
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
        match self.recv().await? {
            Some(ServerMsg::Ack) => Ok(()),
            Some(ServerMsg::Error(e)) => Err(io::Error::other(e)),
            Some(other) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("expected Ack, got {other:?}"),
            )),
            None => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "connection closed",
            )),
        }
    }
}

/// Blanket impl: any `Channel<Send=ClientMsg, Recv=ServerMsg>` is a `Transport`.
impl<T: Channel<Send = ClientMsg, Recv = ServerMsg>> Transport for T {}
