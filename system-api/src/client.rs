use std::io;

use tokio::net::UnixStream;

use crate::msg::{ClientMsg, Msg, ServerMsg};
use crate::{Envelope, frame};

pub struct SystemClient {
    reader: tokio::io::ReadHalf<UnixStream>,
    writer: tokio::io::WriteHalf<UnixStream>,
}

#[derive(Debug, Clone)]
pub struct Delivery {
    pub topic: String,
    pub msg: Msg,
}

impl SystemClient {
    pub async fn connect_default() -> io::Result<Self> {
        Self::connect(crate::SOCKET_PATH).await
    }

    pub async fn connect(path: &str) -> io::Result<Self> {
        let stream = UnixStream::connect(path).await?;
        let (reader, writer) = tokio::io::split(stream);
        Ok(Self { reader, writer })
    }

    pub fn from_stream(stream: UnixStream) -> Self {
        let (reader, writer) = tokio::io::split(stream);
        Self { reader, writer }
    }

    pub async fn subscribe(&mut self, pattern: &str) -> io::Result<()> {
        self.send_raw(&ClientMsg::Subscribe {
            pattern: pattern.into(),
        })
        .await?;
        self.expect_ack().await
    }

    pub async fn unsubscribe(&mut self, pattern: &str) -> io::Result<()> {
        self.send_raw(&ClientMsg::Unsubscribe {
            pattern: pattern.into(),
        })
        .await?;
        self.expect_ack().await
    }

    pub async fn publish(
        &mut self,
        topic: impl Into<String>,
        msg: impl Into<Msg>,
    ) -> io::Result<()> {
        self.send_raw(&ClientMsg::Publish(Envelope::new(topic, msg.into())))
            .await
    }

    pub async fn recv(&mut self) -> io::Result<Option<Envelope>> {
        match frame::read::<_, ServerMsg>(&mut self.reader).await? {
            Some(ServerMsg::Delivery(envelope)) => Ok(Some(envelope)),
            Some(ServerMsg::Error(e)) => Err(io::Error::new(io::ErrorKind::Other, e)),
            Some(ServerMsg::Ack) | None => Ok(None),
        }
    }

    pub async fn send_raw(&mut self, msg: &ClientMsg) -> io::Result<()> {
        frame::write(&mut self.writer, msg).await
    }

    pub async fn recv_raw(&mut self) -> io::Result<Option<ServerMsg>> {
        frame::read::<_, ServerMsg>(&mut self.reader).await
    }

    async fn expect_ack(&mut self) -> io::Result<()> {
        match frame::read::<_, ServerMsg>(&mut self.reader).await? {
            Some(ServerMsg::Ack) => Ok(()),
            Some(ServerMsg::Error(e)) => Err(io::Error::new(io::ErrorKind::Other, e)),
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
