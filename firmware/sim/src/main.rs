//! The companion's app on the host, on a fake board: `sim <socket>` connects to a Unix
//! socket and runs the link over it, as the board runs it over its USB port. The
//! socket is meant to be a QEMU serial port (`-chardev socket,server=on,path=...`)
//! of the machine that runs the daemon. It logs to stderr and exits when the socket
//! closes.

use app::{Clock, Link, session_id};
use embedded_io_async::{ErrorType, Read, Write};
use std::{
    env,
    fs::File,
    io::{self, Read as _},
    process::ExitCode,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::UnixStream,
    time::{Instant, sleep, sleep_until},
};

/// No image: what the sim sends in place of an image's hash.
const IDENTITY: [u8; 32] = *b"qdos companion sim, not an image";

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<_> = env::args().collect();
    let [_, path] = &args[..] else {
        eprintln!("usage: sim <socket>");
        return ExitCode::FAILURE;
    };
    match run(path).await {
        Ok(()) => {
            eprintln!("sim: the socket closed");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("sim: {path}: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(path: &str) -> io::Result<()> {
    let (rx, tx) = UnixStream::connect(path).await?.into_split();
    let mut urandom = File::open("/dev/urandom")?;
    let id = session_id(|| {
        let mut word = [0; 4];
        urandom.read_exact(&mut word).expect("/dev/urandom reads");
        u32::from_ne_bytes(word)
    });
    eprintln!("sim: session {id:#010x}");
    let (link, clock) = (Link::new(id, IDENTITY), Tokio(Instant::now()));
    tokio::select! {
        ended = link.run(Io(rx), Io(tx), &clock) => ended,
        never = log_changes(&link, &clock) => match never {},
    }
}

/// Says when the link goes up or down, as the board does.
async fn log_changes(link: &Link, clock: &Tokio) -> std::convert::Infallible {
    let mut up = false;
    loop {
        sleep(Duration::from_millis(50)).await;
        if link.is_up(clock.now()) != up {
            up = !up;
            eprintln!("sim: link {}", if up { "up" } else { "down" });
        }
    }
}

/// Time since the sim started.
struct Tokio(Instant);

impl Clock for Tokio {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }

    async fn sleep_until(&self, at: Duration) {
        sleep_until(self.0 + at).await
    }
}

/// A tokio stream as the app's.
struct Io<T>(T);

impl<T> ErrorType for Io<T> {
    type Error = io::Error;
}

impl<T: AsyncRead + Unpin> Read for Io<T> {
    async fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf).await
    }
}

impl<T: AsyncWrite + Unpin> Write for Io<T> {
    async fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf).await
    }

    async fn flush(&mut self) -> io::Result<()> {
        self.0.flush().await
    }
}
