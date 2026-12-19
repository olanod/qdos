//! The shell's side of a view: S4's client.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use qdos::conduits::TrySend;
use s4_protocol::{
    Capabilities, ClientHello, DocumentStore, Event, EventContext, Grants, Message, NodeId, Observe, Peer, Route,
    StateError, UiEvent, Viewport,
};

use crate::{Error, LIMITS, Link, code, fatal};

/// The most messages [`Client::try_recv`] takes at a call, which the shell makes
/// each time the conduit has something to read.
const MESSAGES: usize = 8;

/// The shell's end of an app's conduit: the app's document, as far as it came.
///
/// It never waits: what it sends goes if the socket has room, and is dropped if
/// not.
pub struct Client {
    pub(crate) link: Link,
}

/// What the shell drew from: the app's document, at a revision. An event names a
/// node from a drawing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Drawing {
    document: u64,
    revision: u64,
}

impl Client {
    /// Takes `socket`, a conduit to an app, and says ClientHello: [`LIMITS`], no
    /// capability or grant, and `viewport`, its `ch` across and lines down neither
    /// 0, and its pixels.
    pub fn connect(socket: OwnedFd, viewport: Viewport) -> Result<Self, Error> {
        let mut client = Client { link: Link::new(socket, Peer::Client)? };
        // A new socket has room.
        let _ = client.send(&Message::ClientHello(ClientHello {
            application: None,
            route: Route::root(),
            limits: LIMITS,
            capabilities: Capabilities::default(),
            grants: Grants::default(),
            viewport,
            resume: None,
        }))?;
        Ok(client)
    }

    /// Takes what the app sent, up to the first document or patch that changes
    /// what is drawn, which it reduces, and at most 8 messages: true if the
    /// document changed. A patch that only acknowledges events is reduced, and
    /// the messages after it are taken too. A patch the
    /// document cannot take is answered with a Resync, or dropped if it comes
    /// before the first document. Anything else out of S4's rules ends the
    /// session, and the app is told why.
    pub fn try_recv(&mut self) -> Result<bool, Error> {
        for _ in 0..MESSAGES {
            let changed = match self.link.try_recv() {
                Ok(Some((message, observed))) => self.reduce(message, observed),
                Ok(None) => return Ok(false),
                Err(e) => Err(e),
            };
            match changed {
                Ok(true) => return Ok(true),
                Ok(false) => {}
                Err(e) => return Err(self.link.end(e)),
            }
        }
        Ok(false)
    }

    /// Acts on `message`, as S4's rules took it: true if the document changed.
    fn reduce(&mut self, message: Message, observed: Observe) -> Result<bool, Error> {
        match (observed, message) {
            // A patch before the first document, which a Resync cannot bind to: dropped.
            (Observe::RequestResync, _) => match self.drawing().map(|drawn| self.try_send(UiEvent::Resync, drawn)) {
                None | Some(Ok(_) | Err(Error::Stale)) => Ok(false),
                Some(Err(e)) => Err(e),
            },
            // S4 says DropStale only of an event, which the app takes, never the shell.
            (Observe::IgnoreDuplicate | Observe::DropStale, _) => Ok(false),
            (Observe::Apply, Message::Document(_)) => Ok(true),
            // One that only acknowledges events changes nothing drawn.
            (Observe::Apply, Message::Patch(patch)) => Ok(!patch.ops.is_empty() || patch.focus.is_some()),
            (Observe::Apply, Message::Error(e)) if e.fatal => Err(Error::Failed(e)),
            (Observe::Apply, Message::Goodbye { .. }) => Err(Error::Closed),
            (Observe::Apply, _) => Ok(false),
        }
    }

    /// The app's document, as far as it came, with its nodes' generations.
    pub fn documents(&self) -> &DocumentStore {
        self.link.state.documents()
    }

    /// What the shell draws from now, once it has a document.
    pub fn drawing(&self) -> Option<Drawing> {
        let document = self.documents().document()?;
        Some(Drawing { document: document.document, revision: document.revision })
    }

    /// Sends `event` if the socket has room, bound to `drawn`, the drawing it names
    /// a node from, so that the app drops it if a patch since has displaced the
    /// node. Fails with [`Error::Stale`], and sends nothing, if the shell's document
    /// is not the one drawn or is older, if the node is one the document no longer
    /// has or that changed since it was drawn, or if S4 calls the event stale.
    pub fn try_send(&mut self, event: UiEvent, drawn: Drawing) -> Result<TrySend, Error> {
        let now = self.drawing().ok_or(Error::Stale)?;
        if now.document != drawn.document || now.revision < drawn.revision {
            return Err(Error::Stale);
        }
        let documents = self.link.state.documents();
        let generation = |node| documents.generation(node).filter(|&generation| generation <= drawn.revision);
        let target_generation = target(&event).map(|node| generation(node).ok_or(Error::Stale)).transpose()?;
        let context = EventContext { document: drawn.document, revision: drawn.revision, target_generation };
        let sequence = self.link.state.next_client_event_sequence().ok_or(Error::Protocol(StateError::Limit))?;
        self.send(&Message::Event(Event { sequence, context, event }))
    }

    /// Ends the session with a fatal error that says `why` the shell cannot go on,
    /// sent if the socket has room.
    pub fn fail(&mut self, why: &str) -> Result<TrySend, Error> {
        self.send(&fatal(code::SHELL, why)?)
    }

    fn send(&mut self, message: &Message) -> Result<TrySend, Error> {
        let frame = self.link.frame(message)?;
        Ok(self.link.frames.try_send(&frame)?)
    }
}

/// The node `event` is at, if any: the match S4 makes in private in its
/// `SessionState`, which it could export.
fn target(event: &UiEvent) -> Option<NodeId> {
    match *event {
        UiEvent::Activate { node }
        | UiEvent::Input { node, .. }
        | UiEvent::Action { node, .. }
        | UiEvent::Scrolled { node, .. }
        | UiEvent::Measured { node, .. }
        | UiEvent::Invoke { node, .. } => Some(node),
        UiEvent::Focus { node } => node,
        UiEvent::Viewport { .. } | UiEvent::Resync => None,
    }
}

impl AsFd for Client {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.link.as_fd()
    }
}
