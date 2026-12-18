//! The app's side of a view: S4's server.

use std::{
    ops::ControlFlow,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    time::{Duration, Instant},
};

use s4_protocol::{
    Capabilities, ClientHello, EncodeError, Grants, Identifier, Message, Observe, Peer, Phase, ServerHello,
};
use s4_rui::{App, DocumentSession, DocumentTurn, Runtime, ViewContext};

use crate::{Error, LIMITS, Link};

/// The app's identity in S4, which only remembered grants use: the shell grants
/// none, and names a panel by its conduit's app.
const APPLICATION: &str = "qdos.app";

/// An app's view, served over one conduit at a time, a turn at a time, for a poll
/// loop to drive through its descriptor and [`Server::timeout`].
///
/// The view is made to [`LIMITS`], which the shell's hello must allow. A turn waits
/// while the shell's socket is full: the shell reads every view at each frame it
/// draws.
pub struct Server {
    session: DocumentSession,
    /// The sessions so far, which number them.
    sessions: u64,
    link: Link,
    /// When the app's next timer is due.
    wake: Option<Instant>,
}

impl Server {
    /// `app`'s view, to be served over the conduit `socket` once the shell says
    /// hello.
    pub fn new<A: App + Send>(socket: OwnedFd, app: A) -> Result<Self, Error> {
        Ok(Server {
            session: DocumentSession::new(Box::new(Runtime::new(app)), LIMITS),
            sessions: 0,
            link: Link::new(socket, Peer::Server)?,
            wake: None,
        })
    }

    /// Serves the view over the conduit `socket` in place of the last, in a new
    /// session, which waits for the shell's hello. The app's state stays.
    pub fn reconnect(&mut self, socket: OwnedFd) -> Result<(), Error> {
        self.link = Link::new(socket, Peer::Server)?;
        Ok(())
    }

    /// How long until the app's next timer is due, while the shell sees the view.
    pub fn timeout(&self) -> Option<Duration> {
        let wake = self.wake.filter(|_| self.link.state.phase() == Phase::Active)?;
        Some(wake.saturating_duration_since(Instant::now()))
    }

    /// Runs the app's timers if they are due, or else takes the next message from
    /// the shell if one is there, and sends what the app makes of it: breaks once
    /// the app exits. A turn takes one message, so S4 checks each event against
    /// all that the app sent for those before it.
    ///
    /// A stale event is dropped and acknowledged with a patch. A press or a
    /// selection is stale once a patch changes what its node means or removes it,
    /// or adds or removes a child of any node above it; typed text, a toggle or
    /// focus only once a patch changes what its node means or removes it. S4 knows
    /// an unkeyed item by its place alone, so after an item before it goes, typed
    /// text or a toggle can still reach the item that took its id, and a removal
    /// with an addition under the same parent, or a move, goes unseen: apps key the
    /// items of a collection that changes, and give children that change often a
    /// container of their own.
    ///
    /// Fails with [`Error::Closed`] once the shell closes the conduit, which ends
    /// only this session. Any other error ends the view, such as a fatal error
    /// from the shell, or a document over its limits, which the shell is told of.
    pub fn turn(&mut self) -> Result<ControlFlow<()>, Error> {
        let turn = if self.timeout() == Some(Duration::ZERO) {
            self.wake = None;
            self.session.tick().map_err(Error::Session).and_then(|turn| self.finish(turn))
        } else {
            match self.link.try_recv() {
                Ok(Some((message, Observe::Apply))) => self.answer(message),
                Ok(Some((Message::Event(event), Observe::DropStale))) => {
                    self.session.acknowledge(event.sequence).map_err(Error::Session).and_then(|turn| self.finish(turn))
                }
                Ok(Some(_) | None) => Ok(ControlFlow::Continue(())),
                Err(e) => Err(e),
            }
        };
        turn.map_err(|e| self.link.end(e))
    }

    fn answer(&mut self, message: Message) -> Result<ControlFlow<()>, Error> {
        let turn = match message {
            Message::ClientHello(hello) => self.hello(&hello)?,
            Message::Event(event) => self.session.event(event).map_err(Error::Session)?,
            Message::Error(e) if e.fatal => return Err(Error::Failed(e)),
            Message::Goodbye { .. } => return Err(Error::Closed),
            _ => return Ok(ControlFlow::Continue(())),
        };
        self.finish(turn)
    }

    /// Answers the shell's `hello` with [`LIMITS`] and no capability or grant;
    /// then the app starts, or, in a later session, goes on as it was. Either way
    /// the turn holds the whole document.
    fn hello(&mut self, hello: &ClientHello) -> Result<DocumentTurn, Error> {
        self.sessions += 1;
        let application =
            Identifier::new(APPLICATION).map_err(|_| Error::Encode(EncodeError::Invalid("application")))?;
        let reply = Message::ServerHello(ServerHello {
            application,
            session: self.sessions,
            resumed: false,
            limits: LIMITS,
            capabilities: Capabilities::default(),
            grants: Grants::default(),
        });
        let frame = self.link.frame(&reply)?;
        self.link.frames.send(&frame)?;
        self.session.set_view_context(ViewContext::new(hello.viewport.columns, hello.viewport.rows));
        let turn = match self.session.document() {
            Some(_) => self.session.control_epoch(),
            None => self.session.start(),
        };
        turn.map_err(Error::Session)
    }

    /// Sends what the app made in a turn, once its whole document fits a message,
    /// and keeps its next timer.
    fn finish(&mut self, turn: DocumentTurn) -> Result<ControlFlow<()>, Error> {
        if !turn.commands.is_empty() {
            return Err(Error::Effect);
        }
        if let Some(wait) = turn.wake_ms {
            self.wake = Instant::now().checked_add(Duration::from_millis(wait.into()));
        }
        if let Some(message) = turn.message {
            if let (Message::Patch(_), Some(document)) = (&message, self.session.document()) {
                let whole = s4_protocol::encode(&Message::Document(document.clone()), self.link.limits);
                whole.map_err(|e| Error::encoding(e, "bytes in the whole document"))?;
            }
            let frame = self.link.frame(&message)?;
            self.link.frames.send(&frame)?;
        }
        match turn {
            DocumentTurn { failure: Some(why), .. } => Err(Error::App(why)),
            DocumentTurn { exit: true, .. } => Ok(ControlFlow::Break(())),
            DocumentTurn { .. } => Ok(ControlFlow::Continue(())),
        }
    }
}

impl AsFd for Server {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.link.as_fd()
    }
}
