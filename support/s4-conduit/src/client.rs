//! The shell's side of a view: S4's client.

use std::{
    collections::VecDeque,
    fmt,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
};

use models::Name;
use qdos::conduits::TrySend;
use s4_protocol::{
    CallId, ClientHello, DocumentStore, Event, EventContext, FacilityResult, FlowAccept, FlowData, FlowId, FlowOffer,
    FlowSelection, Message, NodeId, Observe, Peer, PictureRef, ResourceAccept, ResourceOffer, Route, StateError,
    UiEvent, Viewport, WidgetInstance,
    spatial::{
        self,
        poses::{self, Pose},
    },
};
use speech::speaker::{Kept, Said, Text, Voice};

use crate::{
    CONTROL_LANE, Error, FILE_BYTES, Frame, LIMITS, Link, Offers, capabilities, code, fatal, grants, panel, say,
    world::{self, Pull, World},
};
use blobs::Blobs;

mod blobs;

/// The most messages [`Client::try_recv`] takes at a call, which the shell makes
/// each time the conduit has something to read.
const MESSAGES: usize = 8;

/// The most answers that wait for an app to read them. One that reads them never leaves so many: the
/// shell answers each offer once, and gives credit once for half a window.
pub(crate) const ANSWERS: usize = 64;

/// The shell's end of an app's conduit: the app's document, as far as it came,
/// the pose flows that move its boxes, and the pictures it names.
///
/// It never waits: what it sends goes if the socket has room, and is dropped if
/// not, but for its answers to what the app offers and sends, which wait for room.
pub struct Client {
    pub(crate) link: Link,
    /// The pose flows open, one at most for each volume.
    flows: Vec<PoseFlow>,
    blobs: Blobs,
    /// The answers the socket had no room for yet.
    answers: VecDeque<Frame>,
    /// How the app was told last that the user pulls at its world.
    pull: Option<Pulled>,
}

/// A pull as the app was told of it.
struct Pulled {
    pull: Pull,
    sequence: u64,
    node: NodeId,
    drawn: Drawing,
    /// Once it is acknowledged, whether the app took it: S4 drops it if the world's node, or how many children one
    /// above it has, is another by then.
    taken: Option<bool>,
}

/// What the shell drew from: the app's document, at a revision. An event names a
/// node from a drawing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Drawing {
    /// Which document: in another one, a node is another too.
    pub document: u64,
    revision: u64,
}

/// What [`Client::try_recv`] took in that changes what is drawn, or is to be said.
#[derive(Debug, PartialEq)]
pub enum Received {
    /// The document changed.
    Document,
    /// Poses of boxes of the volume `volume`; the document is as it was. Of
    /// several poses of a box, the last counts. A pose replaces its box's rest
    /// pose until the volume's flow closes, the box leaves the volume, or the
    /// box's generation changes.
    Poses { volume: NodeId, poses: Vec<Pose> },
    /// The pose flow of the volume closed: its boxes are at rest.
    Rest(NodeId),
    /// The file of a picture that the document named, or names, is here: its `bytes` are of the hash
    /// in its name, and not looked at otherwise.
    Picture { picture: PictureRef, bytes: Bytes },
    /// A file of a thing in the app's world is here, as a picture's: its `bytes` are of this `name`.
    File { name: Name, bytes: Bytes },
    /// There is no room for a file that only what the app names ahead has: it comes once a document named it no longer
    /// and another does again.
    NoRoom(Name),
    /// The app would have this `text` said: the shell is to answer the `call` once, by [`Client::said`], as
    /// its sound begins, or with its end if that comes first.
    Say { call: CallId, voice: Voice, text: Text },
    /// The app would hear the end of the last text, of which it was told that it began: the same.
    Over { call: CallId },
    /// The app would have the sound of this `text` kept: the shell is to answer the `call` once, by
    /// [`Client::kept`].
    Keep { call: CallId, voice: Voice, text: Text },
}

/// The bytes of a file, of which its `Debug` says only how many.
#[derive(PartialEq)]
pub struct Bytes(pub Vec<u8>);

impl fmt::Debug for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} bytes", self.0.len())
    }
}

/// A pose flow the shell accepted.
struct PoseFlow {
    flow: FlowId,
    volume: NodeId,
    /// The document, and the volume's generation in it, when the flow was
    /// accepted.
    document: u64,
    generation: u64,
    /// The volume's boxes, sorted, while it is in that document with that
    /// generation. Once it is not, the app closes the flow, and its chunks are
    /// dropped until then.
    boxes: Option<Vec<NodeId>>,
}

impl Client {
    /// Takes `socket`, a conduit to an app, and says ClientHello: [`LIMITS`], S4's
    /// spatial extension and pictures, with their flows granted for the session, and
    /// `viewport`, its `ch` across and lines down neither 0, and its pixels; and what this app may have
    /// beside that, as the shell `offers` it.
    pub fn connect(socket: OwnedFd, viewport: Viewport, offers: Offers) -> Result<Self, Error> {
        let mut client = Client {
            link: Link::new(socket, Peer::Client)?,
            flows: Vec::new(),
            blobs: Blobs::default(),
            answers: VecDeque::new(),
            pull: None,
        };
        // A new socket has room.
        let _ = client.send(&Message::ClientHello(ClientHello {
            application: None,
            route: Route::root(),
            limits: LIMITS,
            capabilities: capabilities(offers),
            grants: grants(offers),
            viewport,
            resume: None,
        }))?;
        Ok(client)
    }

    /// Takes what the app sent, up to the first message that changes what is
    /// drawn, and at most 8 messages: what that one changed. A document or a
    /// patch is reduced; one that only acknowledges events changes nothing drawn.
    /// A patch the document cannot take is answered with a Resync, or dropped if
    /// it comes before the first document.
    ///
    /// It takes each picture that the document names, and each file of the things in its world, within
    /// the limits the crate's doc tells, and gives the file once that is whole.
    ///
    /// It gives each text that the app would have said, and answers itself for one that can't be.
    ///
    /// The shell accepts a pose flow for each volume, the first offered for it,
    /// with chunks of the most bytes the app offers, and refuses any other. Poses
    /// come a chunk a call, as fast as the app sends them: the shell keeps the
    /// latest. A chunk is dropped once its volume changes or goes, until the app
    /// closes its flow, and so is one that ends in part of a pose. A pose of a
    /// node that is no box of the volume, or out of bounds, is skipped. Anything
    /// out of S4's rules ends the session, and the app is told why.
    pub fn try_recv(&mut self) -> Result<Option<Received>, Error> {
        self.receive().map_err(|e| self.link.end(e))
    }

    fn receive(&mut self) -> Result<Option<Received>, Error> {
        self.answer()?;
        for _ in 0..MESSAGES {
            // As the app saw it: its answer may itself change what the pull was for.
            let was_stale = self.is_pull_stale();
            let Some((message, observed)) = self.link.try_recv()? else { return Ok(None) };
            let acknowledged = self.acknowledged();
            if let Some(pull) = self.pull.as_mut()
                && pull.taken.is_none()
                && acknowledged >= pull.sequence
            {
                pull.taken = Some(!was_stale);
            }
            if let Some(received) = self.reduce(message, observed)? {
                return Ok(Some(received));
            }
        }
        Ok(None)
    }

    /// Acts on `message`, as S4's rules took it: what it changed of what is drawn.
    fn reduce(&mut self, message: Message, observed: Observe) -> Result<Option<Received>, Error> {
        match (observed, message) {
            // A patch before the first document, which a Resync cannot bind to: dropped.
            (Observe::RequestResync, _) => match self.drawing().map(|drawn| self.try_send(UiEvent::Resync, drawn)) {
                None | Some(Ok(_) | Err(Error::Stale)) => Ok(None),
                Some(Err(e)) => Err(e),
            },
            // S4 says DropStale only of an event, which the app takes, never the shell.
            (Observe::IgnoreDuplicate | Observe::DropStale, _) => Ok(None),
            (Observe::Apply, Message::Document(_)) => Ok(Some(self.changed())),
            (Observe::Apply, Message::Patch(patch)) if !patch.ops.is_empty() || patch.focus.is_some() => {
                Ok(Some(self.changed()))
            }
            (Observe::Apply, Message::ResourceOffer(offer)) => {
                let world = self.world();
                let accepted = self.takes(&offer, world.as_ref());
                self.reply(&Message::ResourceAccept(ResourceAccept { resource: offer.resource, accepted }))?;
                let is_named =
                    |name: &Name| world.is_some_and(|world| world.bodies().flatten().any(|file| file == name));
                Ok(offer.digest.filter(|name| !accepted && is_named(name)).map(Received::NoRoom))
            }
            (Observe::Apply, Message::ResourceClose(close)) => {
                self.blobs.gone(close.id);
                Ok(None)
            }
            (Observe::Apply, Message::FlowOffer(offer)) => self.offered(&offer).map(|()| None),
            (Observe::Apply, Message::FlowData(data)) if self.blobs.comes_over(data.flow) => {
                match self.blobs.sent(&data) {
                    Some(credit) => self.reply(&Message::FlowCredit(credit)).map(|()| None),
                    None => Ok(None),
                }
            }
            (Observe::Apply, Message::FlowData(data)) => Ok(self.poses(&data)),
            (Observe::Apply, Message::FlowClose(close)) if self.blobs.comes_over(close.id) => {
                Ok(self.blobs.closed(&close))
            }
            (Observe::Apply, Message::FlowClose(close)) => Ok(self.closed(close.id)),
            (Observe::Apply, Message::FacilityCall(asks)) => {
                let call = asks.call;
                match say::asked(asks) {
                    Ok(received) => Ok(Some(received)),
                    Err(answer) => {
                        self.reply(&Message::FacilityResult(FacilityResult { call, result: Ok(answer) })).map(|()| None)
                    }
                }
            }
            (Observe::Apply, Message::Error(e)) if e.fatal => Err(Error::Failed(e)),
            (Observe::Apply, Message::Goodbye { .. }) => Err(Error::Closed),
            (Observe::Apply, _) => Ok(None),
        }
    }

    /// Takes the document as changed: each pose flow whose volume changed or went
    /// drops its chunks from now, and the others take the volume's boxes again.
    fn changed(&mut self) -> Received {
        let documents = self.link.state.documents();
        self.pull.take_if(|_| !documents.document().is_some_and(|document| world::is_pulled(&document.root)));
        if let Some(document) = documents.document().filter(|_| !self.flows.is_empty()) {
            let shown = volumes(&document.root);
            for flow in &mut self.flows {
                let live = flow.boxes.is_some()
                    && flow.document == document.document
                    && documents.generation(flow.volume) == Some(flow.generation);
                let volume = shown.iter().find(|volume| live && volume.id == flow.volume);
                flow.boxes = volume.map(|volume| boxes(volume));
            }
        }
        Received::Document
    }

    /// Whether to take the file of `offer`, as [`Client::try_recv`] says.
    fn takes(&mut self, offer: &ResourceOffer, world: Option<&World>) -> bool {
        let document = self.link.state.documents().document();
        let pictures = document.map(|document| PictureRef::all_in(&document.root)).unwrap_or_default();
        let things = world.iter().flat_map(|world| &world.things).flat_map(|thing| &thing.files);
        let ahead = world.iter().flat_map(|world| &world.ahead).flatten();
        let [things, ahead]: [Vec<_>; 2] = [things.copied().collect(), ahead.copied().collect()];
        // S4 offers no file longer than the most credit that a flow may have.
        self.blobs.offered(offer, &pictures, [&things, &ahead], self.link.limits.max_flow_credit)
    }

    /// Answers `offer`, of a flow, as [`Client::try_recv`] says.
    fn offered(&mut self, offer: &FlowOffer) -> Result<(), Error> {
        let selection = self.accept(offer);
        self.reply(&Message::FlowAccept(FlowAccept { flow: offer.flow, selection }))
    }

    /// What the shell selects of `offer`, if it takes it, which it then keeps: S4 lets the app offer
    /// flows of poses, and of the bytes of a file taken, alone.
    fn accept(&mut self, offer: &FlowOffer) -> Option<FlowSelection> {
        let lane = offer.lanes.iter().position(|lane| lane.binding.as_str() == CONTROL_LANE)?.try_into().ok()?;
        let initial_credit = if offer.spec.kind.as_str() == FILE_BYTES {
            self.blobs.opened(offer)?
        } else {
            let flow = self.pose_flow(offer)?;
            self.flows.push(flow);
            0
        };
        Some(FlowSelection { lane, max_chunk: offer.spec.max_chunk, initial_credit })
    }

    /// The flow that `offer` opens, if it is of a volume shown that has none.
    fn pose_flow(&self, offer: &FlowOffer) -> Option<PoseFlow> {
        let node = poses::volume_of(&offer.parameters)?;
        if self.flows.iter().any(|flow| flow.volume == node) {
            return None;
        }
        let documents = self.link.state.documents();
        let document = documents.document()?;
        let volume = volumes(&document.root).into_iter().find(|volume| volume.id == node)?;
        let (document, generation) = (document.document, documents.generation(node)?);
        Some(PoseFlow { flow: offer.flow, volume: node, document, generation, boxes: Some(boxes(volume)) })
    }

    /// Sends `answer` once there is room. An app that goes on while [`ANSWERS`] wait for it to read
    /// them ends the session.
    fn reply(&mut self, answer: &Message) -> Result<(), Error> {
        if self.answers.len() >= ANSWERS {
            return Err(Error::Protocol(StateError::Limit));
        }
        let answer = self.link.frame(answer)?;
        self.answers.push_back(answer);
        self.answer()
    }

    /// Sends the answers that wait, while the socket has room.
    fn answer(&mut self) -> Result<(), Error> {
        while let Some(answer) = self.answers.front() {
            if self.link.frames.try_send(answer)? == TrySend::Full {
                break;
            }
            self.answers.pop_front();
        }
        Ok(())
    }

    /// The poses `data` carries, as [`Client::try_recv`] takes them.
    fn poses(&self, data: &FlowData) -> Option<Received> {
        let flow = self.flows.iter().find(|flow| flow.flow == data.flow)?;
        let (boxes, chunk) = (flow.boxes.as_deref()?, poses::decode(&data.bytes).ok()?);
        let poses: Vec<Pose> = chunk.poses().filter(|pose| boxes.binary_search(&pose.node).is_ok()).collect();
        (!poses.is_empty()).then_some(Received::Poses { volume: flow.volume, poses })
    }

    /// Forgets the pose flow `flow`, which the app closed.
    fn closed(&mut self, flow: FlowId) -> Option<Received> {
        let at = self.flows.iter().position(|open| open.flow == flow)?;
        Some(Received::Rest(self.flows.swap_remove(at).volume))
    }

    /// The app's document, as far as it came, with its nodes' generations.
    pub fn documents(&self) -> &DocumentStore {
        self.link.state.documents()
    }

    /// The sequence of the last event the app took, or dropped as stale, 0 before
    /// any. Any call of [`Client::try_recv`] can raise it, whatever it returns. It is
    /// the app's word: S4 checks only that it does not fall.
    pub fn acknowledged(&self) -> u64 {
        self.documents().document().map_or(0, |document| document.input_ack)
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
    ///
    /// Returns the event's sequence, or none if there was no room: the event is not
    /// kept, and its sequence is skipped. The app took the event, or dropped it as
    /// stale, once [`Client::acknowledged`] is at least its sequence.
    pub fn try_send(&mut self, event: UiEvent, drawn: Drawing) -> Result<Option<u64>, Error> {
        let now = self.drawing().ok_or(Error::Stale)?;
        if now.document != drawn.document || now.revision < drawn.revision {
            return Err(Error::Stale);
        }
        let generation = |node| {
            let generation = self.documents().generation(node);
            generation.filter(|&generation| generation <= drawn.revision).ok_or(Error::Stale)
        };
        let target_generation = target(&event).map(generation).transpose()?;
        let context = EventContext { document: drawn.document, revision: drawn.revision, target_generation };
        let sequence = self.link.state.next_client_event_sequence().ok_or(Error::Protocol(StateError::Limit))?;
        let sent = self.send(&Message::Event(Event { sequence, context, event }))?;
        Ok((sent == TrySend::Sent).then_some(sequence))
    }

    /// Answers this `call` with how far the text is.
    pub fn said(&mut self, call: CallId, said: Said) -> Result<(), Error> {
        self.reply(&Message::FacilityResult(FacilityResult { call, result: Ok(say::told(said)) }))
    }

    /// Answers this `call` with whether the text is kept.
    pub fn kept(&mut self, call: CallId, kept: Kept) -> Result<(), Error> {
        self.reply(&Message::FacilityResult(FacilityResult { call, result: Ok(say::kept(kept)) }))
    }

    /// Where the app's panel is to stand now, if not where any other does.
    pub fn place(&self) -> Option<panel::Place> {
        self.documents().document().and_then(|document| panel::of(&document.root))
    }

    /// What stands in the app's world, if it has one behind the panels now: never, unless it may.
    pub fn world(&self) -> Option<world::World> {
        self.documents().document().and_then(|document| world::of(&document.root))
    }

    /// Tells the app that its world is seen from there now, if it asks for that and has it go nowhere else since. False
    /// if there was no room: the shell then tells it again.
    pub fn arrived(&mut self, at: models::Pose) -> Result<bool, Error> {
        let (Some(document), Some(drawn)) = (self.documents().document(), self.drawing()) else { return Ok(true) };
        let Some(event) = world::arrived(&document.root, at) else { return Ok(true) };
        Ok(self.try_send(event, drawn)?.is_some())
    }

    /// Tells the app how the user pulls at its world, if it asks for that and has answered the last. Whether it took
    /// this one: until then the shell tells it again after each of its answers, or what it is by then.
    pub fn pulled(&mut self, pull: Pull) -> Result<bool, Error> {
        let (Some(document), Some(drawn)) = (self.documents().document(), self.drawing()) else { return Ok(true) };
        let Some((node, event)) = world::pulls(&document.root, pull) else { return Ok(true) };
        if self.is_pull_open() {
            return Ok(false);
        }
        if self.pull.take().is_some_and(|last| last.taken == Some(true) && last.pull == pull) {
            return Ok(true);
        }
        let sent = self.try_send(event, drawn)?;
        self.pull = sent.map(|sequence| Pulled { pull, sequence, node, drawn, taken: None });
        Ok(false)
    }

    /// Whether S4 drops the last pull if it comes to the app with the document that the shell has now.
    fn is_pull_stale(&self) -> bool {
        let documents = self.documents();
        self.pull.as_ref().is_some_and(|Pulled { node, drawn, .. }| {
            documents.document().is_none_or(|document| document.document != drawn.document)
                || documents.is_stale(*node, drawn.revision)
        })
    }

    /// Whether the app has yet to answer the last pull that it was told of.
    pub fn is_pull_open(&self) -> bool {
        self.pull.as_ref().is_some_and(|pull| pull.taken.is_none())
    }

    /// Tells the app that its view now has `viewport`'s columns and lines, neither 0, by which its
    /// next view goes; not its pixels, as S4's event has none. Returns the event's sequence, as
    /// [`Client::try_send`] does, or none if there is no document yet, or no room: the shell then
    /// tells it again. Once it is acknowledged, the view is of that size: it is at no node, so no
    /// patch makes it stale.
    pub fn resize(&mut self, viewport: Viewport) -> Result<Option<u64>, Error> {
        let Some(drawn) = self.drawing() else { return Ok(None) };
        self.try_send(UiEvent::Viewport { width: viewport.columns, height: viewport.rows }, drawn)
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

/// The volumes in the tree of `node`. S4 checked that the document is no deeper
/// than [`LIMITS`] allow, and that it has at most 16 volumes.
fn volumes(node: &WidgetInstance) -> Vec<&WidgetInstance> {
    if node.kind.major() == spatial::MAJOR && node.kind.as_str() == spatial::VOLUME {
        return vec![node];
    }
    node.children.iter().flat_map(volumes).collect()
}

/// The boxes of `volume`, its children, sorted.
fn boxes(volume: &WidgetInstance) -> Vec<NodeId> {
    let mut boxes: Vec<NodeId> = volume.children.iter().map(|child| child.id).collect();
    boxes.sort_unstable();
    boxes
}

impl AsFd for Client {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.link.as_fd()
    }
}