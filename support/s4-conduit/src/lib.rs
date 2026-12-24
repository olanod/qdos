//! An app's view over a conduit, in [S4](https://codeberg.org/Virto/s4), a semantic
//! UI protocol. The shell is S4's client, a [`Client`] for each conduit: it says
//! ClientHello, keeps the document the app sends, checked and reduced, and sends
//! the user's events. The app is S4's server: [`serve`] runs an [`App`] as the view
//! of each conduit the shell gives it, with a [`Server`]. An app that may have
//! something unsaved as the user closes its window declares [`CLOSE`].
//!
//! The binding: each datagram of the conduit carries one message, as
//! `s4_protocol::encode` makes it, with no length prefix of S4's. [`LIMITS`] are
//! the shell's ceilings, which both hellos state, and the whole document must fit
//! one message. Each conduit is one S4 session with one document. A new conduit is
//! a new session, the app's state kept: the app's first message on it is the whole
//! document.
//!
//! An app may ask for its view to stand at the side of what else the shell shows
//! ([`Host::at_side`]), in a panel of another size, if the shell has a place there. And its view may
//! have a [`world`](world::world) behind the panels, if the shell lets this app have one.
//!
//! What the other side sends is untrusted. Each side checks every message against
//! S4's rules (`s4_protocol::SessionState`), those it receives and those it sends.
//!
//! Both sides speak S4's spatial extension (`s4_protocol::spatial`): volumes, the
//! boxes in them, and the realtime pose flows that move the boxes, which the
//! shell takes all or none of. A view the shell does not take them for shows each
//! volume's fallback. Pose flows go beside the documents, one chunk a datagram:
//! the app drops a chunk the socket has no room for. Poses change no document.
//!
//! A document names a picture by the hash of its file, and the app's session sends each file once,
//! over a flow of its own beside the documents: an app's author does nothing for it. The shell takes
//! only what the document names, and of that
//!
//! - PNGs of at most `max_flow_credit` bytes ([`LIMITS`]), each side at most [`MAX_SIDE`] pixels;
//! - at most [`VIEW_FILES`] at once, with those of its world: one more waits, and comes once the document
//!   names one of them no longer;
//! - at most [`VIEW_PIXELS`] in all: one past them does not come for as long as the document names
//!   it, though another goes, and the app is not told: the shell's log says so;
//! - at most 16 MiB of files that no frame had to draw yet, as of pictures scrolled out of sight: the
//!   same goes for one past them.
//!
//! Until a picture is there, and if it doesn't come, an image shows its alt, and an avatar its initials.
//! The shell reads one at a time, of all apps in turn, so it may wait for another app's.
//!
//! The files of the things in a [`world`](world::world) come in the same way, after the pictures: each of
//! at most `max_flow_credit` bytes, and at most [`WORLD_BYTES`] in all. One past them does not come for
//! as long as the document names it, and the shell's log says so.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::{
    fmt,
    ops::ControlFlow,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    sync::Arc,
};

use qdos::{
    Reply, System, Update,
    conduits::{self, Conduit, LEN_CEILING},
};
use rustix::{
    event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll},
    io::Errno,
};
use s4_protocol::{
    CORE_MAJOR, Capabilities, DecodeError, DocumentError, EncodeError, Grant, Grants, Identifier, Limits, Message,
    Observe, Peer, Permission, ProtocolError, SessionState, StateError, TypeRef, spatial,
};
use s4_rui::{App, DocumentSessionError, Subscription, SubscriptionSource};
use serde::{Deserialize, Serialize};

pub use client::{Bytes, Client, Drawing, Received};
pub use files::Files;
pub use models;
pub use s4_protocol;
pub use s4_rui;
pub use server::Server;

mod client;
mod files;
mod server;
#[cfg(test)]
mod tests;
pub mod world;

/// The shell's ceilings, which both hellos state: a panel's document is small, and
/// an app calls no facility. Its resources are the files the document names, and its flows
/// those of the poses of at most 16 volumes, and of the bytes of one file at a time.
pub const LIMITS: Limits = Limits {
    // What a datagram holds, but for the 3 bytes of postcard's length before it.
    max_frame_bytes: LEN_CEILING as u32 - 3,
    // S4 counts at least 160 bytes a node.
    max_document_bytes: 1 << 20,
    max_nodes: 4096,
    max_depth: 32,
    max_patch_ops: 1024,
    // Stated, not enforced: the shell takes in all an app sends, and lays out at
    // most about 30 times a second, always the latest document.
    max_patch_hz: 60,
    max_pending_calls: 0,
    max_open_resources: VIEW_FILES,
    max_open_flows: spatial::MAX_VOLUMES_PER_DOCUMENT as u16 + 1,
    // Half of what a datagram holds; S4 keeps those of poses to 4 KiB.
    max_flow_chunk: 32 << 10,
    // S4 offers no picture of more bytes.
    max_flow_credit: 1 << 20,
};

/// The command by which the shell asks an app to settle what it has yet to with the user, as a text
/// that is not saved, and to end, as the user closes its window. The app declares it on its view's
/// root, enabled, for as long as it has any:
///
/// ```
/// use s4_conduit::{
///     CLOSE,
///     s4_rui::{BuildError, Command, View, view},
/// };
/// # #[derive(Clone)]
/// # enum Message { Close }
///
/// fn page(unsaved: bool) -> Result<View<Message>, BuildError> {
///     let page = view::column().text("Seeds to buy");
///     let close = Command::new(CLOSE, "Close", Message::Close)?;
///     Ok(View::new(if unsaved { page.command(close)? } else { page }))
/// }
/// ```
///
/// Asked, the app asks the user, as in a dialog, or saves by itself, and then ends itself by
/// `Cx::exit`; or it goes on, if the user so chooses. It keeps the command until it has settled all,
/// though its dialog is open, and may be asked again meanwhile, which then changes nothing. The user
/// can end it all the same, by closing the window again once its view says that this ends it. An app
/// is ended without being asked if it doesn't declare the command, or does so disabled or
/// elsewhere than on the root. The demo app (`demo/src/main.rs`) asks so, in a dialog.
pub const CLOSE: &str = "app.close";

/// The lane of every flow: the conduit's datagrams, beside the documents.
const CONTROL_LANE: &str = "s4.control";

/// The most files that the shell has for a view, its pictures and those of its world.
pub const VIEW_FILES: u16 = 256;
/// The most bytes of all the files that the shell has for a view's world.
pub const WORLD_BYTES: u64 = 32 << 20;
/// The most pixels of a side of a picture that the shell takes.
pub const MAX_SIDE: u32 = 4096;
/// The most pixels of all the pictures that the shell has for a view, by the sizes that its document
/// names: about as many as there are on both displays of the glasses.
pub const VIEW_PIXELS: u64 = 1 << 22;

/// S4's kinds of a file, and of the flow of its bytes.
const FILE: &str = "s4.blob";
const FILE_BYTES: &str = "s4.resource-bytes";

/// The kind called `name`, of the version `major`. None if S4 takes no such name, which the tests of
/// each would show, as neither side would then speak it.
fn kind(name: &str, major: u16) -> Option<TypeRef> {
    TypeRef::new(Identifier::new(name).ok()?, major).ok()
}

/// What both sides speak beside S4's own widgets: the spatial extension, whole, and pictures.
fn extension() -> Capabilities {
    Capabilities {
        extensions: spatial::widget_types().to_vec(),
        resources: kind(FILE, CORE_MAJOR).into_iter().collect(),
        flows: [Some(spatial::pose_flow()), kind(FILE_BYTES, CORE_MAJOR)].into_iter().flatten().collect(),
        ..Capabilities::default()
    }
}

/// Leave for all that, for the session: none of it shows more than the panel does.
fn grants() -> Grants {
    let Capabilities { resources, flows, .. } = extension();
    let granted = |kinds: Vec<_>| kinds.into_iter().map(|ty| Permission { ty, grant: Grant::Session }).collect();
    Grants { resources: granted(resources), flows: granted(flows), ..Grants::default() }
}

/// The facility that stands for a panel at the side of what else the shell shows. A shell that has
/// one offers it, and an app that wants its view there takes it. It is never called, so no leave is
/// given for it.
const SIDE: &str = "qdos.side";

/// What a view may have beside its panel's page: what the shell offers its app, or the app asks for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Offers {
    /// A panel at the side of what else the shell shows.
    pub side: bool,
    /// A [`world`](world::world) behind the panels.
    pub world: bool,
}

/// What a shell speaks that offers a view so much, or an app that asks for it.
fn capabilities(offers: Offers) -> Capabilities {
    let mut speaks = extension();
    speaks.facilities.extend(kind(SIDE, 1).filter(|_| offers.side));
    speaks.extensions.extend(world::kinds().filter(|_| offers.world));
    speaks
}

/// One encoded message, a datagram.
#[derive(Serialize, Deserialize)]
struct Frame(Vec<u8>);

impl conduits::Message for Frame {
    const MAX_LEN: usize = LEN_CEILING;
}

/// One S4 session over a conduit, from one side.
struct Link {
    frames: Conduit<Frame, Frame>,
    state: SessionState,
    /// The session's limits: the shell's, until the app's hello chooses them.
    limits: Limits,
}

impl Link {
    /// A session over `socket`, a conduit's, as `side`.
    fn new(socket: OwnedFd, side: Peer) -> Result<Self, Error> {
        let frames = Conduit::try_from(socket).map_err(|e| Error::Conduit(e.into()))?;
        Ok(Link { frames, state: SessionState::new(side, LIMITS), limits: LIMITS })
    }

    /// `message` encoded, once S4's rules let this side send it, and do not call
    /// it stale.
    fn frame(&mut self, message: &Message) -> Result<Frame, Error> {
        // First, as only the encoder says how large a message is.
        let encoded = s4_protocol::encode(message, self.limits);
        let frame = Frame(encoded.map_err(|e| Error::encoding(e, "bytes in a message"))?);
        if self.state.sent(message).map_err(|e| Error::checked(e, &self.limits))? == Observe::DropStale {
            return Err(Error::Stale);
        }
        if let Message::ServerHello(hello) = message {
            self.limits = hello.limits;
        }
        Ok(frame)
    }

    /// The next message the other side sent, if one is there, as S4's rules take
    /// it.
    fn try_recv(&mut self) -> Result<Option<(Message, Observe)>, Error> {
        match self.frames.try_recv()? {
            Some(frame) => self.receive(&frame.0).map(Some),
            None => Ok(None),
        }
    }

    /// The message `frame` holds, as S4's rules take it.
    fn receive(&mut self, frame: &[u8]) -> Result<(Message, Observe), Error> {
        let message = s4_protocol::decode(frame, self.limits).map_err(Error::Decode)?;
        let observed = self.state.received(&message).map_err(|e| Error::checked(e, &self.limits))?;
        if let (Observe::Apply, Message::ServerHello(hello)) = (observed, &message) {
            self.limits = hello.limits;
        }
        Ok((message, observed))
    }

    /// `e`, once the other side is told, if it broke S4's rules or a limit: by a
    /// fatal error, sent if there is room, as the session ends anyway.
    fn end(&mut self, e: Error) -> Error {
        let code = match e {
            Error::Conduit(_) | Error::Decode(_) | Error::Protocol(_) => code::BAD_STATE,
            Error::TooLarge { .. } => code::TOO_LARGE,
            _ => return e,
        };
        if let Ok(frame) = fatal(code, &e).and_then(|message| self.frame(&message)) {
            let _ = self.frames.try_send(&frame);
        }
        e
    }
}

impl AsFd for Link {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.frames.as_fd()
    }
}

/// Codes of the fatal errors the two sides send.
mod code {
    /// A message out of S4's rules, as S4's state machines name it.
    pub const BAD_STATE: &str = "s4.bad-state";
    /// A document over the shell's limits.
    pub const TOO_LARGE: &str = "qdos.too-large";
    /// The shell cannot show the app's view.
    pub const SHELL: &str = "qdos.shell";
}

/// A fatal error of `code`, saying `why`.
fn fatal(code: &str, why: impl fmt::Display) -> Result<Message, Error> {
    let code = Identifier::new(code).map_err(|_| Error::Encode(EncodeError::Invalid("error code")))?;
    Ok(Message::Error(ProtocolError { code, message: why.to_string(), fatal: true }))
}

/// Why a session ended, or, for [`Error::Stale`] alone, why the shell's event was
/// not sent while the session goes on.
#[derive(Debug)]
pub enum Error {
    /// The other side closed its conduit, or said Goodbye.
    Closed,
    /// The conduit failed, or brought a datagram that is no frame.
    Conduit(conduits::Error),
    /// The other side sent a frame that is no S4 message.
    Decode(DecodeError),
    /// A message that does not encode.
    Encode(EncodeError),
    /// A message out of S4's rules, sent or received.
    Protocol(StateError),
    /// The shell's event, not sent, the session going on: it is from a drawing of
    /// another document, or at a node the document no longer has or that changed
    /// since it was drawn, or S4 calls it stale, as an invoke of a command the
    /// document shows disabled.
    Stale,
    /// The other side ended the session with this error.
    Failed(ProtocolError),
    /// Over the session's limit `max` of `what`, at `size` if S4 says it.
    TooLarge { what: &'static str, size: Option<u64>, max: u64 },
    /// The app's runtime failed to make its next document.
    Session(DocumentSessionError),
    /// The app asked for an effect that is neither a pose flow, a picture's file, nor a file from its
    /// [`Host`].
    Effect,
    /// A message or a timer led to more than 256 turns of the app's, as it
    /// answered the ends of its effects with more.
    Turns,
    /// The app ended with this failure.
    App(String),
    /// The connection to the system failed.
    System(qdos::Error),
}

impl Error {
    /// `e`, a check of S4's rules that failed in a session of `limits`: a document
    /// over them is [`Error::TooLarge`].
    fn checked(e: StateError, limits: &Limits) -> Self {
        let (what, max) = match e {
            StateError::Document(DocumentError::NodeLimit) => ("nodes in the document", limits.max_nodes.into()),
            StateError::Document(DocumentError::DepthLimit) => ("levels in the document", limits.max_depth.into()),
            StateError::Document(DocumentError::DocumentByteLimit) => {
                ("document bytes, as S4 counts them", limits.max_document_bytes.into())
            }
            StateError::Document(DocumentError::PatchOpLimit) => ("operations in a patch", limits.max_patch_ops.into()),
            e => return Error::Protocol(e),
        };
        Error::TooLarge { what, size: None, max }
    }

    /// `e`, which encoding a message failed with: over the limit, a message of
    /// `what`.
    fn encoding(e: EncodeError, what: &'static str) -> Self {
        match e {
            EncodeError::Limit { actual, maximum } => {
                Error::TooLarge { what, size: Some(actual as u64), max: maximum as u64 }
            }
            e => Error::Encode(e),
        }
    }
}

/// The other side's `text`, cut short, with no control character.
fn theirs(text: &str) -> String {
    text.chars().take(160).map(|c| if c.is_control() { '\u{fffd}' } else { c }).collect()
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Closed => write!(f, "the other side closed the conduit"),
            Error::Conduit(e) => write!(f, "the conduit: {e}"),
            Error::Decode(e) => write!(f, "a frame that does not decode: {e}"),
            Error::Encode(e) => write!(f, "a message that does not encode: {e}"),
            Error::Protocol(e) => write!(f, "{e}"),
            Error::Stale => write!(f, "an event the document cannot take"),
            Error::Failed(e) => write!(f, "the other side failed: {}: {}", e.code.as_str(), theirs(&e.message)),
            Error::TooLarge { what, size: Some(size), max } => write!(f, "{size} {what}, over the limit of {max}"),
            Error::TooLarge { what, size: None, max } => write!(f, "more {what} than the limit of {max}"),
            Error::Session(e) => write!(f, "the app's document: {e}"),
            Error::Effect => write!(f, "the app asked for an effect its view does not run"),
            Error::Turns => write!(f, "the app answered its effects' ends with more, past 256 turns at once"),
            Error::App(why) => write!(f, "the app failed: {}", theirs(why)),
            Error::System(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<conduits::Error> for Error {
    fn from(e: conduits::Error) -> Self {
        match e {
            conduits::Error::Closed => Error::Closed,
            e => Error::Conduit(e),
        }
    }
}

impl From<qdos::Error> for Error {
    fn from(e: qdos::Error) -> Self {
        Error::System(e)
    }
}

/// Runs `app` as [`Host::serve`] does, for one that no thread of its own wakes, and that asks for
/// no file.
pub fn serve<A: App + Send>(system: System, shell: &str, app: A) -> Result<(), Error> {
    Host::new(system)?.serve(shell, app)
}

/// Runs an app's view, for one that asks for [`Files`], or that other threads of its own wake: each
/// of those keeps a [`Waker`], to have the app look at what came from elsewhere, as over a conduit
/// to a program of its own:
///
/// ```no_run
/// # use std::{sync::mpsc::{Receiver, channel}, thread};
/// # use qdos::{System, conduits::{Conduit, Message}};
/// # use s4_conduit::{Error, Host, s4_rui::{App, Cx, Subscriptions, View, ViewContext, view}, woken};
/// # #[derive(serde::Serialize, serde::Deserialize)]
/// # struct Degrees(f64);
/// # impl Message for Degrees { const MAX_LEN: usize = 8; }
/// # struct Greenhouse { told: Receiver<Degrees>, degrees: f64 }
/// impl App for Greenhouse {
/// #   type Message = ();
/// #   fn view(&self, _: &ViewContext) -> View<()> {
/// #       View::new(view::text(format!("{} °C", self.degrees)))
/// #   }
///     fn update(&mut self, _look: (), _: &mut Cx<()>) {
///         self.told.try_iter().for_each(|Degrees(now)| self.degrees = now);
///     }
///
///     fn subscriptions(&self) -> Subscriptions<()> {
///         Subscriptions::new().with(woken(|| ()))
///     }
/// }
///
/// fn run(system: System, thermometer: Conduit<Degrees, Degrees>) -> Result<(), Error> {
///     let host = Host::new(system)?;
///     let (waker, (tell, told)) = (host.waker(), channel());
///     thread::spawn(move || {
///         while thermometer.recv().is_ok_and(|now| tell.send(now).is_ok()) {
///             waker.wake();
///         }
///     });
///     host.serve("shell", Greenhouse { told, degrees: 0.0 })
/// }
/// ```
pub struct Host {
    system: System,
    waker: Waker,
    files: Files,
    at_side: bool,
}

/// Has the app of a [`Host`] look, if it is to be [`woken`]: from any thread, at any time.
#[derive(Clone)]
pub struct Waker(
    /// An eventfd, which can be read once the app is to look.
    Arc<OwnedFd>,
);

impl Waker {
    /// Has the app look: once, however often it is woken before it does.
    pub fn wake(&self) {
        // It fails only if it was woken 2^64 times since it looked.
        let _ = rustix::io::write(&self.0, &1_u64.to_ne_bytes());
    }
}

/// What an app declares in `App::subscriptions` to get `look` once it is woken by a [`Waker`].
/// However often that was since it last looked, it gets one; and it gets that only once the shell
/// has its view. A wake that comes while the app does not declare this is dropped, so one that
/// declares it only later looks by itself first. It stands in for S4's resource 0, which an app
/// doesn't use otherwise.
pub fn woken<M>(look: impl Fn() -> M + Send + 'static) -> Subscription<M> {
    Subscription::new("s4-conduit.woken", WOKEN, move |_| look())
}

/// S4 has nothing that a thread of the app wakes it by: this stands for a resource, of which an
/// app has none here.
pub(crate) const WOKEN: SubscriptionSource = SubscriptionSource::Resource { resource: 0 };

impl Host {
    /// For the app that `system` connects, whose view [`serve`](Host::serve) runs.
    pub fn new(system: System) -> Result<Host, Error> {
        let wakes = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).map_err(io)?;
        Ok(Host { system, waker: Waker(Arc::new(wakes)), files: Files::new()?, at_side: false })
    }

    /// Asks for the view's panel to stand aside, so that what the app has straight ahead in its
    /// [`world`](world::world) is free. A shell with no such place shows the panel as any other, so the
    /// app does with both.
    ///
    /// - In a window the panel is at the right, or below in a high one, and what is straight ahead shows in
    ///   the middle of the rest. The app is not told how much that is: of a square window about 8° across.
    /// - On the glasses the panel is at the right, turned to the user. Two metres away, from 0.8 m left of
    ///   what is straight ahead to 0.25 m right of it is free, whatever other apps show, and more farther
    ///   away, but for the keys on the screen, while the user types. With the head turned a little to the
    ///   panel, both are in sight. This is so for the first app: the panel of another is further round the
    ///   user, and what is straight ahead stays where it is.
    ///
    /// The panel there has another size, which the shell tells only once it has the app's first view,
    /// made for the usual one, and again when it changes: `App::view` goes by the columns and rows of
    /// its `ViewContext` each time.
    pub fn at_side(self) -> Host {
        Host { at_side: true, ..self }
    }

    /// What a thread of the app keeps, to wake it by.
    pub fn waker(&self) -> Waker {
        self.waker.clone()
    }

    /// What the app asks for files by, which it keeps.
    pub fn files(&self) -> Files {
        self.files.clone()
    }

    /// Says the app is ready, then runs `app` as the view of each conduit the app
    /// named `shell` gives, until the app exits. A new conduit from it replaces the
    /// last; once one closes, it waits for the next. Conduits from other apps are
    /// ignored.
    ///
    /// It runs the app's view, its events, its timers and its pose flows, wakes it, and asks
    /// the system for its files. An app that asks for another effect fails with
    /// [`Error::Effect`]. Fails once a session fails, or the connection to the system does.
    pub fn serve<A: App + Send>(self, shell: &str, app: A) -> Result<(), Error> {
        let Host { system, waker: Waker(wakes), files, at_side } = self;
        system.ready()?;
        // The app has asked for nothing yet that a reply could be to.
        let mut server = Server::new(conduit(&system, shell, |_| ())?, app)?.with(files);
        if at_side {
            server = server.at_side();
        }
        loop {
            server.ask(&system)?;
            let timeout = server.timeout().and_then(|wait| Timespec::try_from(wait).ok());
            let [system_fd, server_fd] = [system.as_fd(), server.as_fd()];
            let mut fds = [system_fd, wakes.as_fd(), server_fd].map(|fd| PollFd::from_borrowed_fd(fd, PollFlags::IN));
            match poll(&mut fds, timeout.as_ref()) {
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(e) => return Err(io(e)),
            }
            let [given, woken, _] = fds.map(|fd| !fd.revents().is_empty());
            if given {
                match system.try_next()? {
                    Some(Update::Conduit { app, socket, .. }) if *app == *shell => server.reconnect(socket)?,
                    Some(Update::Reply { reply, .. }) => server.replied(reply),
                    _ => {}
                }
            }
            if woken {
                // First, so that it looks again if it is woken as it does.
                let _ = rustix::io::read(&wakes, &mut [0; 8]);
                server.look();
            }
            // A turn with nothing to take and no timer due does nothing.
            match server.turn() {
                Ok(ControlFlow::Continue(())) => {}
                Ok(ControlFlow::Break(())) => return Ok(()),
                Err(Error::Closed) => {
                    let socket = conduit(&system, shell, |reply| server.replied(reply))?;
                    server.reconnect(socket)?;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

fn io(e: Errno) -> Error {
    Error::Conduit(conduits::Error::Io(e.into()))
}

/// The socket of the next conduit the app named `shell` gives. A reply of the system's until then is
/// for `replied`.
fn conduit(system: &System, shell: &str, mut replied: impl FnMut(Reply)) -> Result<OwnedFd, Error> {
    loop {
        match system.next()? {
            Update::Conduit { app, socket, .. } if *app == *shell => return Ok(socket),
            Update::Reply { reply, .. } => replied(reply),
            _ => {}
        }
    }
}
