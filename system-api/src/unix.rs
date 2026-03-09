use std::io;

use tokio::net::UnixStream;

use crate::frame;
use crate::msg::{ClientMsg, ServerMsg};
use crate::transport::Transport;

pub struct UnixTransport {
    reader: tokio::io::ReadHalf<UnixStream>,
    writer: tokio::io::WriteHalf<UnixStream>,
}

impl UnixTransport {
    pub async fn connect_default() -> io::Result<Self> {
        Self::connect(crate::SOCKET_PATH).await
    }

    pub async fn connect(path: &str) -> io::Result<Self> {
        let stream = UnixStream::connect(path).await?;
        Ok(Self::from_stream(stream))
    }

    pub fn from_stream(stream: UnixStream) -> Self {
        let (reader, writer) = tokio::io::split(stream);
        Self { reader, writer }
    }
}

impl Transport for UnixTransport {
    async fn send_raw(&mut self, msg: &ClientMsg) -> io::Result<()> {
        frame::write(&mut self.writer, msg).await
    }

    async fn recv_raw(&mut self) -> io::Result<Option<ServerMsg>> {
        frame::read::<_, ServerMsg>(&mut self.reader).await
    }
}
