//! A conduit under tokio: it goes in an `AsyncFd`, and a `try_` call is made again
//! each time the socket is ready.

use std::os::fd::OwnedFd;

use conduits::{Conduit, Error, Message};
use tokio::io::unix::AsyncFd;

/// The next message on `conduit`, with its descriptors. Cancel-safe: a datagram
/// comes whole or not at all.
pub(crate) async fn recv<S: Message, R: Message>(conduit: &AsyncFd<Conduit<S, R>>) -> Result<(R, Vec<OwnedFd>), Error> {
    loop {
        let mut ready = conduit.readable().await?;
        match ready.get_inner().try_recv()? {
            Some(received) => return Ok(received),
            None => ready.clear_ready(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use companion::{Report, SystemEnd};
    use std::{future::poll_fn, task::Poll, time::Duration};
    use tokio::{io::Interest, time::sleep};

    /// A receive dropped after the message it waited for arrived leaves it for the
    /// next.
    #[tokio::test]
    async fn a_dropped_receive_takes_nothing() {
        let (ours, theirs) = SystemEnd::pair().unwrap();
        let ours = AsyncFd::with_interest(ours, Interest::READABLE).unwrap();
        let mut receive = Box::pin(recv(&ours));
        assert!(poll_fn(|cx| Poll::Ready(receive.as_mut().poll(cx))).await.is_pending());
        theirs.send(&Report::Up, &[]).unwrap();
        // The runtime sees the socket readable, and wakes the receive.
        sleep(Duration::from_millis(10)).await;
        drop(receive);
        assert_eq!(recv(&ours).await.unwrap().0, Report::Up);
        drop(theirs);
        assert!(matches!(recv(&ours).await, Err(Error::Closed)));
    }
}
