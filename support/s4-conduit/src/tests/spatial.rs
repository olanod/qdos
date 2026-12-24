//! S4's spatial extension over a conduit: the hellos take it whole or not at all,
//! and pose flows move boxes without a document.

use std::time::Duration;

use s4_protocol::{
    Capabilities, ClientHello, Close, Document, FiniteF64, FlowData, FlowId, FlowOffer, FlowSelection, Grants,
    LaneOffer, Length, Limits, Object, Route, ServerHello,
    spatial::{
        self, Transform,
        poses::{self, MAX_CHUNK, Pose},
    },
};
use s4_rui::{Effect, EffectOutput, Id};

use super::*;
use crate::client::ANSWERS;

/// A volume of one box, which a pose flow turns a step at each turn, and every
/// millisecond while it spins, under buttons that change the volume, remove it,
/// and start or stop the spin, and a text of the pose flows refused it. Its
/// fallback says "a box". Its flows are one, and `extra` more of the same volume.
#[derive(Default)]
struct Turner {
    extra: usize,
    steps: u32,
    grown: bool,
    removed: bool,
    spinning: bool,
    refused: usize,
}

#[derive(Clone)]
enum Step {
    Answered,
    Refused,
    Turn,
    Grow,
    Remove,
    Spin,
}

fn volume_id() -> Id {
    Id::root("turner").child("volume")
}

fn cube_id() -> Id {
    volume_id().child("cube")
}

/// The box's pose after `steps` steps, a tenth of a radian each about y.
fn turned(steps: u32) -> Transform {
    let (sin, cos) = (steps as f32 * 0.05).sin_cos();
    Transform { rotation: [0.0, sin, 0.0, cos], ..Transform::IDENTITY }
}

impl App for Turner {
    type Message = Step;

    fn view(&self, _context: &ViewContext) -> View<Step> {
        let mut root = view::column().button("turn", Step::Turn).button("grow", Step::Grow);
        root = root.button("remove", Step::Remove).button("spin", Step::Spin).text(format!("refused {}", self.refused));
        if !self.removed {
            let extent = if self.grown { 3.0 } else { 2.0 };
            let cube = s4_rui::spatial::cuboid_at(cube_id(), [1.0; 3], 0x33_66ff);
            root = root
                .child(s4_rui::spatial::volume_at(volume_id(), [extent; 3]).cuboid(cube).fallback(view::text("a box")));
        }
        View::new(root)
    }

    fn start(&mut self, cx: &mut Cx<Step>) {
        let answered = |output| match output {
            EffectOutput::Flow { accepted: false, .. } => Step::Refused,
            _ => Step::Answered,
        };
        cx.effect(Effect::pose_flow("turn", volume_id(), answered));
        for extra in 0..self.extra {
            cx.effect(Effect::pose_flow(format!("turn {extra}"), volume_id(), answered));
        }
    }

    fn update(&mut self, step: Step, cx: &mut Cx<Step>) {
        match step {
            Step::Answered => cx.skip_redraw(),
            Step::Refused => self.refused += 1,
            Step::Turn => {
                self.steps += 1;
                // 10 ms of the app's time a step, slower than S4's pacing.
                let time = Duration::from_millis(10 * u64::from(self.steps));
                cx.send_poses(volume_id(), time, [(cube_id(), turned(self.steps))]);
            }
            Step::Grow => self.grown = true,
            Step::Remove => self.removed = true,
            Step::Spin => self.spinning = !self.spinning,
        }
    }

    fn subscriptions(&self) -> Subscriptions<Step> {
        match self.spinning {
            true => Subscriptions::new().timer("spin", 1, |_| Step::Turn),
            false => Subscriptions::new(),
        }
    }
}

/// What `client` takes of all it was sent.
pub(super) fn take(client: &mut Client) -> Vec<Received> {
    (0..16).filter_map(|_| client.try_recv().unwrap()).collect()
}

/// The poses of the Turner's box after `steps` steps, as the shell gets them.
fn poses(steps: u32) -> Received {
    let poses = vec![Pose { node: cube_id().as_raw(), transform: turned(steps) }];
    Received::Poses { volume: volume_id().as_raw(), poses }
}

fn rest() -> Received {
    Received::Rest(volume_id().as_raw())
}

/// A shell and the view of `turner`, connected, the Turner's pose flow accepted.
fn open(turner: Turner) -> (Client, Server) {
    let (mut client, mut server) = connect(turner);
    hello(&mut client, &mut server);
    assert_eq!(take(&mut client), [], "the offer");
    turn(&mut server);
    (client, server)
}

/// Whether `node` or a node under it is `test`.
fn has(node: &WidgetInstance, test: &dyn Fn(&WidgetInstance) -> bool) -> bool {
    test(node) || node.children.iter().any(|child| has(child, test))
}

fn is_volume(node: &WidgetInstance) -> bool {
    node.kind == spatial::widget_types()[0]
}

fn says_a_box(node: &WidgetInstance) -> bool {
    node.props.get("text") == Some(&Value::from("a box"))
}

/// The app and the shell take the extension whole: the app shows the volume, and
/// offers its flow.
#[test]
fn the_shell_takes_the_spatial_extension_whole() {
    let (mut client, mut server) = connect(Turner::default());
    let root = hello(&mut client, &mut server);
    assert_eq!(*client.link.state.negotiated_capabilities(), extension());
    assert_eq!(*client.link.state.negotiated_grants(), grants());
    assert!(has(&root, &is_volume) && !has(&root, &says_a_box));
    assert!(matches!(next(&mut client), Message::FlowOffer(_)));
}

/// A shell that offers none of the extension, or part of it, gets each volume's
/// fallback, and so does one with no room for flows; one that does not grant the
/// flow, or has no room for a pose in a chunk, gets the volume, at rest. No flow
/// is offered. The app's limits are the lower of its and the shell's.
#[test]
fn a_shell_without_the_whole_extension_gets_the_fallback_and_no_flow() {
    let part = Capabilities { extensions: spatial::widget_types().to_vec(), ..Capabilities::default() };
    let flowless = Limits { max_open_flows: 0, max_flow_chunk: 0, ..LIMITS };
    for (capabilities, grants, limits, shown) in [
        (Capabilities::default(), Grants::default(), LIMITS, false),
        (part, Grants::default(), LIMITS, false),
        (Capabilities::default(), Grants::default(), flowless, false),
        (extension(), Grants::default(), LIMITS, true),
        (extension(), grants(), flowless, true),
    ] {
        let (socket, app) = pair();
        let shell = Conduit::<Frame, Frame>::try_from(socket).unwrap();
        let mut server = Server::new(app, Turner::default()).unwrap();
        let viewport = Viewport { columns: 40, rows: 12, pixel_width: 640, pixel_height: 372 };
        let route = Route::root();
        let hello = ClientHello { application: None, route, limits, capabilities, grants, viewport, resume: None };
        shell.send(&Frame(s4_protocol::encode(&Message::ClientHello(hello), LIMITS).unwrap())).unwrap();
        turn(&mut server);
        let next = || decode(&shell.try_recv().unwrap().expect("a message").0, LIMITS).unwrap();
        let Message::ServerHello(welcome) = next() else { panic!("no hello") };
        assert_eq!((spatial::usable(&welcome.capabilities), welcome.limits), (shown, limits));
        let Message::Document(document) = next() else { panic!("no document") };
        assert_eq!((has(&document.root, &is_volume), has(&document.root, &says_a_box)), (shown, !shown));
        assert!(shell.try_recv().unwrap().is_none(), "a flow offered");
    }
}

/// A turn sends a pose, which the shell gets with no change of the document.
#[test]
fn poses_reach_the_shell_without_a_document() {
    let (mut client, mut server) = open(Turner::default());
    for steps in 1..=3 {
        press(&mut client, "turn");
        turn(&mut server);
        assert_eq!(take(&mut client), [poses(steps)]);
    }
}

/// A volume that changes has its flow closed, its boxes at rest, and the flow
/// offered again, which moves them again.
#[test]
fn a_volume_that_changes_has_its_flow_offered_again() {
    let (mut client, mut server) = open(Turner::default());
    press(&mut client, "grow");
    turn(&mut server);
    assert_eq!(take(&mut client), [Received::Document, rest()]);
    turn(&mut server);
    press(&mut client, "turn");
    turn(&mut server);
    assert_eq!(take(&mut client), [poses(1)]);
}

/// A volume that changes while its flow's offer is out has the flow closed once
/// accepted, and offered again.
#[test]
fn a_flow_whose_volume_changes_in_flight_is_offered_again() {
    let (mut client, mut server) = connect(Turner::default());
    hello(&mut client, &mut server);
    press(&mut client, "grow");
    turn(&mut server);
    assert_eq!(take(&mut client), [Received::Document], "the offer, and the volume grown");
    turn(&mut server);
    assert_eq!(take(&mut client), [rest()], "the flow closed, and offered again");
    turn(&mut server);
    press(&mut client, "turn");
    turn(&mut server);
    assert_eq!(take(&mut client), [poses(1)]);
}

/// A volume removed has its flow closed, and the app's poses go nowhere.
#[test]
fn a_volume_removed_has_its_flow_closed() {
    let (mut client, mut server) = open(Turner::default());
    press(&mut client, "remove");
    turn(&mut server);
    assert_eq!(take(&mut client), [Received::Document, rest()]);
    press(&mut client, "turn");
    turn(&mut server);
    assert_eq!(take(&mut client), []);
    assert!(client.link.frames.try_recv().unwrap().is_none());
}

/// A volume removed while its flow's offer is out has the offer cancelled: the
/// app closes the flow once the shell accepts it, and goes on without it.
#[test]
fn an_offer_cancelled_in_flight_is_closed_once_accepted() {
    let (mut client, mut server) = connect(Turner::default());
    hello(&mut client, &mut server);
    press(&mut client, "remove");
    turn(&mut server);
    assert_eq!(take(&mut client), [Received::Document], "the offer, and the volume removed");
    turn(&mut server);
    assert_eq!(take(&mut client), [rest()]);
    assert!(node(&client, "text", "refused 0").is_some(), "the app heard of the answer");
    press(&mut client, "turn");
    turn(&mut server);
    assert_eq!(take(&mut client), []);
    assert!(client.link.frames.try_recv().unwrap().is_none());
}

/// A flow the shell closes is offered again.
#[test]
fn a_flow_the_shell_closes_is_offered_again() {
    let (mut client, mut server) = open(Turner::default());
    let close = Message::FlowClose(Close { id: 1, code: 0, reason: "closed".into() });
    let frame = client.link.frame(&close).unwrap();
    client.link.frames.send(&frame).unwrap();
    turn(&mut server);
    let Message::FlowOffer(offer) = next(&mut client) else { panic!("no new offer") };
    assert_eq!((offer.flow, poses::volume_of(&offer.parameters)), (2, Some(volume_id().as_raw())));
}

/// Past the 17 flows a session may have open, counting offers not yet answered,
/// the app refuses an offer itself; the shell refuses the others of the volume.
/// The flow the shell took goes on.
#[test]
fn the_app_refuses_a_flow_past_the_limit() {
    let (mut client, mut server) = connect(Turner { extra: 17, ..Turner::default() });
    hello(&mut client, &mut server);
    take(&mut client);
    assert!(node(&client, "text", "refused 1").is_some(), "the app refused none");
    for _ in 0..17 {
        turn(&mut server);
    }
    take(&mut client);
    assert!(node(&client, "text", "refused 17").is_some());
    press(&mut client, "turn");
    turn(&mut server);
    assert_eq!(take(&mut client), [poses(1)]);
}

/// A new conduit is a new session, which offers the flow again.
#[test]
fn a_new_conduit_offers_the_flow_again() {
    let (_, mut server) = open(Turner::default());
    let (socket, view) = pair();
    let mut client = shell(socket);
    server.reconnect(view).unwrap();
    hello(&mut client, &mut server);
    assert_eq!(take(&mut client), [], "the offer");
    turn(&mut server);
    press(&mut client, "turn");
    turn(&mut server);
    assert_eq!(take(&mut client), [poses(1)]);
}

/// While the shell does not read, the conduit fills, and the app drops the
/// chunks it has no room for; the view and its flow go on.
#[test]
fn a_full_conduit_drops_chunks_and_the_view_goes_on() {
    let (mut client, mut server) = open(Turner::default());
    press(&mut client, "spin");
    turn(&mut server);
    assert_eq!(take(&mut client), []);
    // The kernel's least, room for a few datagrams.
    net::sockopt::set_socket_send_buffer_size(&server, 0).unwrap();
    for _ in 0..50 {
        thread::sleep(server.timeout().expect("the spin"));
        turn(&mut server);
    }
    let mut chunks = 0;
    while let Some(frame) = client.link.frames.try_recv().unwrap() {
        assert!(matches!(client.link.receive(&frame.0).unwrap().0, Message::FlowData(_)));
        chunks += 1;
    }
    assert!((1..50).contains(&chunks), "{chunks} of 50 chunks went");
    // The press that stops the spin goes between its steps.
    press(&mut client, "spin");
    while server.timeout().is_some() {
        turn(&mut server);
        take(&mut client);
    }
    press(&mut client, "turn");
    turn(&mut server);
    let volume = volume_id().as_raw();
    assert!(matches!(take(&mut client)[..], [Received::Poses { volume: moved, .. }] if moved == volume));
}

/// A session whose frames pass through the test, which keeps them.
pub(super) struct Relayed {
    pub client: Client,
    server: Server,
    shell_end: Conduit<Frame, Frame>,
    app_end: Conduit<Frame, Frame>,
    pub from_app: Vec<Vec<u8>>,
    pub from_shell: Vec<Vec<u8>>,
}

impl Relayed {
    pub fn new<A: App + Send>(app: A) -> Relayed {
        let ((socket, shell_end), (app_end, view)) = (pair(), pair());
        let [shell_end, app_end] = [shell_end, app_end].map(|end| Conduit::try_from(end).unwrap());
        let (client, server) = (shell(socket), Server::new(view, app).unwrap());
        Relayed { client, server, shell_end, app_end, from_app: Vec::new(), from_shell: Vec::new() }
    }

    /// Passes on what the shell sent, turns the app, and passes on what it sent: what the shell
    /// takes of that.
    pub fn step(&mut self) -> Vec<Received> {
        while let Some(frame) = self.shell_end.try_recv().unwrap() {
            self.app_end.send(&frame).unwrap();
            self.from_shell.push(frame.0);
        }
        turn(&mut self.server);
        while let Some(frame) = self.app_end.try_recv().unwrap() {
            self.shell_end.send(&frame).unwrap();
            self.from_app.push(frame.0);
        }
        take(&mut self.client)
    }
}

/// A Turner's session: the hellos, the document and the offer; the flow accepted; a turn's
/// poses; the volume grown, its flow closed and offered again, and accepted.
fn session() -> Relayed {
    let mut session = Relayed::new(Turner::default());
    assert_eq!(session.step(), [Received::Document]);
    session.step();
    press(&mut session.client, "turn");
    assert_eq!(session.step(), [poses(1)]);
    press(&mut session.client, "grow");
    assert_eq!(session.step(), [Received::Document, rest()]);
    session.step();
    session
}

/// Datagrams at a shell along a session with pose flows: random bytes, and the
/// app's frames changed. Taking them never panics.
#[test]
fn arbitrary_datagrams_with_flows_at_the_shell_never_panic() {
    hostile_at_the_shell(&session().from_app);
}

/// Datagrams at an app along a session with pose flows: random bytes, and the
/// shell's frames changed. Taking them never panics.
#[test]
fn arbitrary_datagrams_with_flows_at_the_app_never_panic() {
    hostile_at_the_app(&session().from_shell, Turner::default);
}

// The shell against an app driven by hand, which breaks the rules an honest app
// keeps, and sends a document of a column, a volume of one box, and a text.

const VOLUME: NodeId = 2;
const BOX: NodeId = 3;
const TEXT: NodeId = 4;

fn floats(values: &[f64]) -> Value {
    Value::Array(values.iter().map(|&value| Value::Float(FiniteF64::new(value).unwrap())).collect())
}

pub(super) fn core(kind: &str, node: NodeId) -> WidgetInstance {
    WidgetInstance::leaf(node, TypeRef::new(Identifier::new(kind).unwrap(), 1).unwrap())
}

/// The document `document`, at its first revision.
fn scene(document: u64) -> Document {
    let [volume_kind, box_kind] = spatial::widget_types();
    let mut cube = WidgetInstance::leaf(BOX, box_kind);
    cube.props.insert("size".into(), floats(&[1.0; 3]));
    cube.props.insert("color".into(), Value::from(0x33_66ffu32));
    let mut volume = WidgetInstance::leaf(VOLUME, volume_kind);
    volume.props.insert("extent".into(), floats(&[2.0; 3]));
    volume.props.insert("anchor".into(), "world".into());
    volume.layout.width = Length::Units(FiniteF64::new(40.0).unwrap());
    volume.layout.height = Length::Units(FiniteF64::new(14.0).unwrap());
    volume.children.push(cube);
    let mut text = core("s4.text", TEXT);
    text.props.insert("text".into(), "a box".into());
    let mut root = core("s4.column", 1);
    root.children.extend([volume, text]);
    Document { document, route: Route::root(), revision: 1, input_ack: 0, root: Box::new(root), focus: None }
}

/// The app's end of a conduit, driven by hand.
pub(super) struct Script(pub Conduit<Frame, Frame>);

/// A shell and an app driven by hand, which has said hello with the extension,
/// and sent its document.
fn script() -> (Client, Script) {
    script_of(scene(1))
}

/// Likewise, with the document `document`.
pub(super) fn script_of(document: Document) -> (Client, Script) {
    let (socket, app) = pair();
    let mut client = shell(socket);
    let script = Script(Conduit::try_from(app).unwrap());
    script.0.try_recv().unwrap().expect("the hello");
    script.say(&Message::ServerHello(ServerHello {
        application: Identifier::new("test").unwrap(),
        session: 1,
        resumed: false,
        limits: LIMITS,
        capabilities: extension(),
        grants: grants(),
    }));
    script.say(&Message::Document(document));
    assert_eq!(take(&mut client), [Received::Document]);
    (client, script)
}

impl Script {
    pub fn say(&self, message: &Message) {
        self.0.send(&Frame(s4_protocol::encode(message, LIMITS).unwrap())).unwrap();
    }

    /// Offers a pose flow `flow` bound to `node`.
    fn offers(&self, flow: FlowId, node: NodeId) {
        let lanes = vec![LaneOffer { binding: Identifier::new(CONTROL_LANE).unwrap(), parameters: Value::Null }];
        let parameters = poses::parameters(node);
        self.say(&Message::FlowOffer(FlowOffer { flow, spec: poses::spec(), parameters, lanes }));
    }

    /// The shell's answer to the offer of `flow`, which has come: what it selects.
    fn answer(&self, flow: FlowId) -> Option<FlowSelection> {
        let answer = decode(&self.0.try_recv().unwrap().expect("no answer").0, LIMITS).unwrap();
        let Message::FlowAccept(accept) = answer else { panic!("{answer:?}") };
        assert_eq!(accept.flow, flow);
        accept.selection
    }

    /// Offers a pose flow `flow` bound to `node`: what the shell selects of it.
    fn offer(&self, client: &mut Client, flow: FlowId, node: NodeId) -> Option<FlowSelection> {
        self.offers(flow, node);
        assert_eq!(client.try_recv().unwrap(), None);
        self.answer(flow)
    }

    /// Sends `bytes` on `flow` at `sequence`: what the shell makes of them.
    fn chunk(
        &self,
        client: &mut Client,
        flow: FlowId,
        sequence: u64,
        bytes: Vec<u8>,
    ) -> Result<Option<Received>, Error> {
        self.say(&Message::FlowData(FlowData { flow, sequence, bytes }));
        client.try_recv()
    }

    /// Closes `flow`: what the shell makes of it.
    fn close(&self, client: &mut Client, flow: FlowId) -> Option<Received> {
        self.say(&Message::FlowClose(Close { id: flow, code: 0, reason: "volume changed".into() }));
        client.try_recv().unwrap()
    }
}

/// A chunk of a pose of each of `nodes`, turned by its place.
fn chunk(nodes: &[NodeId]) -> Vec<u8> {
    let poses: Vec<Pose> = (1..).zip(nodes).map(|(steps, &node)| Pose { node, transform: turned(steps) }).collect();
    poses::encode(0, &poses, MAX_CHUNK).unwrap()
}

fn moved(steps: &[u32]) -> Received {
    let poses = steps.iter().map(|&steps| Pose { node: BOX, transform: turned(steps) }).collect();
    Received::Poses { volume: VOLUME, poses }
}

/// The shell takes one flow of a volume, of the largest chunks, on the
/// conduit's lane, and refuses an offer at a node that is no volume, and a
/// second at a volume.
#[test]
fn the_shell_takes_one_flow_a_volume() {
    let (mut client, script) = script();
    for (flow, node) in [(1, TEXT), (2, BOX), (3, 99)] {
        assert_eq!(script.offer(&mut client, flow, node), None, "an offer at {node}");
    }
    let selected = FlowSelection { lane: 0, max_chunk: MAX_CHUNK, initial_credit: 0 };
    assert_eq!(script.offer(&mut client, 4, VOLUME), Some(selected));
    assert_eq!(script.offer(&mut client, 5, VOLUME), None, "a second flow");
    assert_eq!(script.chunk(&mut client, 4, 0, chunk(&[BOX])).unwrap(), Some(moved(&[1])));
}

/// An answer the socket has no room for goes once it has room. An app that offers more
/// while many wait ends the session.
#[test]
fn answers_wait_for_room() {
    let (mut client, script) = script();
    let fill = |client: &mut Client| while client.link.frames.try_send(&Frame(Vec::new())).unwrap() == TrySend::Sent {};
    let empty = |script: &Script| while script.0.try_recv().unwrap().is_some_and(|frame| frame.0.is_empty()) {};
    fill(&mut client);
    script.offers(1, VOLUME);
    assert_eq!(client.try_recv().unwrap(), None);
    empty(&script);
    assert!(script.0.try_recv().unwrap().is_none(), "an answer while the socket was full");
    assert_eq!(client.try_recv().unwrap(), None);
    assert!(script.answer(1).is_some());

    fill(&mut client);
    let last = 2 + ANSWERS as FlowId;
    for flow in 2..last {
        script.offers(flow, TEXT);
        assert_eq!(client.try_recv().unwrap(), None);
    }
    script.offers(last, TEXT);
    let ended = client.try_recv();
    assert!(matches!(ended, Err(Error::Protocol(StateError::Limit))), "{ended:?}");
}

/// Of a chunk, the poses of the volume's boxes count, and one of only others
/// changes nothing.
#[test]
fn poses_of_nodes_not_boxes_of_the_volume_are_skipped() {
    let (mut client, script) = script();
    script.offer(&mut client, 1, VOLUME).unwrap();
    let mixed = chunk(&[TEXT, BOX, 99, VOLUME, 1, BOX]);
    assert_eq!(script.chunk(&mut client, 1, 0, mixed).unwrap(), Some(moved(&[2, 6])));
    assert_eq!(script.chunk(&mut client, 1, 1, chunk(&[TEXT, VOLUME])).unwrap(), None);
    assert_eq!(script.chunk(&mut client, 1, 2, chunk(&[])).unwrap(), None);
}

/// Once the volume changes, the shell drops the flow's chunks until the app
/// closes it, and takes a new flow of it.
#[test]
fn the_shell_drops_chunks_once_a_volume_changes_until_its_flow_closes() {
    let (mut client, script) = script();
    script.offer(&mut client, 1, VOLUME).unwrap();
    assert_eq!(script.chunk(&mut client, 1, 0, chunk(&[BOX])).unwrap(), Some(moved(&[1])));
    let extent = Object::from(vec![("extent".into(), floats(&[3.0; 3]))]);
    let ops = vec![PatchOp::SetProps { node: VOLUME, props: extent, remove: Vec::new() }];
    script.say(&Message::Patch(Patch { document: 1, base_revision: 1, revision: 2, input_ack: 0, ops, focus: None }));
    assert_eq!(client.try_recv().unwrap(), Some(Received::Document));
    assert_eq!(script.chunk(&mut client, 1, 1, chunk(&[BOX])).unwrap(), None, "a chunk of the volume before");
    assert_eq!(script.offer(&mut client, 2, VOLUME), None, "a flow before the last closed");
    assert_eq!(script.close(&mut client, 1), Some(Received::Rest(VOLUME)));
    assert!(script.offer(&mut client, 3, VOLUME).is_some());
    assert_eq!(script.chunk(&mut client, 3, 0, chunk(&[BOX])).unwrap(), Some(moved(&[1])));
}

/// A new document, even one alike, drops the chunks of the flows of the one
/// before until they close.
#[test]
fn the_shell_drops_chunks_once_the_document_is_another() {
    let (mut client, script) = script();
    script.offer(&mut client, 1, VOLUME).unwrap();
    script.say(&Message::Document(scene(2)));
    assert_eq!(client.try_recv().unwrap(), Some(Received::Document));
    assert_eq!(script.chunk(&mut client, 1, 0, chunk(&[BOX])).unwrap(), None, "a chunk of the document before");
    assert_eq!(script.close(&mut client, 1), Some(Received::Rest(VOLUME)));
}

/// A chunk from `random`: random bytes, or poses of the scene's nodes and others,
/// in bounds or not, maybe cut or changed.
fn hostile_chunk(random: &mut impl FnMut() -> u64) -> Vec<u8> {
    if random().is_multiple_of(4) {
        return (0..random() % 4200).map(|_| random() as u8).collect();
    }
    let mut bytes = random().to_le_bytes().to_vec();
    for _ in 0..random() % 90 {
        let node = [VOLUME, BOX, TEXT, random()][random() as usize % 4];
        bytes.extend_from_slice(&node.to_le_bytes());
        let transform = match random() % 2 {
            0 => turned(random() as u32).to_array(),
            _ => [(); 10].map(|_| f32::from_bits(random() as u32)),
        };
        transform.iter().for_each(|value| bytes.extend_from_slice(&value.to_le_bytes()));
    }
    if random().is_multiple_of(3) { mutated(&bytes, random) } else { bytes }
}

/// 20,000 hostile pose chunks, and flow data out of S4's rules, at shells that
/// took a flow: taking them never panics. A chunk out of S4's rules ends its
/// session, and the next goes to another.
#[test]
fn hostile_pose_chunks_at_the_shell_never_panic() {
    let mut random = randoms();
    let (mut moved, mut chunks) = (0, 0);
    while chunks < 20_000 {
        let (mut client, script) = script();
        script.offer(&mut client, 1, VOLUME).unwrap();
        for at in 0.. {
            if chunks == 20_000 {
                break;
            }
            chunks += 1;
            let (flow, sequence) = match random() % 32 {
                0 => (random() % 3, at),
                1 => (1, random()),
                _ => (1, at),
            };
            match script.chunk(&mut client, flow, sequence, hostile_chunk(&mut random)) {
                Ok(Some(Received::Poses { .. })) => moved += 1,
                Ok(_) => {}
                Err(_) => break,
            }
        }
    }
    assert!(moved > 2000, "only {moved} chunks moved a box: the generator misses the valid ones");
}
