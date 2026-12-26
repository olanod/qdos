//! The app's side of a view: S4's server.

use std::{
    collections::{BTreeMap, VecDeque},
    ops::ControlFlow,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    sync::Arc,
    time::{Duration, Instant},
};

use qdos::{
    Reply, Request, System,
    files::{Chosen, Endings, NoFile},
};
use s4_protocol::{
    Capabilities, ClientHello, Close, EncodeError, FacilityCall, FlowAccept, FlowData, FlowId, FlowOffer, FlowSpec,
    Grants, Identifier, LaneOffer, Message, Observe, Peer, Phase, Reliability, ResourceId, ServerHello, StateError,
    Value, spatial,
};
use s4_rui::{
    App, DocumentSession, DocumentTurn, EffectKey, EffectOutput, EffectRequest, HostCommand, Runtime,
    SubscriptionEvent, SubscriptionSource, ViewContext,
};

use crate::{CONTROL_LANE, Error, FILE_BYTES, Files, LIMITS, Link, Offers, WOKEN, capabilities, say};
use blobs::{Blob, Sending};
use calls::Calls;

mod blobs;
mod calls;

/// The app's identity in S4, which only remembered grants use: the shell grants
/// none, and names a panel by its conduit's app.
const APPLICATION: &str = "qdos.app";

/// The most turns a message or a timer leads to, as an app may answer the end
/// of an effect with another: S4's server allows as many.
const TURNS: usize = 256;

/// An app's view, served over one conduit at a time, a turn at a time, for a poll
/// loop to drive through its descriptor and [`Server::timeout`].
///
/// The view is made to [`LIMITS`], or the lower limits the shell's hello states.
/// A turn waits while the shell's socket is full: the shell reads every view at
/// each frame it draws. Only pose data does not wait: a chunk the socket has no
/// room for is dropped.
///
/// It offers the spatial extension, which the shell selects whole or not at all.
/// A volume shows its fallback in a session without it. With it, each pose flow
/// the app declares is offered once its volume shows, and offered again in each
/// new session. One past the session's limit of open flows, counting offers not
/// yet answered, is refused, and the app hears so.
///
/// The shell gets each picture that the document names, within the limits the crate's doc tells.
pub struct Server {
    session: DocumentSession,
    /// The sessions so far, which number them.
    sessions: u64,
    link: Link,
    /// The flows of this session, by id.
    flows: BTreeMap<FlowId, Flow>,
    /// The last flow id of this session, which counts them up from 1.
    last_flow: FlowId,
    /// The files of this session, by id, and the last id, which counts them up from 1: 0 stands for
    /// what wakes the app.
    blobs: BTreeMap<ResourceId, Blob>,
    last_blob: ResourceId,
    /// The texts that the app has the shell say.
    calls: Calls,
    /// When the app's next timer is due.
    due: Option<Instant>,
    /// Whether the app is to look at what came from elsewhere.
    looks: bool,
    /// What the app asks for files by, if a host runs it.
    files: Option<Files>,
    /// The endings of the file that the app waits for. Each session has it say so again, as the last
    /// may have ended before a command of the app's was run.
    wants: Option<Endings>,
    /// The request that the system has, one at a time, until the app is given what came of it.
    asked: Option<Asked>,
}

/// A request to the system for a file.
struct Asked {
    endings: Endings,
    /// The system's reply, once it came.
    file: Option<Result<Chosen, NoFile>>,
}

/// A flow, which holds a place among the session's open flows until it closes or
/// is refused.
enum Flow {
    /// Offered for the effect of the key, not yet answered; and whether a chunk may be lost.
    Offered(EffectKey, Reliability),
    /// Offered, its effect ended since: it is closed once accepted, and the app
    /// never hears of it.
    Cancelled,
    /// Accepted, a chunk the socket has no room for lost: the sequence of its next one.
    Realtime(u64),
    /// Accepted, no chunk lost, nor sent before the shell gave credit for it.
    Reliable(Sending),
}

impl Server {
    /// `app`'s view, to be served over the conduit `socket` once the shell says
    /// hello.
    pub fn new<A: App + Send>(socket: OwnedFd, app: A) -> Result<Self, Error> {
        Ok(Server {
            session: DocumentSession::new(Box::new(Runtime::new(app)), LIMITS),
            sessions: 0,
            link: Link::new(socket, Peer::Server)?,
            flows: BTreeMap::new(),
            last_flow: 0,
            blobs: BTreeMap::new(),
            last_blob: 0,
            calls: Calls::default(),
            due: None,
            looks: false,
            files: None,
            wants: None,
            asked: None,
        })
    }

    /// Has it run the effects of `files` too, which it is to [`ask`](Server::ask) the system for.
    pub(crate) fn with(self, files: Files) -> Self {
        Server { files: Some(files), ..self }
    }

    /// Asks the `system` for the file that the app wants, unless another request waits.
    pub(crate) fn ask(&mut self, system: &System) -> Result<(), Error> {
        if self.asked.is_none()
            && let Some(endings) = &self.wants
        {
            system.request(Request::File(endings.clone()))?;
            self.asked = Some(Asked { endings: endings.clone(), file: None });
        }
        Ok(())
    }

    /// Takes the system's `reply` to the request, for the app to get once the shell sees the view.
    pub(crate) fn replied(&mut self, reply: Reply) {
        if let Some(asked) = &mut self.asked {
            asked.file = Some(match reply {
                Reply::File(file) => file,
                Reply::Ok | Reply::Refused => Err(NoFile::NoPicker),
            });
        }
    }

    /// Serves the view over the conduit `socket` in place of the last, in a new
    /// session, which waits for the shell's hello. The app's state stays.
    pub fn reconnect(&mut self, socket: OwnedFd) -> Result<(), Error> {
        self.link = Link::new(socket, Peer::Server)?;
        (self.flows, self.last_flow, self.wants) = (BTreeMap::new(), 0, None);
        (self.blobs, self.last_blob) = (BTreeMap::new(), 0);
        self.calls = self.calls.anew();
        Ok(())
    }

    /// Has the app look at what came from elsewhere, if it is to be [`woken`](crate::woken).
    pub fn look(&mut self) {
        self.looks = true;
    }

    /// How long until a turn is due though the shell sends nothing: for the app's next timer, or
    /// for it to look, or to get a file. Only while the shell sees the view.
    pub fn timeout(&self) -> Option<Duration> {
        let now = Instant::now();
        let at_once = self.looks || self.asked.as_ref().is_some_and(|asked| asked.file.is_some());
        let due = if at_once { Some(now) } else { self.due };
        Some(due.filter(|_| self.is_seen())?.saturating_duration_since(now))
    }

    fn is_seen(&self) -> bool {
        self.link.state.phase() == Phase::Active
    }

    /// Gives the app the file that came for it, or else runs its timers if they are due, or else
    /// takes the next message from the shell if one is there, or else has the app look if it is to,
    /// and sends what the app makes of it: breaks once the app exits. A turn takes one message, so S4
    /// checks each event against all that the app sent for those before it.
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
        let seen = self.is_seen();
        // First, for it to go to what the app asked before it came.
        let answered = self.asked.take_if(|asked| seen && asked.file.is_some());
        let turn = if let Some(Asked { endings, file: Some(file) }) = answered {
            self.give(&endings, file)
        } else if seen && self.due.is_some_and(|due| due <= Instant::now()) {
            self.due = None;
            self.session.tick().map_err(Error::Session).and_then(|turn| self.finish(turn))
        } else {
            match self.link.try_recv() {
                Ok(Some((message, Observe::Apply))) => self.answer(message),
                Ok(Some((Message::Event(event), Observe::DropStale))) => {
                    self.session.acknowledge(event.sequence).map_err(Error::Session).and_then(|turn| self.finish(turn))
                }
                Ok(None) if self.looks && seen => {
                    self.looks = false;
                    let turn = self.session.deliver_subscription(WOKEN, SubscriptionEvent::Tick);
                    turn.map_err(Error::Session).and_then(|turn| self.finish(turn))
                }
                Ok(Some(_) | None) => Ok(ControlFlow::Continue(())),
                Err(e) => Err(e),
            }
        };
        turn.map_err(|e| self.link.end(e))
    }

    /// Gives the app the `file` with one of the `endings`, or why there is none. It is closed if the
    /// app doesn't want it any more, or wants one with other endings.
    fn give(&mut self, endings: &Endings, file: Result<Chosen, NoFile>) -> Result<ControlFlow<()>, Error> {
        let wanted = self.wants.take_if(|wants| wants == endings);
        let (Some(files), Some(_)) = (&self.files, wanted) else {
            return Ok(ControlFlow::Continue(()));
        };
        files.put(file.map(Arc::new));
        let ends = EffectOutput::HostService(Ok(Value::Null));
        let turn = self.session.complete_effect(&EffectKey(Files::KEY.into()), ends);
        self.finish(turn.map_err(Error::Session)?)
    }

    fn answer(&mut self, message: Message) -> Result<ControlFlow<()>, Error> {
        let turn = match message {
            Message::ClientHello(hello) => Some(self.hello(&hello)?),
            Message::Event(event) => Some(self.session.event(event).map_err(Error::Session)?),
            Message::FlowAccept(accept) => self.accepted(accept)?,
            Message::FlowCredit(credit) => {
                if let Some(sending) = self.sending(credit.flow) {
                    sending.grant(credit.bytes);
                }
                self.send_on(credit.flow)?
            }
            // The shell never closes a flow, but S4 lets it: the session offers one of poses again.
            Message::FlowClose(close) => {
                self.flows.remove(&close.id);
                Some(self.closed(SubscriptionSource::Flow { flow: close.id })?)
            }
            Message::ResourceAccept(accept) => self.blob_accepted(accept)?,
            Message::ResourceClose(close) => {
                self.blobs.remove(&close.id);
                Some(self.closed(SubscriptionSource::Resource { resource: close.id })?)
            }
            Message::FacilityResult(answer) => self.said(answer)?,
            Message::Error(e) if e.fatal => return Err(Error::Failed(e)),
            Message::Goodbye { .. } => return Err(Error::Closed),
            _ => None,
        };
        turn.map_or(Ok(ControlFlow::Continue(())), |turn| self.finish(turn))
    }

    /// The turn the app makes of the end of `source`, a flow or a file.
    fn closed(&mut self, source: SubscriptionSource) -> Result<DocumentTurn, Error> {
        self.session.deliver_subscription(source, SubscriptionEvent::Closed).map_err(Error::Session)
    }

    /// Answers the shell's `hello` with [`LIMITS`], or the lower limits it states,
    /// and what it offers of the spatial extension; then the app starts, or, in a
    /// later session, goes on as it was. Either way the turn holds the whole
    /// document.
    fn hello(&mut self, hello: &ClientHello) -> Result<DocumentTurn, Error> {
        self.sessions += 1;
        let application =
            Identifier::new(APPLICATION).map_err(|_| Error::Encode(EncodeError::Invalid("application")))?;
        // S4 checked the hello's capabilities and grants.
        let bad = |_| Error::Protocol(StateError::BadHello);
        // An app that may have a world has one only once its view says so, and one that may speak is silent
        // until it does.
        let wants = capabilities(Offers { world: true, speech: true });
        let capabilities = Capabilities::negotiate(&hello.capabilities, &wants).map_err(bad)?;
        let grants = Grants::select(&hello.grants, &capabilities).map_err(bad)?;
        let reply = Message::ServerHello(ServerHello {
            application,
            session: self.sessions,
            resumed: false,
            limits: LIMITS.intersect(hello.limits),
            capabilities,
            grants,
        });
        self.send(&reply)?;
        let state = &self.link.state;
        self.session.set_negotiated(state.negotiated_capabilities(), state.negotiated_grants(), self.link.limits);
        self.session.set_view_context(ViewContext::new(hello.viewport.columns, hello.viewport.rows));
        let turn = match self.session.document() {
            Some(_) => self.session.control_epoch(),
            None => self.session.start(),
        };
        turn.map_err(Error::Session)
    }

    /// Sends what the app made in a turn, and in the turns its commands lead to:
    /// each message, once its whole document fits a message, before its
    /// commands. Keeps the app's next timer.
    fn finish(&mut self, turn: DocumentTurn) -> Result<ControlFlow<()>, Error> {
        let mut turns = VecDeque::from([turn]);
        for _ in 0..TURNS {
            let Some(turn) = turns.pop_front() else { break };
            if let Some(wait) = turn.wake_ms {
                self.due = Instant::now().checked_add(Duration::from_millis(wait.into()));
            }
            if let Some(message) = turn.message {
                if let (Message::Patch(_), Some(document)) = (&message, self.session.document()) {
                    let whole = s4_protocol::encode(&Message::Document(document.clone()), self.link.limits);
                    whole.map_err(|e| Error::encoding(e, "bytes in the whole document"))?;
                }
                self.send(&message)?;
            }
            for command in turn.commands {
                turns.extend(self.run(command)?);
            }
            match turn {
                DocumentTurn { failure: Some(why), .. } => return Err(Error::App(why)),
                DocumentTurn { exit: true, .. } => return Ok(ControlFlow::Break(())),
                DocumentTurn { .. } => {}
            }
        }
        match turns.is_empty() {
            true => Ok(ControlFlow::Continue(())),
            false => Err(Error::Turns),
        }
    }

    /// Runs a command of the app's: the turn it leads to, if any.
    fn run(&mut self, command: HostCommand) -> Result<Option<DocumentTurn>, Error> {
        match command {
            HostCommand::StartEffect { key, request: EffectRequest::OpenFlow { spec, parameters } }
                if spec.kind == spatial::pose_flow() || spec.kind.as_str() == FILE_BYTES =>
            {
                self.offer(key, spec, parameters)
            }
            HostCommand::StartEffect { key, request: EffectRequest::OfferResource(offer) } => {
                self.offer_blob(key, offer)
            }
            HostCommand::StartEffect { key, request: request @ EffectRequest::HostService { .. } }
                if key.0 == Files::KEY =>
            {
                let endings = self.files.as_ref().and_then(|files| files.asked(request)).ok_or(Error::Effect)?;
                self.wants = Some(endings);
                Ok(None)
            }
            HostCommand::StartEffect { key, request: EffectRequest::Facility { facility, operation, args } }
                if key.0 == say::KEY || key.0 == say::KEEP_KEY =>
            {
                self.say(FacilityCall { call: 0, facility, operation, args })
            }
            HostCommand::SendFlow { flow, bytes } => {
                match self.flows.get_mut(&flow) {
                    Some(Flow::Realtime(next)) => {
                        let sequence = *next;
                        *next = sequence.saturating_add(1);
                        let frame = self.link.frame(&Message::FlowData(FlowData { flow, sequence, bytes }))?;
                        // A realtime flow may lose a chunk.
                        let _ = self.link.frames.try_send(&frame)?;
                    }
                    Some(Flow::Reliable(sending)) => sending.push(bytes),
                    _ => {}
                }
                self.send_on(flow)
            }
            HostCommand::CloseFlow { flow, reason } => {
                match self.flows.get_mut(&flow) {
                    Some(Flow::Realtime(_)) => {
                        self.flows.remove(&flow);
                        self.close(flow, reason)?;
                    }
                    Some(Flow::Reliable(sending)) => sending.closes = Some(reason),
                    _ => {}
                }
                self.send_on(flow)
            }
            HostCommand::CancelEffect { key } => {
                if key.0 == Files::KEY {
                    self.wants = None;
                }
                if key.0 == say::KEY {
                    self.calls.forget();
                }
                if key.0 == say::KEEP_KEY {
                    self.calls.keeps.forget();
                }
                for flow in self.flows.values_mut() {
                    // A reliable one goes on to its end, as S4 has it.
                    if matches!(flow, Flow::Offered(offered, Reliability::Realtime) if *offered == key) {
                        *flow = Flow::Cancelled;
                    }
                }
                self.cancel_blob(&key).map(|()| None)
            }
            HostCommand::StartEffect { .. } | HostCommand::Focus(_) | HostCommand::SendPoses { .. } => {
                Err(Error::Effect)
            }
        }
    }

    /// Offers the flow of `spec` and `parameters` for the effect of `key`,
    /// or refuses it if the session has no room for another.
    fn offer(&mut self, key: EffectKey, spec: FlowSpec, parameters: Value) -> Result<Option<DocumentTurn>, Error> {
        let room = self.flows.len() < self.link.limits.max_open_flows.into();
        let Some(flow) = self.last_flow.checked_add(1).filter(|_| room) else {
            let refused = EffectOutput::Flow { id: 0, accepted: false };
            return self.session.complete_effect(&key, refused).map(Some).map_err(Error::Session);
        };
        let lane = LaneOffer {
            binding: Identifier::new(CONTROL_LANE).map_err(|_| Error::Encode(EncodeError::Invalid("lane")))?,
            parameters: Value::Null,
        };
        let reliability = spec.reliability;
        let offer = Message::FlowOffer(FlowOffer { flow, spec, parameters, lanes: vec![lane] });
        self.send(&offer)?;
        self.last_flow = flow;
        self.flows.insert(flow, Flow::Offered(key, reliability));
        Ok(None)
    }

    /// Takes the shell's answer to an offer: the turn the app makes of it, unless
    /// its effect ended since, when an accepted flow is closed at once.
    fn accepted(&mut self, FlowAccept { flow, selection }: FlowAccept) -> Result<Option<DocumentTurn>, Error> {
        let turn = match (self.flows.remove(&flow), selection) {
            (Some(Flow::Offered(key, reliability)), Some(selection)) => {
                let open = match reliability {
                    Reliability::Realtime => Flow::Realtime(0),
                    Reliability::Reliable => Flow::Reliable(Sending::new(selection)),
                };
                self.flows.insert(flow, open);
                self.session.accept_flow(&key, flow, selection.max_chunk)
            }
            (Some(Flow::Offered(key, _)), None) => {
                self.session.complete_effect(&key, EffectOutput::Flow { id: flow, accepted: false })
            }
            (Some(Flow::Cancelled), Some(_)) => return self.close(flow, "cancelled".into()).map(|()| None),
            // S4 takes one answer to an offer, so this flow is no open one.
            _ => return Ok(None),
        };
        turn.map(Some).map_err(Error::Session)
    }

    /// What is on its way over `flow`, if that is a reliable one.
    fn sending(&mut self, flow: FlowId) -> Option<&mut Sending> {
        match self.flows.get_mut(&flow)? {
            Flow::Reliable(sending) => Some(sending),
            _ => None,
        }
    }

    /// Closes the open flow `flow`, saying `reason`.
    fn close(&mut self, flow: FlowId, reason: String) -> Result<(), Error> {
        self.send(&Message::FlowClose(Close { id: flow, code: 0, reason }))
    }

    /// Sends `message`, waiting for room.
    fn send(&mut self, message: &Message) -> Result<(), Error> {
        let frame = self.link.frame(message)?;
        Ok(self.link.frames.send(&frame)?)
    }
}

impl AsFd for Server {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.link.as_fd()
    }
}
