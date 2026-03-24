use std::io;

use crate::msg::{ClientMsg, Envelope, H3Cell, Msg, ServerMsg};

#[allow(async_fn_in_trait)]
pub trait Transport {
    /// Send a raw client message. Backends must implement this.
    async fn send_raw(&mut self, msg: &ClientMsg) -> io::Result<()>;

    /// Receive a raw server message. Backends must implement this.
    async fn recv_raw(&mut self) -> io::Result<Option<ServerMsg>>;

    async fn subscribe(&mut self, pattern: &str) -> io::Result<()> {
        self.send_raw(&ClientMsg::Subscribe {
            pattern: pattern.into(),
        })
        .await?;
        self.expect_ack().await
    }

    async fn unsubscribe(&mut self, pattern: &str) -> io::Result<()> {
        self.send_raw(&ClientMsg::Unsubscribe {
            pattern: pattern.into(),
        })
        .await?;
        self.expect_ack().await
    }

    async fn publish(&mut self, topic: &str, msg: Msg) -> io::Result<()> {
        self.send_raw(&ClientMsg::Publish(Envelope::new(topic, msg)))
            .await
    }

    async fn set_context(&mut self, space: H3Cell) -> io::Result<H3Cell> {
        self.send_raw(&ClientMsg::SetContext { space }).await?;
        match self.recv_raw().await? {
            Some(ServerMsg::ContextSet(cell)) => Ok(cell),
            Some(ServerMsg::Error(e)) => Err(io::Error::other(e)),
            other => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("expected ContextSet, got {other:?}"),
            )),
        }
    }

    async fn recv(&mut self) -> io::Result<Option<Envelope>> {
        match self.recv_raw().await? {
            Some(ServerMsg::Delivery(envelope)) => Ok(Some(envelope)),
            Some(ServerMsg::Error(e)) => Err(io::Error::other(e)),
            Some(ServerMsg::Ack) | Some(ServerMsg::ContextSet(_)) | None => Ok(None),
        }
    }

    async fn expect_ack(&mut self) -> io::Result<()> {
        match self.recv_raw().await? {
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
