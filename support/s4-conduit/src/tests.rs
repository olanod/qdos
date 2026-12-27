use std::{
    iter,
    ops::ControlFlow,
    os::fd::OwnedFd,
    slice,
    sync::mpsc::{Receiver, Sender, channel},
    thread,
    time::Duration,
};

use models::{Detail, Group, Material, Model, Part, Placed, Pose};
use qdos::{
    SystemEnd, ToUser, Update,
    conduits::{Datagram, TrySend},
};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    net::{self, AddressFamily, SendFlags, SocketFlags, SocketType, socketpair},
    time::{ClockId, clock_gettime},
};
use s4_protocol::{
    Document, Message, NodeId, Patch, PatchOp, ServerHello, TypeRef, UiEvent, Value, Viewport, WidgetInstance, decode,
};
use s4_rui::{App, Command, Cx, ListItem, Subscriptions, View, ViewContext, view};

use super::*;
use crate::{
    panel::{Place, main_menu, stands, system, tab, tabbed},
    world::{Body, Move, Plays, Pull, Seen, TIMES, WAY, ahead, arrives, fades, goes, pulled, thing, without_floor},
};

mod blobs;
mod files;
mod say;
mod spatial;

/// A count with a + button, a button that adds 40 KB of text, and one that hides
/// itself, last, so that no node takes its id.
#[derive(Default)]
struct Counter {
    count: i64,
    hidden: bool,
    texts: usize,
}

#[derive(Clone)]
enum Msg {
    Add,
    Hide,
    Grow,
}

impl App for Counter {
    type Message = Msg;

    fn view(&self, _context: &ViewContext) -> View<Msg> {
        let mut root = view::column().text(format!("count {}", self.count)).button("+", Msg::Add);
        for _ in 0..self.texts {
            root = root.text("x".repeat(40_000));
        }
        root = root.button("grow", Msg::Grow);
        if !self.hidden {
            root = root.button("hide", Msg::Hide);
        }
        View::new(root)
    }

    fn update(&mut self, msg: Msg, _cx: &mut Cx<Msg>) {
        match msg {
            Msg::Add => self.count += 1,
            Msg::Hide => self.hidden = true,
            Msg::Grow => self.texts += 1,
        }
    }
}

/// The last count another thread told, once the app looks.
struct Told {
    told: Receiver<i64>,
    count: i64,
}

impl App for Told {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> View<()> {
        View::new(view::text(format!("count {}", self.count)))
    }

    fn update(&mut self, _look: (), _cx: &mut Cx<()>) {
        self.count = self.told.try_iter().last().unwrap_or(self.count);
    }

    fn subscriptions(&self) -> Subscriptions<()> {
        Subscriptions::new().with(woken(|| ()))
    }
}

/// A list of twelve, as the demo's, and the item selected.
#[derive(Default)]
struct List(u64);

impl App for List {
    type Message = u64;

    fn view(&self, _context: &ViewContext) -> View<u64> {
        let items = (0..12).map(|i| ListItem::new(format!("item {i}"))).collect();
        let list = view::list(items, |i| i).selected(self.0).build();
        View::new(view::column().child(list).text(format!("selected: item {}", self.0)))
    }

    fn update(&mut self, selected: u64, _cx: &mut Cx<u64>) {
        self.0 = selected;
    }
}

/// The times its timer went off, every millisecond.
#[derive(Default)]
struct Clock(u32);

impl App for Clock {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> View<()> {
        View::new(view::text(format!("ticks {}", self.0)))
    }

    fn update(&mut self, _tick: (), _cx: &mut Cx<()>) {
        self.0 += 1;
    }

    fn subscriptions(&self) -> Subscriptions<()> {
        Subscriptions::new().timer("tick", 1, |_| ())
    }
}

/// Rows, each a button labelled delete that removes it, under a text that names
/// the rows left. S4 gives a node an id by its place: once a row goes, the next
/// row's button takes its id.
struct Deletes(Vec<u32>);

impl App for Deletes {
    type Message = u32;

    fn view(&self, _context: &ViewContext) -> View<u32> {
        let column = view::column().text(format!("rows {:?}", self.0));
        View::new(self.0.iter().fold(column, |column, &row| column.button("delete", row)))
    }

    fn update(&mut self, row: u32, _cx: &mut Cx<u32>) {
        self.0.retain(|&r| r != row);
    }
}

/// A list of rows where selecting one removes it.
struct Picks(Vec<u32>);

impl App for Picks {
    type Message = u64;

    fn view(&self, _context: &ViewContext) -> View<u64> {
        let items = self.0.iter().map(|&row| ListItem::new(format!("row {row}")).key(row)).collect();
        View::new(view::list(items, |i| i))
    }

    fn update(&mut self, index: u64, _cx: &mut Cx<u64>) {
        self.0.remove(index as usize);
    }
}

/// A field, the text typed in it, and a button that appends a note after them.
#[derive(Default)]
struct Notes {
    typed: String,
    notes: usize,
}

#[derive(Clone)]
enum Edit {
    Type(String),
    Add,
}

impl App for Notes {
    type Message = Edit;

    fn view(&self, _context: &ViewContext) -> View<Edit> {
        let column = view::column().text(format!("typed {}", self.typed)).field(&self.typed, Edit::Type);
        View::new((0..self.notes).fold(column.button("note", Edit::Add), |column, n| column.text(format!("note {n}"))))
    }

    fn update(&mut self, edit: Edit, _cx: &mut Cx<Edit>) {
        match edit {
            Edit::Type(text) => self.typed = text,
            Edit::Add => self.notes += 1,
        }
    }
}

/// A count with a + button, under a command, save, that is disabled.
#[derive(Default)]
struct Disabled(i64);

impl App for Disabled {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> View<()> {
        let save = Command::new("save", "Save", ()).unwrap().enabled(false);
        let root = view::column().text(format!("count {}", self.0)).button("+", ());
        View::new(root.command(save).unwrap())
    }

    fn update(&mut self, _add: (), _cx: &mut Cx<()>) {
        self.0 += 1;
    }
}

/// A count with a + button, under a link.
#[derive(Default)]
struct Linked(i64);

impl App for Linked {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> View<()> {
        View::new(view::column().link("Notes", "s4:/notes").text(format!("count {}", self.0)).button("+", ()))
    }

    fn update(&mut self, _add: (), _cx: &mut Cx<()>) {
        self.0 += 1;
    }
}

/// A checkbox that stays checked once it is: the app refuses to clear it.
#[derive(Default)]
struct Latch(bool);

impl App for Latch {
    type Message = bool;

    fn view(&self, _context: &ViewContext) -> View<bool> {
        View::new(view::column().child(view::checkbox("latch", self.0, |checked| checked)))
    }

    fn update(&mut self, checked: bool, _cx: &mut Cx<bool>) {
        self.0 |= checked;
    }
}

/// How many columns and lines its view has.
struct Size;

impl App for Size {
    type Message = ();

    fn view(&self, context: &ViewContext) -> View<()> {
        View::new(view::text(format!("{} by {}", context.columns(), context.rows())))
    }

    fn update(&mut self, _none: (), _cx: &mut Cx<()>) {}
}

/// Whether it has a world, which it shows and tells, without a floor and with a tree in it, and a button that
/// changes that.
struct Garden(bool);

impl Garden {
    /// A model of two groups, each of a triangle, one of them twice.
    fn tree() -> (Model, [Group; 3]) {
        let [leaf, trunk] = [0, 9].map(|green| {
            let corner = |at| models::Corner { at, normal: [0.0, 0.0, 1.0], color: [0, green, 0], open: 255 };
            Group {
                corners: [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]].map(corner).into(),
                triangles: vec![[0, 1, 2]],
            }
        });
        let groups = [leaf.clone(), trunk, leaf];
        let placed = groups.each_ref().map(|group| Placed {
            group: models::name(&group.write().unwrap()),
            part: 0,
            material: Material::Satin,
            detail: Detail::High,
        });
        let part = Part { parent: None, rest: Pose::IDENTITY, role: None };
        (Model { parts: vec![part], groups: placed.into(), screens: vec![], clips: vec![] }, groups)
    }

    fn larger(mut model: Model) -> Model {
        model.parts[0].rest.scale = [2.0; 3];
        model
    }

    const POSE: Pose = Pose { at: [1.0, -1.2, -3.0], turn: [0.0, 1.0, 0.0, 0.0], scale: [0.5; 3] };
    /// From where its world is seen.
    const SEEN: Pose = Pose { at: [0.0, -2.0, 0.5], scale: [0.25; 3], ..Garden::POSE };
    const HELD: (f64, Duration) = (-2.25, Duration::from_millis(40));
}

impl App for Garden {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> View<()> {
        let page = view::column().text(format!("outside: {}", self.0)).button("go", ());
        let (model, groups) = Garden::tree();
        let tree = Body::new(&model, &groups.each_ref()).unwrap();
        // It has the same groups.
        let later = ahead(&Body::new(&Garden::larger(model), &groups.each_ref()).unwrap()).unwrap();
        // The second is nowhere, and held in no clip.
        let nowhere = Pose { at: [f32::NAN; 3], ..Garden::POSE };
        let [tree, nowhere] = [Garden::POSE, nowhere].map(|pose| thing(&tree, pose).unwrap());
        // No clip has a name as long as the second, which comes cut.
        let sign = view::text("the oak");
        let tree = tree.clip("bow").then(&"sway".repeat(9)).again(7).screen("sign", sign).columns(40);
        let tree = tree.at(-1e7, Duration::from_secs(9));
        let things = [tree.in_sky(), nowhere.at(Garden::HELD.0, Garden::HELD.1)];
        View::new(if self.0 {
            // Longer than it may take.
            let world = fades(without_floor().unwrap(), Garden::SEEN, Duration::from_secs(9));
            page.child(things.into_iter().fold(world.child(later), |world, thing| world.child(thing)))
        } else {
            page
        })
    }

    fn update(&mut self, _go: (), _cx: &mut Cx<()>) {
        self.0 = !self.0;
    }
}

/// Two connected ends of a conduit.
fn pair() -> (OwnedFd, OwnedFd) {
    socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap()
}

const VIEWPORT: Viewport = Viewport { columns: 40, rows: 12, pixel_width: 640, pixel_height: 372 };

/// A shell over `socket`, its hello sent.
fn shell(socket: OwnedFd) -> Client {
    Client::connect(socket, VIEWPORT, Offers::default()).unwrap()
}

/// A shell and an app's view, connected, the shell's hello sent.
fn connect<A: App + Send>(app: A) -> (Client, Server) {
    let (client, view) = pair();
    (shell(client), Server::new(view, app).unwrap())
}

/// One turn of `server`, which goes on.
fn turn(server: &mut Server) {
    assert_eq!(server.turn().unwrap(), ControlFlow::Continue(()));
}

/// The next message `client` has, reduced.
fn next(client: &mut Client) -> Message {
    let frame = client.link.frames.try_recv().unwrap().expect("a message");
    client.link.receive(&frame.0).unwrap();
    decode(&frame.0, LIMITS).unwrap()
}

/// The next message `client` has, a patch.
fn patch(client: &mut Client) -> Patch {
    let Message::Patch(patch) = next(client) else { panic!("no patch") };
    patch
}

/// The next message `client` has, a patch that changes nothing but acknowledges
/// event `sequence`: what the app sends for a stale event it drops.
fn dropped(client: &mut Client, sequence: u64) {
    let patch = patch(client);
    assert_eq!((patch.input_ack, patch.ops.len()), (sequence, 0));
}

/// The ServerHello and the whole document, `client` having said hello to `server`.
fn hello(client: &mut Client, server: &mut Server) -> Box<WidgetInstance> {
    turn(server);
    assert!(matches!(next(client), Message::ServerHello(_)));
    let Message::Document(document) = next(client) else { panic!("no document") };
    assert_eq!(document.input_ack, 0);
    document.root
}

/// The node of `client`'s document whose `prop` is `text`.
fn node(client: &Client, prop: &str, text: &str) -> Option<NodeId> {
    fn find(node: &WidgetInstance, prop: &str, text: &str) -> Option<NodeId> {
        match node.props.get(prop) {
            Some(Value::Text(t)) if t == text => Some(node.id),
            _ => node.children.iter().find_map(|child| find(child, prop, text)),
        }
    }
    find(&client.documents().document()?.root, prop, text)
}

fn button(client: &Client, label: &str) -> NodeId {
    node(client, "label", label).unwrap_or_else(|| panic!("no button {label}"))
}

/// Sends `event`, bound to what `client` draws from now: its sequence.
fn send(client: &mut Client, event: UiEvent) -> u64 {
    let drawn = client.drawing().unwrap();
    client.try_send(event, drawn).unwrap().expect("no room")
}

fn press(client: &mut Client, label: &str) {
    let node = button(client, label);
    send(client, UiEvent::Activate { node });
}

/// Selects the item at `index` of `list`.
fn select(client: &mut Client, list: NodeId, index: u64) {
    let name = Identifier::new("selected").unwrap();
    send(client, UiEvent::Action { node: list, name, value: Value::from(index) });
}

/// The count `client`'s document shows.
fn count(client: &Client) -> i64 {
    (0..100).find(|n| node(client, "text", &format!("count {n}")).is_some()).expect("a count")
}

/// What `client` takes of all it was sent.
fn take(client: &mut Client) -> Vec<Received> {
    (0..16).filter_map(|_| client.try_recv().unwrap()).collect()
}

/// Reduces what `client` is sent, waiting for it, until `done`.
fn until(client: &mut Client, done: impl Fn(&Client) -> bool) {
    let timeout = Timespec { tv_sec: 5, tv_nsec: 0 };
    while !done(client) {
        assert_eq!(poll(&mut [PollFd::new(client, PollFlags::IN)], Some(&timeout)).unwrap(), 1, "nothing came");
        client.try_recv().unwrap();
    }
}

/// A session whose frames pass through the test, which keeps them.
struct Relayed {
    client: Client,
    server: Server,
    shell_end: Conduit<Frame, Frame>,
    app_end: Conduit<Frame, Frame>,
    from_app: Vec<Vec<u8>>,
    from_shell: Vec<Vec<u8>>,
}

impl Relayed {
    fn new<A: App + Send>(app: A) -> Relayed {
        let ((socket, shell_end), (app_end, view)) = (pair(), pair());
        let [shell_end, app_end] = [shell_end, app_end].map(|end| Conduit::try_from(end).unwrap());
        let (client, server) = (shell(socket), Server::new(view, app).unwrap());
        Relayed { client, server, shell_end, app_end, from_app: Vec::new(), from_shell: Vec::new() }
    }

    /// Passes on what the shell sent, turns the app, and passes on what it sent: what the shell
    /// takes of that.
    fn step(&mut self) -> Vec<Received> {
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

fn core(kind: &str, node: NodeId) -> WidgetInstance {
    WidgetInstance::leaf(node, TypeRef::new(Identifier::new(kind).unwrap(), 1).unwrap())
}

/// The app's end of a conduit, driven by hand.
struct Script(Conduit<Frame, Frame>);

/// A shell and an app driven by hand, which has said hello with the extension, and sent `document`.
fn script_of(document: Document) -> (Client, Script) {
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
        grants: grants(Offers::default()),
    }));
    script.say(&Message::Document(document));
    assert_eq!(take(&mut client), [Received::Document]);
    (client, script)
}

impl Script {
    fn say(&self, message: &Message) {
        self.0.send(&Frame(s4_protocol::encode(message, LIMITS).unwrap())).unwrap();
    }
}

#[test]
fn a_message_of_the_most_bytes_fits_a_datagram() {
    let len = LIMITS.max_frame_bytes as usize;
    assert!(Datagram::new(&Frame(vec![0; len])).is_ok());
    assert!(Datagram::new(&Frame(vec![0; len + 1])).is_err());
}

#[test]
fn the_shell_says_hello_and_gets_the_document() {
    let (mut client, mut server) = connect(Counter::default());
    assert_eq!(client.drawing(), None, "a drawing before the document");
    let root = hello(&mut client, &mut server);
    assert_eq!(client.documents().document().map(|d| &d.root), Some(&root));
    assert_eq!(count(&client), 0);
}

#[test]
fn an_activation_is_answered_with_a_patch_that_acknowledges_it() {
    let (mut client, mut server) = connect(Counter::default());
    hello(&mut client, &mut server);
    press(&mut client, "+");
    turn(&mut server);
    assert_eq!(patch(&mut client).input_ack, 1);
    assert_eq!(count(&client), 1);
}

/// A patch that only acknowledges an event, such as a focus report, is taken in
/// but changes nothing drawn.
#[test]
fn an_acknowledgement_alone_is_no_change() {
    let (mut client, mut server) = connect(Counter::default());
    hello(&mut client, &mut server);
    let node = button(&client, "+");
    send(&mut client, UiEvent::Focus { node: Some(node) });
    turn(&mut server);
    assert_eq!(client.try_recv().unwrap(), None);
    assert_eq!(client.acknowledged(), 1);
}

/// The app takes a toggle, then refuses one: both are acknowledged, and the
/// document keeps the box checked.
#[test]
fn a_refused_toggle_is_acknowledged_and_changes_nothing() {
    let (mut client, mut server) = connect(Latch::default());
    let latch = hello(&mut client, &mut server).children[0].id;
    for (checked, received) in [(true, Some(Received::Document)), (false, None)] {
        let name = Identifier::new("s4.toggle").unwrap();
        let sequence = send(&mut client, UiEvent::Action { node: latch, name, value: Value::Bool(checked) });
        assert!(client.acknowledged() < sequence);
        turn(&mut server);
        assert_eq!(client.try_recv().unwrap(), received);
        assert_eq!(client.acknowledged(), sequence);
        let document = client.documents().document().unwrap();
        assert_eq!(document.root.children[0].props.get("checked"), Some(&Value::Bool(true)));
    }
}

/// An event the full conduit has no room for never reaches the app, and the next
/// one skips its sequence.
#[test]
fn an_event_with_no_room_is_not_sent() {
    let (mut client, mut server) = connect(Counter::default());
    hello(&mut client, &mut server);
    let drawn = client.drawing().unwrap();
    let focus = |client: &mut Client| client.try_send(UiEvent::Focus { node: None }, drawn).unwrap();
    let full = (1..10_000).find(|&sequence| focus(&mut client) != Some(sequence)).expect("always room");
    for _ in 1..full {
        turn(&mut server);
        assert_eq!(client.try_recv().unwrap(), None);
    }
    assert_eq!(client.acknowledged(), full - 1);
    assert_eq!(focus(&mut client), Some(full + 1));
    turn(&mut server);
    assert_eq!(client.try_recv().unwrap(), None);
    assert_eq!(client.acknowledged(), full + 1);
}

/// The app's view goes by the size it was last told, once it has sent a document, and with room for
/// that.
#[test]
fn an_app_is_told_a_new_size_of_its_view() {
    let (mut client, mut server) = connect(Size);
    let small = Viewport { columns: 20, rows: 30, ..VIEWPORT };
    assert_eq!(client.resize(small).unwrap(), None, "no document to tell it of");
    hello(&mut client, &mut server);
    assert!(node(&client, "text", "40 by 12").is_some());
    assert_eq!(client.resize(small).unwrap(), Some(1));
    turn(&mut server);
    assert_eq!(patch(&mut client).input_ack, 1);
    assert!(node(&client, "text", "20 by 30").is_some());

    let told = (0..10_000).take_while(|_| client.resize(VIEWPORT).unwrap().is_some()).count();
    assert!(told < 10_000, "always room");
    for _ in 0..told {
        turn(&mut server);
        client.try_recv().unwrap();
    }
    assert!(node(&client, "text", "40 by 12").is_some());
}

/// Whether its panel stands at the side, and a button that changes that.
struct Aside(bool);

impl App for Aside {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> View<()> {
        let page = view::column().text(format!("aside: {}", self.0)).button("go", ());
        View::new(if self.0 { page.child(stands(Place::Side).unwrap()) } else { page })
    }

    fn update(&mut self, _go: (), _cx: &mut Cx<()>) {
        self.0 = !self.0;
    }
}

/// A panel stands where its view says, as long as that does; and a place that there is not is none.
#[test]
fn a_panel_stands_where_its_view_says() {
    let (mut client, mut server) = connect(Aside(true));
    assert_eq!(client.place(), None);
    hello(&mut client, &mut server);
    for aside in [true, false, true] {
        assert!(node(&client, "text", &format!("aside: {aside}")).is_some());
        assert_eq!(client.place(), aside.then_some(Place::Side));
        press(&mut client, "go");
        turn(&mut server);
        patch(&mut client);
    }
    let says = |place: Value| {
        let place = vec![("place".to_string(), place)].into();
        let stands = WidgetInstance { props: place, ..WidgetInstance::leaf(2, kind("qdos.stands", 1).unwrap()) };
        let column = kind("s4.column", 1).unwrap();
        panel::of(&WidgetInstance { children: vec![stands], ..WidgetInstance::leaf(1, column) })
    };
    let places = ["side", "top", "bottom", "under"].map(|place| says(Value::Text(place.into())));
    assert_eq!(places, [Some(Place::Side), Some(Place::Top), Some(Place::Bottom), None]);
    assert_eq!(says(Value::Bool(true)), None);
}

/// An app whose main menu has a place for the shell's own.
struct Opens;

impl App for Opens {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> View<()> {
        let button = main_menu(view::button("Garden", ()), ()).unwrap();
        let menu = tabbed(view::text("Beans"), [tab(view::text("Beds"), "Beds", true, ()), system().unwrap().into()]);
        View::new(view::popover(button).content(menu.unwrap()))
    }

    fn update(&mut self, _opens: (), _cx: &mut Cx<()>) {}
}

/// The place for the shell's own menu is in the view only if the shell offers one: the rest is as it would be. Tabs are
/// taken as such in any case.
#[test]
fn the_shells_menu_has_a_place_if_it_is_offered() {
    let views = [true, false].map(|system| {
        let (shell, view) = pair();
        let mut client = Client::connect(shell, VIEWPORT, Offers { system, ..Offers::default() }).unwrap();
        let mut server = Server::new(view, Opens).unwrap();
        turn(&mut server);
        until(&mut client, |client| client.drawing().is_some());
        client.documents().document().unwrap().root.children.clone()
    });
    let [offered, not] = &views;
    let [[page, tabs, says], [same, fewer, says_too]] = [offered, not].map(|children| match &children[..] {
        [_, content] => <&[WidgetInstance; 3]>::try_from(&content.children[..]).unwrap(),
        _ => panic!("{children:?}"),
    });
    assert_eq!([page, says], [same, says_too]);
    assert_eq!(says.kind, kind("qdos.tabbed", 1).unwrap());
    let [beds, place] = &tabs.children[..] else { panic!("{tabs:?}") };
    assert_eq!(Some(&place.kind), panel::system_kind().as_ref());
    assert_eq!(fewer.children, slice::from_ref(beds));
}

/// A world is there as an app's view says so and only if the app may have one: without it the view is as
/// it would be, and the app knows no difference. What stands in it is as the app has it, and each of its
/// files comes once.
#[test]
fn a_world_is_there_if_the_app_may_have_one_and_says_so() {
    for may in [true, false] {
        let (shell, view) = pair();
        let mut client = Client::connect(shell, VIEWPORT, Offers { world: may, ..Offers::default() }).unwrap();
        let mut server = Server::new(view, Garden(false)).unwrap();
        turn(&mut server);
        until(&mut client, |client| client.drawing().is_some());
        assert!(client.world().is_none());
        let (model, groups) = Garden::tree();
        let files = model.files(&groups.each_ref()).unwrap();
        let later = Garden::larger(model).files(&groups.each_ref()).unwrap();
        let names = |files: &[Vec<u8>]| files.iter().map(|file| models::name(file)).collect::<Vec<_>>();
        for outside in [true, false, true] {
            press(&mut client, "go");
            turn(&mut server);
            until(&mut client, |client| node(client, "text", &format!("outside: {outside}")).is_some());
            assert_eq!(client.world().is_some(), may && outside);
            if let Some(world::World { floor, seen, things, ahead: bodies, .. }) = client.world() {
                let way = vec![(Some(Garden::SEEN), Duration::from_secs(5))];
                assert!(!floor && seen == Some(Seen { way, fades: true }));
                let [tree, nowhere] = &things[..] else { panic!("{things:?}") };
                assert_eq!((&tree.files, bodies), (&names(&files), vec![names(&later)]));
                assert!(tree.pose == Some(Garden::POSE) && nowhere.pose.is_none() && nowhere.files == tree.files);
                assert!(tree.in_sky && !nowhere.in_sky);
                let [clip, then] = ["bow", &("sway".repeat(8) + "s")].map(|name| Some(name.to_owned()));
                assert_eq!(tree.plays, Plays { clip, then, again: 7, at: Some((-1e6, *TIMES.end())) });
                assert_eq!(nowhere.plays, Plays { at: Some(Garden::HELD), ..Plays::default() });
                assert_eq!([tree.columns, nowhere.columns], [36, 18]);
                let (name, sign) = tree.screen.as_ref().unwrap();
                assert!(name == "sign" && sign.props.get("text").is_some() && nowhere.screen.is_none());
                // In the order of the document, and each once.
                let all = [&later[..3], &files[..1]].concat();
                assert!(blobs::files(&mut client, &mut server) == all);
            }
        }
    }
}

/// An app that may have no world and says so all the same, in a document or a patch, is refused.
#[test]
fn a_world_that_the_app_may_not_have_is_refused() {
    let kind = world::kinds().next().unwrap();
    for patches in [true, false] {
        let (mut client, mut server) = connect(Counter::default());
        hello(&mut client, &mut server);
        let mut document = client.documents().document().unwrap().clone();
        let node = WidgetInstance::leaf(1 << 20, kind.clone());
        let message = if patches {
            Message::Patch(Patch {
                document: document.document,
                base_revision: document.revision,
                revision: document.revision + 1,
                input_ack: 0,
                ops: vec![PatchOp::Insert { parent: document.root.id, index: 0, node }],
                focus: None,
            })
        } else {
            document.revision += 1;
            document.root.children.push(node);
            Message::Document(document)
        };
        assert!(client.link.receive(&s4_protocol::encode(&message, LIMITS).unwrap()).is_err());
        assert!(client.world().is_none());
    }
}

/// Whose world goes by this way.
struct Goes(Vec<(Pose, Duration)>);

impl App for Goes {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> View<()> {
        View::new(view::column().child(goes(without_floor().unwrap(), &self.0)))
    }

    fn update(&mut self, _none: (), _cx: &mut Cx<()>) {}
}

/// A way comes as it is said, but for its times, which are within bounds, and what is no place on it; and of one that
/// is too long there is so much that it can be told.
#[test]
fn a_world_goes_by_a_way() {
    let nowhere = Pose { at: [f32::NAN; 3], ..Garden::POSE };
    let long = vec![(Garden::POSE, Duration::from_secs(1)); WAY + 5];
    let way = [(1, Garden::SEEN), (0, Garden::SEEN), (1000, nowhere), (u64::MAX, Garden::POSE)];
    let way = way.map(|(millis, pose)| (pose, Duration::from_millis(millis)));
    let seen = |way: &[(Pose, Duration)]| {
        let (shell, view) = pair();
        let mut client = Client::connect(shell, VIEWPORT, Offers { world: true, ..Offers::default() }).unwrap();
        turn(&mut Server::new(view, Goes(way.to_vec())).unwrap());
        until(&mut client, |client| client.world().is_some());
        client.world().unwrap().seen.unwrap()
    };
    let [short, second, most] = [300, 1000, 5000].map(Duration::from_millis);
    let [seen_from, stands] = [Garden::SEEN, Garden::POSE].map(Some);
    let is = vec![(seen_from, short), (seen_from, Duration::ZERO), (None, second), (stands, most)];
    assert_eq!(seen(&way), Seen { way: is, fades: false });
    assert_eq!(seen(&long).way.len(), WAY + 1);
    assert!(seen(&[]).way.is_empty());
}

/// Whose world goes to two places, of which the first is not the last; where it heard that this is; and whether it asks.
struct Arrives(Vec<Pose>, bool);

impl App for Arrives {
    type Message = Pose;

    fn view(&self, _context: &ViewContext) -> View<Pose> {
        let way = [Garden::SEEN, Garden::POSE].map(|pose| (pose, Duration::from_secs(1)));
        let world = goes(without_floor().unwrap(), &way);
        let world = if self.1 { arrives(world, |at| at).unwrap() } else { world };
        View::new(view::column().text(format!("{:?}", self.0)).child(world))
    }

    fn update(&mut self, at: Pose, _cx: &mut Cx<Pose>) {
        self.0.push(at);
    }
}

/// An app hears that its world is at the last place of its way, and at no other, and only if it asks for that.
#[test]
fn an_app_hears_that_its_world_is_there() {
    for asks in [true, false] {
        let (shell, view) = pair();
        let mut client = Client::connect(shell, VIEWPORT, Offers { world: true, ..Offers::default() }).unwrap();
        assert!(client.arrived(Garden::POSE).unwrap(), "it has no world yet");
        let mut server = Server::new(view, Arrives(vec![], asks)).unwrap();
        turn(&mut server);
        until(&mut client, |client| client.world().is_some());
        assert_eq!([Garden::SEEN, Garden::POSE].map(|at| client.arrived(at).unwrap()), [true, !asks]);
        assert_eq!(client.is_arrival_open(), asks);
        let focus = send(&mut client, UiEvent::Focus { node: None });
        assert_eq!(focus, if asks { 2 } else { 1 });
        (0..focus).for_each(|_| turn(&mut server));
        until(&mut client, |client| client.acknowledged() == focus);
        let heard = if asks { vec![Garden::POSE] } else { vec![] };
        assert!(node(&client, "text", &format!("{heard:?}")).is_some());
        assert!(client.arrived(Garden::POSE).unwrap(), "it took that");
    }
}

/// Whose world goes elsewhere or back with each press of a button; before it come cards, one with each press of another
/// and each time that it heard that the world is there.
#[derive(Default)]
struct Comes {
    is_away: bool,
    cards: usize,
    heard: usize,
}

#[derive(Clone)]
enum Came {
    There,
    Card,
    Goes,
}

impl App for Comes {
    type Message = Came;

    fn view(&self, _context: &ViewContext) -> View<Came> {
        let to = if self.is_away { Garden::SEEN } else { Garden::POSE };
        let world = arrives(goes(without_floor().unwrap(), &[(to, Duration::from_secs(1))]), |_| Came::There);
        let page = view::column().text(format!("heard {}", self.heard));
        let page = (0..self.cards + self.heard).fold(page, |page, _| page.text("a card")).child(world.unwrap());
        View::new(page.child(view::button("card", Came::Card)).child(view::button("go", Came::Goes)))
    }

    fn update(&mut self, came: Came, _cx: &mut Cx<Came>) {
        match came {
            Came::There => self.heard += 1,
            Came::Card => self.cards += 1,
            Came::Goes => self.is_away = !self.is_away,
        }
    }
}

/// An app hears that its world is there though a card comes just then, by which S4 drops it, and once each time; and
/// anew if it went away and back meanwhile.
#[test]
fn an_arrival_that_is_dropped_is_told_again() {
    let (shell, view) = pair();
    let mut client = Client::connect(shell, VIEWPORT, Offers { world: true, ..Offers::default() }).unwrap();
    let mut server = Server::new(view, Comes::default()).unwrap();
    turn(&mut server);
    until(&mut client, |client| client.world().is_some());
    let mut answers = |client: &mut Client, heard: usize| {
        while client.is_arrival_open() {
            turn(&mut server);
            client.try_recv().unwrap();
        }
        assert!(node(client, "text", &format!("heard {heard}")).is_some(), "{heard}");
    };
    press(&mut client, "card");
    for heard in [0, 1] {
        assert!(!client.arrived(Garden::POSE).unwrap());
        answers(&mut client, heard);
    }
    assert!(client.arrived(Garden::POSE).unwrap(), "though a card came before the world with that");
    // It took this one, but goes away before the shell asks for that.
    assert!(!client.arrived(Garden::POSE).unwrap());
    answers(&mut client, 2);
    for is_away in [true, false] {
        press(&mut client, "go");
        turn(&mut server);
        until(&mut client, |client| {
            let to = if is_away { Garden::SEEN } else { Garden::POSE };
            client.world().is_some_and(|world| world.seen.unwrap().way[0].0 == Some(to))
        });
    }
    assert!(!client.arrived(Garden::POSE).unwrap(), "it is news again");
}

/// Whose world is pulled at. It tells how, if it `asks`; and with each pull and each press of its button the world goes
/// elsewhere, or if it has `cards`, one more of those shows.
struct Pulled {
    tells: Sender<Pull>,
    asks: bool,
    cards: bool,
    changed: u16,
}

impl App for Pulled {
    type Message = Option<Pull>;

    fn view(&self, _context: &ViewContext) -> View<Option<Pull>> {
        let world = without_floor().unwrap();
        let world = if self.asks { pulled(world, Some).unwrap() } else { world };
        let page = view::column().child(view::button("go", None));
        if self.cards {
            return View::new((0..self.changed).fold(page.child(world), |page, _| page.text("a card")));
        }
        let to = Pose { at: [self.changed.into(), 0.0, 0.0], ..Garden::POSE };
        View::new(page.child(goes(world, &[(to, Duration::ZERO)])))
    }

    fn update(&mut self, pull: Option<Pull>, _cx: &mut Cx<Option<Pull>>) {
        self.changed += 1;
        pull.into_iter().for_each(|pull| self.tells.send(pull).unwrap());
    }
}

const PULLS: Pull = Pull { by: Move { right: 0.5, up: -0.25, nearer: 1.0 }, speed: None };
const LETS_GO: Pull = Pull { speed: Some(Move { right: 0.0, up: 2.0, nearer: -3.5 }), ..PULLS };

/// An app hears how its world is pulled at, only if it asks for that, and the next only once it took the last.
#[test]
fn an_app_hears_that_its_world_is_pulled() {
    for asks in [true, false] {
        let ((shell, view), (tells, told)) = (pair(), channel());
        let mut client = Client::connect(shell, VIEWPORT, Offers { world: true, ..Offers::default() }).unwrap();
        assert!(client.pulled(PULLS).unwrap(), "it has no world yet");
        let mut server = Server::new(view, Pulled { tells, asks, cards: false, changed: 0 }).unwrap();
        turn(&mut server);
        until(&mut client, |client| client.world().is_some_and(|world| world.pulled == asks));
        assert_eq!([PULLS, LETS_GO].map(|pull| client.pulled(pull).unwrap()), [!asks; 2]);
        assert_eq!(client.is_pull_open(), asks);
        if asks {
            turn(&mut server);
            until(&mut client, |client| !client.is_pull_open());
            assert!(!client.pulled(LETS_GO).unwrap() && client.is_pull_open(), "it took the last, but not this one");
            turn(&mut server);
            until(&mut client, |client| !client.is_pull_open());
            assert!(client.pulled(LETS_GO).unwrap() && !client.is_pull_open());
            // One like it is another.
            assert!(!client.pulled(LETS_GO).unwrap() && client.is_pull_open());
        }
        assert_eq!(told.try_iter().collect::<Vec<_>>(), if asks { vec![PULLS, LETS_GO] } else { vec![] });
    }
}

/// A pull is told again if the view changed as it came, by which S4 drops it, and only then.
#[test]
fn a_pull_that_is_dropped_is_told_again() {
    for cards in [false, true] {
        let ((shell, view), (tells, told)) = (pair(), channel());
        let mut client = Client::connect(shell, VIEWPORT, Offers { world: true, ..Offers::default() }).unwrap();
        let mut server = Server::new(view, Pulled { tells, asks: true, cards, changed: 0 }).unwrap();
        turn(&mut server);
        until(&mut client, |client| client.world().is_some());
        press(&mut client, "go");
        for is_dropped in [true, false] {
            assert!(!client.pulled(LETS_GO).unwrap());
            while client.is_pull_open() {
                turn(&mut server);
                client.try_recv().unwrap();
            }
            assert_eq!(told.try_iter().count(), usize::from(!is_dropped), "{cards}");
        }
        assert!(client.pulled(LETS_GO).unwrap(), "though the view changed with that");
    }
}

/// Deeper in the view it says nothing.
#[test]
fn a_world_is_only_in_the_root() {
    let node = |kind, children| WidgetInstance { children, ..WidgetInstance::leaf(1, kind) };
    let column = |inside| node(kind("s4.column", 1).unwrap(), vec![inside]);
    let world = || node(world::kinds().next().unwrap(), Vec::new());
    assert_eq!(
        world::of(&column(world())),
        Some(world::World { floor: true, seen: None, pulled: false, things: vec![], ahead: vec![] })
    );
    assert!(world::of(&column(column(world()))).is_none() && world::of(&world()).is_none());
}

/// The shell reduces one change a call, a document or a patch with operations,
/// as LIMITS says.
#[test]
fn the_shell_reduces_one_change_a_call() {
    let (mut client, mut server) = connect(Counter::default());
    turn(&mut server);
    assert_eq!(client.try_recv().unwrap(), Some(Received::Document), "the hello and the document");
    for _ in 0..2 {
        press(&mut client, "+");
        turn(&mut server);
    }
    assert_eq!(client.try_recv().unwrap(), Some(Received::Document));
    assert_eq!(count(&client), 1);
    assert_eq!(client.try_recv().unwrap(), Some(Received::Document));
    assert_eq!(count(&client), 2);
    assert_eq!(client.try_recv().unwrap(), None);
}

#[test]
fn a_selection_in_a_list_is_answered_with_a_patch() {
    let (mut client, mut server) = connect(List::default());
    let root = hello(&mut client, &mut server);
    let list = &root.children[0];
    assert_eq!(list.kind.as_str(), "s4.listbox");
    select(&mut client, list.id, 6);
    turn(&mut server);
    assert_eq!(patch(&mut client).input_ack, 1);
    assert!(node(&client, "text", "selected: item 6").is_some());
}

#[test]
fn a_timer_runs_while_the_shell_sees_the_view() {
    let (mut client, mut server) = connect(Clock::default());
    assert_eq!(server.timeout(), None);
    hello(&mut client, &mut server);
    thread::sleep(server.timeout().expect("a timer"));
    turn(&mut server);
    patch(&mut client);
    assert!(node(&client, "text", "ticks 1").is_some());
}

/// The user presses a button twice before the patch that removes it comes, and
/// then +: the app drops the second press, acknowledges it, and goes on. It drops
/// the press at + too, as + is under the column that lost a child since.
#[test]
fn a_press_at_a_removed_node_or_beside_it_is_dropped() {
    let (mut client, mut server) = connect(Counter::default());
    hello(&mut client, &mut server);
    let hide = button(&client, "hide");
    press(&mut client, "hide");
    press(&mut client, "hide");
    press(&mut client, "+");
    for _ in 0..3 {
        turn(&mut server);
    }
    assert_eq!(patch(&mut client).input_ack, 1);
    assert_eq!(node(&client, "label", "hide"), None);
    dropped(&mut client, 2);
    dropped(&mut client, 3);
    assert!(client.link.frames.try_recv().unwrap().is_none());
    press(&mut client, "+");
    turn(&mut server);
    assert_eq!(patch(&mut client).input_ack, 4);
    assert_eq!(count(&client), 1);
    // Now the shell refuses it itself.
    let drawn = client.drawing().unwrap();
    assert!(matches!(client.try_send(UiEvent::Activate { node: hide }, drawn), Err(Error::Stale)));
}

/// The user presses a link of an app that has no routes: wherever it leads, and
/// even if that is no address, the app acknowledges it, changes nothing, and
/// goes on.
#[test]
fn a_link_that_leads_nowhere_changes_nothing() {
    let (mut client, mut server) = connect(Linked::default());
    hello(&mut client, &mut server);
    let link = node(&client, "href", "s4:/notes").unwrap();
    let addresses = ["s4:/notes", "s4:back", "s4:/a/../b", "s4:", "https://example.org/", ""];
    for value in addresses.map(Value::from).into_iter().chain([Value::Null]) {
        let name = Identifier::new("s4.link").unwrap();
        let sequence = send(&mut client, UiEvent::Action { node: link, name, value });
        turn(&mut server);
        dropped(&mut client, sequence);
    }
    press(&mut client, "+");
    turn(&mut server);
    patch(&mut client);
    assert_eq!(count(&client), 1);
}

/// The user presses one of several identical delete buttons twice before the
/// patch that removes its row comes, and the next row's button, alike, takes its
/// id: the second press is dropped, as its row lost a sibling since, and only one
/// row goes.
#[test]
fn a_second_press_at_one_of_identical_rows_removes_no_other() {
    let (mut client, mut server) = connect(Deletes((0..5).collect()));
    hello(&mut client, &mut server);
    press(&mut client, "delete");
    press(&mut client, "delete");
    turn(&mut server);
    turn(&mut server);
    assert_eq!(patch(&mut client).input_ack, 1);
    dropped(&mut client, 2);
    assert!(node(&client, "text", "rows [1, 2, 3, 4]").is_some());
    // The view goes on: a press now is at the row that took the id.
    press(&mut client, "delete");
    turn(&mut server);
    assert_eq!(patch(&mut client).input_ack, 3);
    assert!(node(&client, "text", "rows [2, 3, 4]").is_some());
}

/// The shell has the patch that removes a row, and the user presses the delete
/// button it drew there before, which the next row's button took the id of: the
/// press, bound to that older drawing, is not sent, as the next row has lost a
/// sibling since. Bound to the drawing now, it removes the next row.
#[test]
fn a_press_from_an_older_drawing_does_not_reach_the_row_that_took_its_id() {
    let (mut client, mut server) = connect(Deletes((0..5).collect()));
    hello(&mut client, &mut server);
    let (held, drawn) = (button(&client, "delete"), client.drawing().unwrap());
    press(&mut client, "delete");
    turn(&mut server);
    assert_eq!(patch(&mut client).input_ack, 1);
    assert!(node(&client, "text", "rows [1, 2, 3, 4]").is_some());
    assert_eq!(button(&client, "delete"), held, "the next row took the id");
    assert!(matches!(client.try_send(UiEvent::Activate { node: held }, drawn), Err(Error::Stale)));
    turn(&mut server);
    assert!(client.link.frames.try_recv().unwrap().is_none(), "the press was sent");
    send(&mut client, UiEvent::Activate { node: held });
    turn(&mut server);
    // S4 counted the press not sent.
    assert_eq!(patch(&mut client).input_ack, 3);
    assert!(node(&client, "text", "rows [2, 3, 4]").is_some());
}

/// The shell has a whole document of another id, at the same revision, with a +
/// of the same id: a press from a drawing of the document before is stale
/// and not sent, one from a drawing of this one is.
#[test]
fn a_press_from_a_drawing_of_another_document_is_not_sent() {
    let (mut client, mut server) = connect(Counter::default());
    hello(&mut client, &mut server);
    let (plus, drawn) = (button(&client, "+"), client.drawing().unwrap());
    let mut document = client.documents().document().unwrap().clone();
    document.document += 1;
    let frame = s4_protocol::encode(&Message::Document(document), LIMITS).unwrap();
    assert_eq!(client.link.receive(&frame).unwrap().1, Observe::Apply);
    assert_eq!(button(&client, "+"), plus);
    assert!(matches!(client.try_send(UiEvent::Activate { node: plus }, drawn), Err(Error::Stale)));
    send(&mut client, UiEvent::Activate { node: plus });
}

/// The user selects a row of a list twice before the patch that removes it comes,
/// and the next row takes its index: the second selection is dropped, and only one
/// row goes.
#[test]
fn a_second_selection_at_a_removed_row_removes_no_other() {
    let (mut client, mut server) = connect(Picks((0..5).collect()));
    let list = hello(&mut client, &mut server).id;
    select(&mut client, list, 2);
    select(&mut client, list, 2);
    turn(&mut server);
    turn(&mut server);
    assert_eq!(patch(&mut client).input_ack, 1);
    dropped(&mut client, 2);
    assert_eq!(node(&client, "text", "row 2"), None);
    for row in [0, 1, 3, 4] {
        assert!(node(&client, "text", &format!("row {row}")).is_some(), "row {row} went");
    }
}

/// The user adds a note after a field, then types in the field before the patch
/// that adds the note comes: the text is taken, as typing is checked against what
/// the field means, not against its siblings.
#[test]
fn typing_in_a_field_is_taken_while_a_sibling_is_added() {
    let (mut client, mut server) = connect(Notes::default());
    let field = hello(&mut client, &mut server).children[1].id;
    press(&mut client, "note");
    send(&mut client, UiEvent::Input { node: field, value: "hi".into() });
    turn(&mut server);
    turn(&mut server);
    assert_eq!(patch(&mut client).input_ack, 1);
    assert!(node(&client, "text", "note 0").is_some());
    assert_eq!(patch(&mut client).input_ack, 2);
    assert!(node(&client, "text", "typed hi").is_some());
}

/// The shell does not send an invoke of a command its document shows disabled,
/// which the app would drop, and goes on. S4 counts the event all the same.
#[test]
fn an_invoke_of_a_disabled_command_is_not_sent() {
    let (mut client, mut server) = connect(Disabled::default());
    let root = hello(&mut client, &mut server);
    let save = &root.interaction.commands[0];
    assert_eq!((save.id.as_str(), save.enabled), ("save", false));
    let invoke = UiEvent::Invoke { node: root.id, command: save.id.clone(), pressed: None };
    let drawn = client.drawing().unwrap();
    assert!(matches!(client.try_send(invoke, drawn), Err(Error::Stale)));
    turn(&mut server);
    assert!(client.link.frames.try_recv().unwrap().is_none(), "the app acknowledged an event");
    press(&mut client, "+");
    turn(&mut server);
    assert_eq!(patch(&mut client).input_ack, 2);
    assert_eq!(count(&client), 1);
}

/// A patch from the app that chains nodes 2400 levels deep, one insert under the
/// last: the shell refuses it before it walks the chain, which would overflow the
/// stack.
#[test]
fn a_patch_that_chains_nodes_too_deep_is_refused() {
    let (mut client, mut server) = connect(Counter::default());
    hello(&mut client, &mut server);
    let document = client.documents().document().unwrap();
    let column = TypeRef::new(Identifier::new("s4.column").unwrap(), 1).unwrap();
    // A chain of `LENGTH` columns from `first` to `last`, each the parent of the next.
    const LENGTH: u64 = 30;
    let chain = |first: NodeId, last: NodeId| {
        (first..last).rev().fold(WidgetInstance::leaf(last, column.clone()), |child, node| {
            let mut column = WidgetInstance::leaf(node, column.clone());
            column.children.push(child);
            column
        })
    };
    let (mut parent, mut ops) = (document.root.id, Vec::new());
    for first in (1 << 20..).step_by(LENGTH as usize).take(80) {
        let last = first + LENGTH - 1;
        ops.push(PatchOp::Insert { parent, index: 0, node: chain(first, last) });
        parent = last;
    }
    let patch = Patch {
        document: document.document,
        base_revision: document.revision,
        revision: document.revision + 1,
        input_ack: 0,
        ops,
        focus: None,
    };
    let frame = s4_protocol::encode(&Message::Patch(patch), LIMITS).unwrap();
    let refused = client.link.receive(&frame);
    let Err(Error::TooLarge { what: "levels in the document", .. }) = refused else { panic!("{refused:?}") };
}

/// A new shell's events count from 1 again, and the app takes them all.
#[test]
fn a_new_conduit_gets_the_whole_document_and_its_first_events() {
    let (mut client, mut server) = connect(Counter::default());
    hello(&mut client, &mut server);
    for _ in 0..3 {
        press(&mut client, "+");
        turn(&mut server);
        next(&mut client);
    }
    assert_eq!(count(&client), 3);

    let (socket, view) = pair();
    let mut client = shell(socket);
    server.reconnect(view).unwrap();
    hello(&mut client, &mut server);
    assert_eq!(count(&client), 3);
    for n in 1..=3 {
        press(&mut client, "+");
        turn(&mut server);
        assert_eq!(patch(&mut client).input_ack, n);
    }
    assert_eq!(count(&client), 6);
}

/// The patch that adds a second 40 KB text fits a message, the whole document no
/// longer does.
#[test]
fn a_document_over_the_limits_ends_the_view_with_its_size() {
    let (mut client, mut server) = connect(Counter::default());
    hello(&mut client, &mut server);
    press(&mut client, "grow");
    turn(&mut server);
    patch(&mut client);
    press(&mut client, "grow");
    let e = server.turn().unwrap_err();
    let Error::TooLarge { what: "bytes in the whole document", size: Some(size), max } = e else { panic!("{e}") };
    assert!(size > 80_000);
    assert_eq!(max, LIMITS.max_frame_bytes.into());
    assert_eq!(e.to_string(), format!("{size} bytes in the whole document, over the limit of {max}"));
    // The shell is told.
    let Err(Error::Failed(failed)) = client.try_recv() else { panic!("not told") };
    assert_eq!(failed.code.as_str(), code::TOO_LARGE);
}

/// `serve` takes the conduits of the shell alone, goes on over the next when one
/// closes, with the app's state, and ends at a fatal error from the shell.
#[test]
fn serve_goes_on_over_a_new_conduit_until_the_shell_fails() {
    let (app, system) = pair();
    let system = SystemEnd::try_from(system).unwrap();
    system.send(&ToUser::Hello { version: qdos::VERSION }).unwrap();
    let give = |from: &str, socket| {
        let app = from.to_string().try_into().unwrap();
        system.send(&ToUser::Update(Update::Conduit { app, world: false, says: false, socket })).unwrap();
    };
    let (other, view) = pair();
    give("other", view);
    let (socket, view) = pair();
    give("shell", view);
    // The other app's hello goes before `serve` starts, which may close its conduit at once.
    let mut client = shell(other);
    let served = thread::spawn(move || serve(System::connect(app)?, "shell", Counter::default()));

    // The other app's conduit is closed unanswered.
    let timeout = Timespec { tv_sec: 5, tv_nsec: 0 };
    assert_eq!(poll(&mut [PollFd::new(&client, PollFlags::IN)], Some(&timeout)).unwrap(), 1);
    assert!(matches!(client.try_recv(), Err(Error::Closed)));

    let mut client = shell(socket);
    until(&mut client, |client| client.documents().document().is_some());
    press(&mut client, "+");
    until(&mut client, |client| count(client) == 1);
    drop(client);

    let (socket, view) = pair();
    give("shell", view);
    let mut client = shell(socket);
    until(&mut client, |client| client.documents().document().is_some());
    assert_eq!(count(&client), 1);
    assert_eq!(client.fail("the test is over").unwrap(), TrySend::Sent);
    let Err(Error::Failed(e)) = served.join().unwrap() else { panic!("serve went on") };
    assert_eq!((e.code.as_str(), e.message.as_str()), (code::SHELL, "the test is over"));
}

/// An app woken before the shell has its view looks once it has, and then only as it is woken.
#[test]
fn a_woken_app_looks_once_the_shell_sees_the_view() {
    let (tell, told) = channel();
    let (socket, view) = pair();
    let mut server = Server::new(view, Told { told, count: 0 }).unwrap();
    tell.send(1).unwrap();
    server.look();
    assert_eq!(server.timeout(), None);
    turn(&mut server);
    let mut client = shell(socket);
    hello(&mut client, &mut server);
    assert_eq!(count(&client), 0);
    assert_eq!(server.timeout(), Some(Duration::ZERO));
    turn(&mut server);
    patch(&mut client);
    assert_eq!(count(&client), 1);

    tell.send(2).unwrap();
    assert_eq!(server.timeout(), None);
    turn(&mut server);
    assert!(client.link.frames.try_recv().unwrap().is_none());
}

/// An app that did not ask to be woken gets nothing by it, and goes on.
#[test]
fn a_wake_the_app_did_not_ask_for_does_nothing() {
    let (mut client, mut server) = connect(Counter::default());
    hello(&mut client, &mut server);
    server.look();
    turn(&mut server);
    assert!(client.link.frames.try_recv().unwrap().is_none());
    assert_eq!(server.timeout(), None);
    press(&mut client, "+");
    turn(&mut server);
    patch(&mut client);
    assert_eq!(count(&client), 1);
}

/// An app looks at what another thread of its own has for it as that wakes it, rests in between,
/// and lets go of the system once it ends, whoever could still wake it.
#[test]
fn a_thread_wakes_the_app() {
    let (app, system) = pair();
    let system = SystemEnd::try_from(system).unwrap();
    system.send(&ToUser::Hello { version: qdos::VERSION }).unwrap();
    let host = Host::new(System::connect(app).unwrap()).unwrap();
    let (waker, (tell, told)) = (host.waker(), channel());
    let says = |count| {
        tell.send(count).unwrap();
        waker.wake();
    };
    let served = thread::spawn(move || {
        let ended = host.serve("shell", Told { told, count: 0 });
        (ended, clock_gettime(ClockId::ThreadCPUTime))
    });
    let (socket, view) = pair();
    let app = "shell".to_string().try_into().unwrap();
    system.send(&ToUser::Update(Update::Conduit { app, world: false, says: false, socket: view })).unwrap();
    let mut client = shell(socket);
    until(&mut client, |client| client.documents().document().is_some());
    for last in [3, 5] {
        (last - 1..=last).for_each(says);
        until(&mut client, |client| count(client) == last);
    }
    thread::sleep(REST);
    assert_eq!(client.fail("the test is over").unwrap(), TrySend::Sent);
    let (ended, worked) = served.join().unwrap();
    assert!(matches!(ended, Err(Error::Failed(_))));
    assert!(Duration::try_from(worked).unwrap() < REST / 2, "it spins: {worked:?}");
    // After its hello, and that it is ready.
    let last = iter::repeat_with(|| system.try_recv()).find(|got| !matches!(got, Ok(Some(_))));
    assert!(matches!(last, Some(Err(conduits::Error::Closed))));
}

/// How long an app is left alone, to see that it rests.
const REST: Duration = Duration::from_millis(300);

/// xorshift64, from a fixed seed.
fn randoms() -> impl FnMut() -> u64 {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    }
}

/// `frame` with a few bytes changed, and maybe its last cut.
fn mutated(frame: &[u8], random: &mut impl FnMut() -> u64) -> Vec<u8> {
    let mut frame = frame.to_vec();
    for _ in 0..=random() % 3 {
        let i = random() as usize % frame.len();
        frame[i] = if random().is_multiple_of(2) { random() as u8 } else { frame[i] ^ (1 << (random() % 8)) };
    }
    frame.truncate(frame.len() - random() as usize % 2);
    frame
}

/// Sends `view` a datagram from `random`: bytes that may not even be a frame, a
/// random frame, or one of `frames`, the one at `at`, changed.
fn hostile(view: &Conduit<Frame, Frame>, frames: &[Vec<u8>], at: usize, random: &mut impl FnMut() -> u64) {
    match random() % 8 {
        0 => {
            let bytes: Vec<u8> = (0..=random() % 256).map(|_| random() as u8).collect();
            net::send(view, &bytes, SendFlags::empty()).unwrap();
        }
        1 => view.send(&Frame((0..random() % 256).map(|_| random() as u8).collect())).unwrap(),
        _ => view.send(&Frame(mutated(&frames[at], random))).unwrap(),
    }
}

/// Datagrams at a shell that has said hello, has the app's hello, or has its
/// document too: random bytes, and the app's own frames changed. Taking them never
/// panics.
#[test]
fn arbitrary_datagrams_at_the_shell_never_panic() {
    // A session's frames: the hello, the document, and a patch.
    let (mut client, mut server) = connect(Counter::default());
    turn(&mut server);
    let mut frames: Vec<Vec<u8>> = Vec::new();
    let mut take = |client: &mut Client| {
        let frame = client.link.frames.try_recv().unwrap().unwrap().0;
        client.link.receive(&frame).unwrap();
        frames.push(frame);
    };
    take(&mut client);
    take(&mut client);
    press(&mut client, "hide");
    turn(&mut server);
    take(&mut client);

    hostile_at_the_shell(&frames);
}

/// Datagrams at a shell that took `frames`, an app's, up to one: random bytes,
/// and that frame changed. Taking them never panics.
fn hostile_at_the_shell(frames: &[Vec<u8>]) {
    let mut random = randoms();
    let mut taken = 0;
    for _ in 0..20_000 {
        let (socket, view) = pair();
        let mut client = shell(socket);
        let view = Conduit::try_from(view).unwrap();
        // How far the session went.
        let at = random() as usize % frames.len();
        for frame in &frames[..at] {
            view.send(&Frame(frame.clone())).unwrap();
            client.try_recv().unwrap();
        }
        hostile(&view, frames, at, &mut random);
        if client.try_recv().is_ok() {
            taken += 1;
        }
    }
    assert!(taken > 500, "only {taken} datagrams taken: the generator misses the valid ones");
}

/// Datagrams at an app that has none yet, or has the shell's hello: random bytes,
/// and the shell's own frames changed. Taking them never panics.
#[test]
fn arbitrary_datagrams_at_the_app_never_panic() {
    // A session's frames: the hello, and an event.
    let (socket, view) = pair();
    let mut client = shell(socket);
    let view = Conduit::<Frame, Frame>::try_from(view).unwrap();
    let hello = view.try_recv().unwrap().unwrap();
    let (relay, app) = pair();
    let relay = Conduit::<Frame, Frame>::try_from(relay).unwrap();
    let mut server = Server::new(app, Counter::default()).unwrap();
    relay.send(&hello).unwrap();
    turn(&mut server);
    while let Some(frame) = relay.try_recv().unwrap() {
        view.send(&frame).unwrap();
    }
    while client.documents().document().is_none() {
        client.try_recv().unwrap();
    }
    press(&mut client, "+");
    hostile_at_the_app(&[hello.0, view.try_recv().unwrap().unwrap().0], Counter::default);
}

/// Datagrams at the view of an app from `app` that took `frames`, a shell's, up
/// to one: random bytes, and that frame changed. Taking them never panics.
fn hostile_at_the_app<A: App + Send>(frames: &[Vec<u8>], app: impl Fn() -> A) {
    let mut random = randoms();
    let mut taken = 0;
    for _ in 0..20_000 {
        let (socket, view) = pair();
        let shell = Conduit::try_from(socket).unwrap();
        let mut server = Server::new(view, app()).unwrap();
        // How far the session went.
        let at = random() as usize % frames.len();
        for frame in &frames[..at] {
            shell.send(&Frame(frame.clone())).unwrap();
            turn(&mut server);
        }
        hostile(&shell, frames, at, &mut random);
        if server.turn().is_ok() {
            taken += 1;
        }
    }
    assert!(taken > 500, "only {taken} datagrams taken: the generator misses the valid ones");
}
