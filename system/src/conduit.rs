//! A conduit under tokio: it goes in an `AsyncFd`, and a `try_` call is made again
//! each time the socket is ready.

use std::os::fd::{BorrowedFd, OwnedFd};

use conduits::{Conduit, Datagram, Error, Message, TrySend};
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

/// Sends `datagram` with `fds` once `conduit` has room for it. Cancel-safe: a
/// datagram goes whole or not at all.
pub(crate) async fn send_datagram<S: Message, R: Message>(
    conduit: &AsyncFd<Conduit<S, R>>,
    datagram: &Datagram<S>,
    fds: &[BorrowedFd<'_>],
) -> Result<(), Error> {
    loop {
        let mut ready = conduit.writable().await?;
        match ready.get_inner().try_send_datagram(datagram, fds)? {
            TrySend::Sent => return Ok(()),
            TrySend::Full => ready.clear_ready(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qdos_system_api::{FromUser, SystemEnd, ToUser};
    use std::{future::poll_fn, task::Poll, time::Duration};
    use tokio::{
        io::Interest,
        time::{sleep, timeout},
    };

    /// A receive dropped after the message it waited for arrived leaves it for the
    /// next.
    #[tokio::test]
    async fn a_dropped_receive_takes_nothing() {
        let (ours, theirs) = SystemEnd::pair().unwrap();
        let ours = AsyncFd::with_interest(ours, Interest::READABLE).unwrap();
        let mut receive = Box::pin(recv(&ours));
        assert!(poll_fn(|cx| Poll::Ready(receive.as_mut().poll(cx))).await.is_pending());
        theirs.send(&FromUser::Ready, &[]).unwrap();
        // The runtime sees the socket readable, and wakes the receive.
        sleep(Duration::from_millis(10)).await;
        drop(receive);
        assert_eq!(recv(&ours).await.unwrap().0, FromUser::Ready);
        drop(theirs);
        assert!(matches!(recv(&ours).await, Err(Error::Closed)));
    }

    /// A send that finds the socket full waits, and goes once the other end has read
    /// what filled it.
    #[tokio::test]
    async fn a_send_waits_for_room() {
        let (ours, theirs) = SystemEnd::pair().unwrap();
        let ours = AsyncFd::new(ours).unwrap();
        let lagged = Datagram::new(&ToUser::Lagged).unwrap();
        // The first send has the runtime see the socket writable: a send started then
        // tries at once, and finds the socket full.
        send_datagram(&ours, &lagged, &[]).await.unwrap();
        let mut queued = 1;
        while ours.get_ref().try_send_datagram(&lagged, &[]).unwrap() == TrySend::Sent {
            queued += 1;
        }
        let mut send = Box::pin(send_datagram(&ours, &lagged, &[]));
        assert!(poll_fn(|cx| Poll::Ready(send.as_mut().poll(cx))).await.is_pending());
        for _ in 0..queued {
            assert!(matches!(theirs.try_recv().unwrap(), Some((ToUser::Lagged, _))));
        }
        timeout(Duration::from_secs(1), send).await.unwrap().unwrap();
        assert!(matches!(theirs.try_recv().unwrap(), Some((ToUser::Lagged, _))));
        assert!(matches!(theirs.try_recv(), Ok(None)));
    }
}
