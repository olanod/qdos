//! Conduits under tokio: a conduit goes in an `AsyncFd`, and a `try_` call is made
//! again each time the socket is ready. Each function is cancel-safe: a datagram
//! goes or comes whole or not at all, and one taken is returned in the same poll.

use std::os::fd::{BorrowedFd, OwnedFd};

use ::tokio::io::unix::AsyncFd;

use crate::{Conduit, Datagram, Error, Message, TrySend};

/// The next message on `conduit`, with its descriptors.
pub async fn recv<S: Message, R: Message>(conduit: &AsyncFd<Conduit<S, R>>) -> Result<(R, Vec<OwnedFd>), Error> {
    loop {
        let mut ready = conduit.readable().await?;
        match ready.get_inner().try_recv()? {
            Some(received) => return Ok(received),
            None => ready.clear_ready(),
        }
    }
}

/// Sends `msg` with `fds` once `conduit` has room for it.
pub async fn send<S: Message, R: Message>(
    conduit: &AsyncFd<Conduit<S, R>>,
    msg: &S,
    fds: &[BorrowedFd<'_>],
) -> Result<(), Error> {
    send_datagram(conduit, &Datagram::new(msg)?, fds).await
}

/// Sends `datagram` with `fds` once `conduit` has room for it.
pub async fn send_datagram<S: Message, R: Message>(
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
    use ::tokio::{
        io::Interest,
        time::{sleep, timeout},
    };
    use serde::{Deserialize, Serialize};
    use std::{future::poll_fn, pin::Pin, task::Poll, time::Duration};

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Note(u8);

    impl Message for Note {
        const MAX_LEN: usize = 1;
    }

    /// `future` polled once.
    async fn poll_once<F: Future>(mut future: Pin<&mut F>) -> Poll<F::Output> {
        poll_fn(|cx| Poll::Ready(future.as_mut().poll(cx))).await
    }

    /// A receive woken by a message returns it in that poll, so a drop never comes
    /// between the take and the return; one dropped while it waits takes nothing.
    #[::tokio::test]
    async fn a_dropped_receive_takes_nothing() {
        let (ours, theirs) = Conduit::<Note, Note>::pair().unwrap();
        let ours = AsyncFd::with_interest(ours, Interest::READABLE).unwrap();
        let mut receive = Box::pin(recv(&ours));
        assert!(poll_once(receive.as_mut()).await.is_pending());
        theirs.send(&Note(1), &[]).unwrap();
        // The runtime sees the socket readable.
        sleep(Duration::from_millis(10)).await;
        assert!(matches!(poll_once(receive.as_mut()).await, Poll::Ready(Ok((Note(1), _)))));
        let mut receive = Box::pin(recv(&ours));
        assert!(poll_once(receive.as_mut()).await.is_pending());
        drop(receive);
        theirs.send(&Note(2), &[]).unwrap();
        assert_eq!(timeout(Duration::from_secs(1), recv(&ours)).await.unwrap().unwrap().0, Note(2));
        drop(theirs);
        assert!(matches!(recv(&ours).await, Err(Error::Closed)));
    }

    /// A send that finds the socket full waits, and goes once the other end has read
    /// what filled it.
    #[::tokio::test]
    async fn a_send_waits_for_room() {
        let (ours, theirs) = Conduit::<Note, Note>::pair().unwrap();
        let ours = AsyncFd::new(ours).unwrap();
        let note = Datagram::new(&Note(0)).unwrap();
        // The first send has the runtime see the socket writable: a send started then
        // tries at once, and finds the socket full.
        send_datagram(&ours, &note, &[]).await.unwrap();
        let mut queued = 1;
        while ours.get_ref().try_send_datagram(&note, &[]).unwrap() == TrySend::Sent {
            queued += 1;
        }
        let mut sending = Box::pin(send(&ours, &Note(1), &[]));
        assert!(poll_once(sending.as_mut()).await.is_pending());
        for _ in 0..queued {
            assert!(matches!(theirs.try_recv().unwrap(), Some((Note(0), _))));
        }
        timeout(Duration::from_secs(1), sending).await.unwrap().unwrap();
        assert!(matches!(theirs.try_recv().unwrap(), Some((Note(1), _))));
        assert!(matches!(theirs.try_recv(), Ok(None)));
    }
}
