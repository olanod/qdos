//! The client under tokio: [`System`] is an app's connection, driven this way.

use std::{
    os::fd::OwnedFd,
    sync::atomic::{AtomicU32, Ordering},
};

use ::tokio::io::unix::AsyncFd;
use conduits::tokio::{recv, send};

use crate::{
    AppEnd, Error, FromUser, Request, Update,
    client::{HELLO, connection, hello, update},
};

/// An app's connection to the system, as [`crate::System`] is, but each wait is an
/// `.await`. All but `connect` are cancel-safe: a message goes or comes whole, or
/// not at all, and a request cancelled before it went gets no reply.
///
/// ```no_run
/// use std::os::fd::{FromRawFd, OwnedFd};
///
/// use qdos::{Update, conduits::{self, Conduit}, tokio::System};
/// use tokio::io::unix::AsyncFd;
/// # #[derive(serde::Serialize, serde::Deserialize)]
/// # struct Greeting(String);
/// # impl qdos::conduits::Message for Greeting {
/// #     const MAX_LEN: usize = 64;
/// # }
///
/// # async fn app() -> Result<(), Box<dyn std::error::Error>> {
/// // SAFETY: the system starts each app with its connection at CONNECTION_FD.
/// let sys = System::connect(unsafe { OwnedFd::from_raw_fd(qdos::CONNECTION_FD) }).await?;
/// sys.ready().await?;
/// loop {
///     match sys.next().await? {
///         Update::Conduit { app, socket } => {
///             // The two apps' own messages.
///             let conduit = AsyncFd::new(Conduit::<Greeting, Greeting>::try_from(socket)?)?;
///             conduits::tokio::send(&conduit, &Greeting("ui".into()), &[]).await?;
///             let (Greeting(name), _) = conduits::tokio::recv(&conduit).await?;
///             println!("{app} says it is {name}");
///         }
///         update => println!("{update:?}"),
///     }
/// }
/// # }
/// ```
#[derive(Debug)]
pub struct System {
    conduit: AsyncFd<AppEnd>,
    /// The next request's id.
    ids: AtomicU32,
}

impl System {
    /// As [`crate::System::connect`]. Cancelled, it closes the connection.
    pub async fn connect(fd: OwnedFd) -> Result<Self, Error> {
        let sys = System { conduit: AsyncFd::new(connection(fd)?)?, ids: AtomicU32::new(0) };
        send(&sys.conduit, &HELLO, &[]).await?;
        hello(recv(&sys.conduit).await?)?;
        Ok(sys)
    }

    /// The next update, once one comes.
    pub async fn next(&self) -> Result<Update, Error> {
        update(recv(&self.conduit).await?)
    }

    /// As [`crate::System::ready`].
    pub async fn ready(&self) -> Result<(), Error> {
        Ok(send(&self.conduit, &FromUser::Ready, &[]).await?)
    }

    /// As [`crate::System::request`].
    pub async fn request(&self, request: Request) -> Result<u32, Error> {
        let id = self.ids.fetch_add(1, Ordering::Relaxed);
        send(&self.conduit, &FromUser::Request { id, request }, &[]).await?;
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Reply, SystemEnd, ToUser, VERSION};
    use ::tokio::time::{sleep, timeout};
    use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
    use std::{future::poll_fn, pin::Pin, task::Poll, time::Duration};

    /// An app's end, and the system's.
    fn pair() -> (OwnedFd, SystemEnd) {
        let (app, sys) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        (app, SystemEnd::try_from(sys).unwrap())
    }

    /// `future` polled once.
    async fn poll_once<F: Future>(mut future: Pin<&mut F>) -> Poll<F::Output> {
        poll_fn(|cx| Poll::Ready(future.as_mut().poll(cx))).await
    }

    /// The app's Hello is out before it waits for the system's.
    #[::tokio::test]
    async fn the_app_says_hello_first() {
        let (app, sys) = pair();
        let mut connect = Box::pin(System::connect(app));
        assert!(poll_once(connect.as_mut()).await.is_pending());
        // The runtime sees the socket writable.
        sleep(Duration::from_millis(10)).await;
        assert!(poll_once(connect.as_mut()).await.is_pending());
        assert!(matches!(sys.try_recv().unwrap(), Some((HELLO, _))));
        sys.send(&ToUser::Hello { version: VERSION }, &[]).unwrap();
        timeout(Duration::from_secs(1), connect).await.unwrap().unwrap();
    }

    /// A `next` woken by a message returns it in that poll, so a drop never comes
    /// between the take and the return; one dropped while it waits takes nothing.
    #[::tokio::test]
    async fn a_dropped_next_takes_nothing() {
        let (app, sys) = pair();
        sys.send(&ToUser::Hello { version: VERSION }, &[]).unwrap();
        let app = System::connect(app).await.unwrap();
        let mut next = Box::pin(app.next());
        assert!(poll_once(next.as_mut()).await.is_pending());
        sys.send(&ToUser::Lagged, &[]).unwrap();
        // The runtime sees the socket readable.
        sleep(Duration::from_millis(10)).await;
        assert!(matches!(poll_once(next.as_mut()).await, Poll::Ready(Ok(Update::Lagged))));
        let mut next = Box::pin(app.next());
        assert!(poll_once(next.as_mut()).await.is_pending());
        drop(next);
        sys.send(&ToUser::Reply { id: 0, reply: Reply::Ok }, &[]).unwrap();
        let next = timeout(Duration::from_secs(1), app.next()).await.unwrap();
        assert!(matches!(next, Ok(Update::Reply { id: 0, reply: Reply::Ok })));
    }
}
