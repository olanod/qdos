//! The apps' views, in S4 over their conduits to the shell, each on a panel of the
//! ring: the first app's ahead, the next ones' on the panels after it. A new
//! conduit from an app replaces its view, on its panel. An app with no panel free
//! takes one whose view ended, or else gets none: its conduit is closed. Above
//! each view is chrome: the app's name, as the system named it, never as the app
//! says, and how its view is if not plainly shown.
//!
//! Each view has a thread of its own, apart from the frames, so that an app that
//! sends much costs its own thread alone. It waits on the app's conduit, takes in
//! what the app sends, and lays the document out again once it changed, at most
//! once in `RELAYOUT`, and always of its latest document. A layout takes up to
//! about 65 ms on the A733. The thread draws the layout, adds the chrome, places
//! it all on the view's panel, and hands the vertices over; each frame shows the
//! newest each view handed over.
//!
//! The keys for a view (`keys`) go to its thread, which moves the focus among
//! the targets of the view as last drawn, draws it again, the focused target
//! outlined, and hands it over; and sends the app each report of the focus
//! moved, and each press of a focused target that shows, bound to the drawing
//! its target came from, if the conduit has room. One that a patch since made
//! stale is dropped, as are keys before the first layout and keys left when the
//! view is replaced. Keys typed while a layout is made are taken before it is
//! shown, as the user saw the view.
//!
//! The gaze, where the head looks on the panel ahead, if glasses track it, goes
//! to its view's thread too, over the same pipe, once it moved a few pixels, came
//! or left; a full pipe has it told later. Resting `DWELL` on a target that
//! shows, a button or a list's row, counted from when the thread takes it, it
//! moves the focus there, as a key does, but never presses. Whichever moved the
//! focus last wins: the gaze moves it only once it comes on a target anew, and a
//! dwell under way ends as the focus moves, by a key or the document, or a
//! layout puts another target under the gaze. So a gaze held still never takes
//! the focus: not back from a key, not as the view scrolls under it, and not
//! from where a layout puts it.
//!
//! The focus is a target. At a view's first layout, and whenever the document
//! moves its focus to a node, it is where the document says; otherwise it stays
//! on its target while the layout has it, and is on none once it does not. A
//! target is known by its node's id, which after an unkeyed sibling before it
//! is removed may name the next one: the outline shows where the focus is.
//!
//! A view whose conduit closes or fails stays as it was last drawn, and its chrome
//! says it ended and how, in a few words of the shell's: what an app says is never
//! logged. A panic ends the shell, as the release profile aborts; what parses and
//! lays out what apps send, `s4-conduit` and `panels`, may not panic.

use std::{
    io, mem,
    os::fd::OwnedFd,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use panels::{Color, Layout, PANEL, Quad, SOLID, Scrolls, Target, View};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
    pipe::{PipeFlags, pipe_with},
};
use s4_conduit::{
    Client, Drawing, Error, Received,
    s4_protocol::{NodeId, UiEvent},
};

use crate::{
    keys::{self, Key},
    scene::{PANELS, VIEWPORT, Vertex, placed},
};

/// The least time between the end of a view's layout and the start of its next.
const RELAYOUT: Duration = Duration::from_millis(33);
/// How long the gaze rests on a target before the focus moves there, and how
/// many pixels of a panel it moves before its view is told.
const DWELL: Duration = Duration::from_millis(150);
const GAZE_MOVES: u16 = 4;
/// The chrome's sizes, the em in pixels, of the app's name and of what follows it,
/// how far above the panel its top is, and its colours.
const NAME: f32 = 32.0;
const STATUS: f32 = 24.0;
const ABOVE: f32 = 48.0;
const NAME_COLOR: Color = [235, 235, 240, 255];
const STATUS_COLOR: Color = [150, 150, 160, 255];

/// What a view's thread hands over: the newest vertices it made, and whether the
/// view ended.
struct Handover {
    vertices: Arc<[Vertex]>,
    ended: bool,
}

type Shared = Arc<Mutex<Handover>>;

/// The apps' views, by panel.
#[derive(Default)]
pub struct Views {
    views: [Option<AppView>; PANELS],
}

/// An app's view, kept by its thread.
struct AppView {
    app: String,
    shared: Shared,
    /// The end of a pipe its thread reads its input from: dropped, it stops the
    /// thread.
    input: OwnedFd,
    /// Where the gaze is on its panel, as its thread was told last.
    told: Option<[u16; 2]>,
}

impl AppView {
    /// Gives `input` to the thread: false if its pipe is full, for it to be given
    /// later. One for a thread that ended is lost, as Rust's runtime ignores
    /// SIGPIPE.
    fn give(&self, input: Input) -> bool {
        rustix::io::write(&self.input, &input.record()) != Err(Errno::AGAIN)
    }
}

/// What the shell gives a view's thread.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Input {
    Key(Key),
    /// Where the gaze is on the view's panel, in its whole pixels; none once it
    /// left.
    Gaze(Option<[u16; 2]>),
}

/// An input on the pipe: a key at its byte, or `GAZE` and where, x then y, or
/// `LEFT`. A record is less than `PIPE_BUF`, so it is written whole or not at all.
const RECORD: usize = 5;
const GAZE: u8 = 0xfe;
const LEFT: u8 = 0xff;

impl Input {
    fn record(self) -> [u8; RECORD] {
        match self {
            Input::Key(key) => [key.byte(), 0, 0, 0, 0],
            Input::Gaze(Some([x, y])) => {
                let ([x0, x1], [y0, y1]) = (x.to_le_bytes(), y.to_le_bytes());
                [GAZE, x0, x1, y0, y1]
            }
            Input::Gaze(None) => [LEFT, 0, 0, 0, 0],
        }
    }

    fn from_record([tag, x0, x1, y0, y1]: [u8; RECORD]) -> Option<Input> {
        match tag {
            GAZE => Some(Input::Gaze(Some([u16::from_le_bytes([x0, x1]), u16::from_le_bytes([y0, y1])]))),
            LEFT => Some(Input::Gaze(None)),
            _ => Key::from_byte(tag).map(Input::Key),
        }
    }
}

impl Views {
    /// Shows the view of `app` over its conduit `socket` in place of its last, or
    /// else on the first panel free, or else on the first whose view ended; with
    /// none of these, closes the conduit.
    pub fn connect(&mut self, app: &str, socket: OwnedFd) {
        let mine = |view: &Option<AppView>| view.as_ref().is_some_and(|view| view.app == app);
        let ended = |view: &Option<AppView>| view.as_ref().is_some_and(|view| lock(&view.shared).ended);
        let views = &self.views;
        let found = views.iter().position(mine).or_else(|| views.iter().position(Option::is_none));
        let Some(panel) = found.or_else(|| views.iter().position(ended)) else {
            eprintln!("App {app}: no panel is free for its view");
            return;
        };
        let viewer = Viewer::new(panel, app);
        let shared = viewer.shared.clone();
        // Neither end waits: a key for a thread that has many inputs waiting is
        // dropped.
        let pipe = pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK).map_err(io::Error::from);
        let spawned = pipe.and_then(|(read, input)| {
            thread::Builder::new().name(format!("view {app}")).spawn(move || viewer.run(socket, read))?;
            Ok(input)
        });
        match spawned {
            Ok(input) => {
                eprintln!("App {app}: its view shows in slot {}", panel + 1);
                self.views[panel] = Some(AppView { app: app.into(), shared, input, told: None });
            }
            Err(e) => eprintln!("App {app}: no thread for its view: {e}"),
        }
    }

    /// Gives `key` to the view on `panel`, if any. A view whose thread has many
    /// inputs waiting drops it, as does one that ended.
    pub fn key(&self, panel: usize, key: Key) {
        if let Some(view) = self.views.get(panel).and_then(Option::as_ref) {
            view.give(Input::Key(key));
        }
    }

    /// Tells the view on `ahead` where the gaze is on its panel, `point` in its
    /// pixels, and each other view that the gaze is not on its panel: each once
    /// the gaze came or left, or moved `GAZE_MOVES` pixels since it was told. A
    /// view whose thread has many inputs waiting is told later.
    pub fn gaze(&mut self, ahead: usize, point: Option<[f32; 2]>) {
        let point = point.map(|point| point.map(|at| at as u16));
        for (panel, view) in self.views.iter_mut().enumerate() {
            let Some(view) = view else { continue };
            let point = point.filter(|_| panel == ahead);
            let moved = match (view.told, point) {
                (Some(was), Some(now)) => was.iter().zip(now).any(|(was, now)| was.abs_diff(now) >= GAZE_MOVES),
                (was, now) => was != now,
            };
            if moved && view.give(Input::Gaze(point)) {
                view.told = point;
            }
        }
    }

    /// What each panel shows of its app, if it has one: the newest its view's
    /// thread handed over, placed in the world.
    pub fn shown(&self) -> [Option<Arc<[Vertex]>>; PANELS] {
        self.views.each_ref().map(|view| view.as_ref().map(|view| lock(&view.shared).vertices.clone()))
    }
}

/// What a view's thread keeps.
struct Viewer {
    panel: usize,
    app: String,
    shared: Shared,
    /// Its last layout, as drawn.
    shown: Option<Shown>,
    scrolls: Scrolls,
    focus: Option<Target>,
    /// Where the gaze is on the panel, in its pixels, if it is.
    gaze: Option<[f32; 2]>,
    /// The target the gaze came on, and when the focus moves there, unless the
    /// gaze or the focus moves first.
    dwell: Option<(Target, Instant)>,
}

/// A layout, the drawing of the app's document it was laid out from and the
/// focus the document said, and the view drawn of it.
struct Shown {
    layout: Layout,
    drawing: Drawing,
    asked: Option<NodeId>,
    view: View,
}

impl Viewer {
    /// The view of `app` on `panel`, connecting.
    fn new(panel: usize, app: &str) -> Viewer {
        let vertices = vertices(panel, app, None, status(None, None)).into();
        let shared = Arc::new(Mutex::new(Handover { vertices, ended: false }));
        let scrolls = Scrolls::default();
        Viewer { panel, app: app.into(), shared, shown: None, scrolls, focus: None, gaze: None, dwell: None }
    }

    /// Shows the app's view over its conduit `socket`, with the input that
    /// comes on `input`, until the view ends, and says so, or `input` closes.
    fn run(mut self, socket: OwnedFd, input: OwnedFd) {
        if let Err(why) = self.serve(socket, &input) {
            self.hand_over(Some(why));
            eprintln!("App {}: its view ended: {why}", self.app);
        }
    }

    /// Takes the input that comes on `input` and what the app sends over
    /// `socket`, lays its document out again once it changed, at most once in
    /// `RELAYOUT`, and moves the focus once the gaze dwelt, until `input` closes;
    /// or fails with why the view ended.
    fn serve(&mut self, socket: OwnedFd, input: &OwnedFd) -> Result<(), &'static str> {
        let mut client = Client::connect(socket, VIEWPORT).map_err(|e| ended(&e))?;
        // Whether the document changed since it was last laid out, and when it may
        // be laid out next.
        let (mut changed, mut next) = (false, Instant::now());
        loop {
            let due = [changed.then_some(next), self.dwell.map(|(_, at)| at)].into_iter().flatten().min();
            let wait = due.map(|due| Timespec::try_from(due.saturating_duration_since(Instant::now())).ok());
            let mut fds = [PollFd::new(&client, PollFlags::IN), PollFd::new(input, PollFlags::IN)];
            match poll(&mut fds, wait.flatten().as_ref()) {
                Ok(_) | Err(Errno::INTR) => {}
                Err(_) => return Err("failed"),
            }
            let [sent, given] = fds.map(|fd| fd.revents());
            if given.contains(PollFlags::HUP) {
                return Ok(());
            }
            // First, as the user saw the view as last drawn.
            if !given.is_empty() {
                self.take(&mut client, input)?;
            }
            // The shell draws no volumes yet: poses are dropped.
            changed |= !sent.is_empty() && client.try_recv().map_err(|e| ended(&e))? == Some(Received::Document);
            if changed && Instant::now() >= next {
                changed = false;
                self.lay_out(&mut client, input)?;
                next = Instant::now() + RELAYOUT;
            }
            self.dwelt(&mut client, Instant::now())?;
        }
    }

    /// Takes the input waiting on `input` (`Viewer::input`).
    fn take(&mut self, client: &mut Client, input: &OwnedFd) -> Result<(), &'static str> {
        let mut bytes = [0; 16 * RECORD];
        loop {
            let read = match rustix::io::read(input, &mut bytes) {
                Ok(read) => read,
                Err(Errno::AGAIN | Errno::INTR) => 0,
                Err(_) => return Err("failed"),
            };
            // Each write is a whole record, and so is each read of whole ones.
            let (records, []) = bytes.get(..read).unwrap_or_default().as_chunks() else { return Err("failed") };
            self.input(client, records.iter().filter_map(|&record| Input::from_record(record)), Instant::now())?;
            if read < bytes.len() {
                return Ok(());
            }
        }
    }

    /// Lays out the document `client` has, if any, draws it and hands it over;
    /// the input that came on `input` meanwhile is taken first, as the user saw
    /// the view before. The focus is where the document says at the first
    /// layout and once the document moves it to a node, and else on its target
    /// if the layout has it. A layout never starts a dwell: one under way goes on
    /// only if the focus stayed and the same target is under the gaze.
    fn lay_out(&mut self, client: &mut Client, input: &OwnedFd) -> Result<(), &'static str> {
        let (Some(document), Some(drawing)) = (client.documents().document(), client.drawing()) else { return Ok(()) };
        let (layout, asked) = (Layout::new(document, VIEWPORT), document.focus);
        self.take(client, input)?;
        let (focus, gazed) = (self.focus, self.gazed());
        self.focus = match (&self.shown, asked) {
            (Some(shown), Some(_)) if shown.asked != asked => layout.focus(),
            (Some(_), _) => self.focus.filter(|&target| layout.has(target)),
            (None, _) => layout.focus(),
        };
        let view = layout.draw(self.focus, &mut self.scrolls);
        self.shown = Some(Shown { layout, drawing, asked, view });
        if self.focus != focus || self.gazed() != gazed {
            self.dwell = None;
        }
        self.hand_over(None);
        Ok(())
    }

    /// Takes `inputs`, given by `now`: moves the focus as keys ask, among the
    /// targets of the view as last drawn, and sends `client`'s app each report of
    /// the focus moved, and each press of a focused target that shows; and dwells
    /// on each target the gaze comes on. The last drawing is handed over.
    fn input(
        &mut self,
        client: &mut Client,
        inputs: impl IntoIterator<Item = Input>,
        now: Instant,
    ) -> Result<(), &'static str> {
        let mut drawn = false;
        for input in inputs {
            match input {
                Input::Gaze(point) => {
                    let gazed = self.gazed();
                    self.gaze = point.map(|point| point.map(|at| f32::from(at) + 0.5));
                    let on = self.gazed();
                    if on != gazed {
                        self.dwell = on.map(|on| (on, now + DWELL));
                    }
                }
                Input::Key(Key::Enter) => {
                    let Some(shown) = &self.shown else { continue };
                    let shows =
                        |focus| shown.view.targets().iter().any(|&(target, rect)| target == focus && rect.is_some());
                    self.send(client, self.focus.filter(|&focus| shows(focus)).and_then(keys::press))?;
                }
                Input::Key(key) => {
                    let Some(shown) = &self.shown else { continue };
                    let to = keys::moved(shown.view.targets(), |list| shown.layout.entry(list), self.focus, key);
                    drawn |= self.focus_on(client, to)?;
                }
            }
        }
        if drawn {
            self.hand_over(None);
        }
        Ok(())
    }

    /// Moves the focus to the target the gaze is on, once it rested there for
    /// `DWELL` by `now`, and hands the view over drawn so.
    fn dwelt(&mut self, client: &mut Client, now: Instant) -> Result<(), &'static str> {
        if let Some((on, at)) = self.dwell
            && now >= at
        {
            self.dwell = None;
            if self.focus_on(client, Some(on))? {
                self.hand_over(None);
            }
        }
        Ok(())
    }

    /// The target that shows under the gaze, in the view as last drawn.
    fn gazed(&self) -> Option<Target> {
        self.shown.as_ref()?.view.target(self.gaze?)
    }

    /// Moves the focus `to` a target of the view as last drawn, draws the view
    /// again if it moved, and sends the app the report of it. Once it moved, a
    /// dwell under way ends: a key's move holds until the gaze comes on a target
    /// anew, and a gaze held still does not walk as the view scrolls. Whether the
    /// focus moved.
    fn focus_on(&mut self, client: &mut Client, to: Option<Target>) -> Result<bool, &'static str> {
        let Some(shown) = &mut self.shown else { return Ok(false) };
        let from = mem::replace(&mut self.focus, to);
        if to != from {
            shown.view = shown.layout.draw(to, &mut self.scrolls);
            self.dwell = None;
        }
        self.send(client, keys::report(from, to))?;
        Ok(to != from)
    }

    /// Sends `client`'s app `event`, if any, bound to the drawing its target came
    /// from, if the conduit has room; one that a patch since made stale is dropped.
    fn send(&self, client: &mut Client, event: Option<UiEvent>) -> Result<(), &'static str> {
        let (Some(event), Some(shown)) = (event, &self.shown) else { return Ok(()) };
        match client.try_send(event, shown.drawing) {
            Ok(_) | Err(Error::Stale) => Ok(()),
            Err(e) => Err(ended(&e)),
        }
    }

    /// Hands over the view as last drawn, `ended` if it did.
    fn hand_over(&self, ended: Option<&str>) {
        let view = self.shown.as_ref().map(|shown| &shown.view);
        let vertices = vertices(self.panel, &self.app, view, status(ended, view)).into();
        // The last, freed once the lock is not held.
        let _last = mem::replace(&mut *lock(&self.shared), Handover { vertices, ended: ended.is_some() });
    }
}

fn lock(shared: &Shared) -> MutexGuard<'_, Handover> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What `panel` shows of `app`'s view, placed in the world: `view`, or else an
/// empty panel, and the chrome above it, saying `status`.
fn vertices(panel: usize, app: &str, view: Option<&View>, status: Option<String>) -> Vec<Vertex> {
    let size = [VIEWPORT.pixel_width, VIEWPORT.pixel_height].map(|side| side as f32);
    let empty = [Quad { rect: [[0.0; 2], size], uv: SOLID, color: PANEL }];
    let quads = view.map_or(&empty[..], View::quads);
    placed(panel, quads.iter().copied().chain(chrome(app, status.as_deref())))
}

/// How a view is, `ended` if it did and drawn as `view` if it is, unless plainly
/// shown.
fn status(ended: Option<&str>, view: Option<&View>) -> Option<String> {
    match (ended, view) {
        (Some(why), _) => Some(format!("ended: {why}")),
        (None, None) => Some("connecting…".into()),
        (None, Some(view)) => view.cut().then(|| "content left out".into()),
    }
}

/// The chrome above a panel, in its pixels: the name of its `app`, then, smaller
/// and dimmer, on the same baseline, its `status`, if any.
fn chrome(app: &str, status: Option<&str>) -> Vec<Quad> {
    let mut quads: Vec<Quad> = panels::quads(app, NAME, [0.0, -ABOVE], NAME_COLOR).collect();
    if let Some(status) = status {
        let at = [(panels::measure(app) + 1.0) * NAME, panels::ASCENDER * (NAME - STATUS) - ABOVE];
        quads.extend(panels::quads(status, STATUS, at, STATUS_COLOR));
    }
    quads
}

/// What ended a view, in a few words.
fn ended(e: &Error) -> &'static str {
    match e {
        Error::Closed => "closed",
        Error::Conduit(_) => "the conduit failed",
        Error::Decode(_) => "a message that does not decode",
        Error::Encode(_) => "a message that does not encode",
        Error::Protocol(_) | Error::Stale => "out of S4's rules",
        Error::Failed(_) => "the app failed",
        Error::TooLarge { .. } => "too large",
        Error::Session(_) | Error::Effect | Error::Turns | Error::App(_) | Error::System(_) => "failed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ops::ControlFlow;

    use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
    use s4_conduit::{
        Server,
        s4_protocol::{Document, Route},
        s4_rui::{self, App, Cx, Id, ListItem, Subscriptions, ViewContext, view},
    };

    /// A count, a + button, and a text of `long` bytes, if any.
    #[derive(Default)]
    struct Counter {
        count: i64,
        long: usize,
    }

    impl App for Counter {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let root = view::column().text(format!("count {}", self.count)).button("+", ());
            s4_rui::View::new(if self.long > 0 { root.text("x".repeat(self.long)) } else { root })
        }

        fn update(&mut self, _add: (), _cx: &mut Cx<()>) {
            self.count += 1;
        }
    }

    /// The demo's view: a title, − and + about a count, a list of twelve, and the
    /// row selected; the count and the row also where the tests see them.
    #[derive(Clone, Default)]
    struct Demo(Arc<Mutex<(i64, u64)>>);

    #[derive(Clone)]
    enum Msg {
        Add(i64),
        Select(u64),
    }

    impl App for Demo {
        type Message = Msg;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<Msg> {
            let (count, selected) = *self.0.lock().unwrap();
            let rows = (0..12).map(|row| ListItem::new(format!("row {row}"))).collect();
            s4_rui::View::new(
                view::column()
                    .text("demo")
                    .row(|row| row.button("−", Msg::Add(-1)).text(count.to_string()).button("+", Msg::Add(1)))
                    .child(view::list(rows, Msg::Select).selected(selected).build())
                    .text(format!("selected: row {selected}")),
            )
        }

        fn update(&mut self, msg: Msg, _cx: &mut Cx<Msg>) {
            let mut state = self.0.lock().unwrap();
            match msg {
                Msg::Add(n) => state.0 += n,
                Msg::Select(row) => state.1 = row,
            }
        }
    }

    /// A button that says how often it was pressed, as the tests see it too: each
    /// press changes what the button means.
    #[derive(Clone, Default)]
    struct Presses(Arc<Mutex<u32>>);

    impl App for Presses {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            s4_rui::View::new(view::column().button(format!("pressed {}", self.0.lock().unwrap()), ()))
        }

        fn update(&mut self, _press: (), _cx: &mut Cx<()>) {
            *self.0.lock().unwrap() += 1;
        }
    }

    /// The ticks of its timer, every millisecond, until `TICKS`.
    #[derive(Default)]
    struct Ticker(u32);

    const TICKS: u32 = 100;

    impl App for Ticker {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            s4_rui::View::new(view::text(format!("ticks {}", self.0)))
        }

        fn update(&mut self, _tick: (), _cx: &mut Cx<()>) {
            self.0 += 1;
        }

        fn subscriptions(&self) -> Subscriptions<()> {
            let subscriptions = Subscriptions::new();
            if self.0 < TICKS { subscriptions.timer("tick", 1, |_| ()) } else { subscriptions }
        }
    }

    /// The two ends of a socket of `kind`.
    fn pair(kind: SocketType) -> (OwnedFd, OwnedFd) {
        socketpair(AddressFamily::UNIX, kind, SocketFlags::CLOEXEC, None).unwrap()
    }

    /// Gives `views` a conduit from the app `name`, whose view of `app` the server
    /// returned serves.
    fn connect(views: &mut Views, name: &str, app: impl App + Send) -> Server {
        let (shell, view) = pair(SocketType::SEQPACKET);
        views.connect(name, shell);
        Server::new(view, app).unwrap()
    }

    type Frame = [Option<Arc<[Vertex]>>; PANELS];

    /// Turns `servers` and takes what `views` show until `done` says so, within a
    /// few seconds.
    fn until(views: &Views, servers: &mut [&mut Server], mut done: impl FnMut(&Frame) -> bool) -> Frame {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let shown = views.shown();
            if done(&shown) {
                return shown;
            }
            assert!(Instant::now() < deadline, "not done in time");
            for server in servers.iter_mut() {
                assert_eq!(server.turn().unwrap(), ControlFlow::Continue(()));
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Whether panel `panel` shows `app`'s view, its chrome saying `status`.
    fn says(shown: &Frame, panel: usize, app: &str, status: Option<&str>) -> bool {
        shown[panel].as_ref().is_some_and(|shown| shown.ends_with(&placed(panel, chrome(app, status))))
    }

    /// An app's view says it is connecting, on an empty panel, until its first
    /// layout is made; then it shows, its background exactly the panel, under its
    /// app's name.
    #[test]
    fn an_app_s_view_shows_on_its_panel() {
        let mut views = Views::default();
        let mut server = connect(&mut views, "demo", Counter::default());
        let shown = views.shown();
        assert_eq!(shown[0].as_deref(), Some(&vertices(0, "demo", None, Some("connecting…".into()))[..]));
        assert!(shown[1..].iter().all(Option::is_none));
        let shown = until(&views, &mut [&mut server], |shown| says(shown, 0, "demo", None));
        // The panel, the count's glyphs, and the button and its label.
        let shown = shown[0].as_deref().unwrap();
        assert_eq!(shown.len(), 6 * (1 + 6 + 2 + chrome("demo", None).len()));
        assert_eq!(shown[..6], vertices(0, "demo", None, None)[..6]);
    }

    /// The first app's view goes ahead, the next ones' on the panels after it; a
    /// new conduit from an app replaces its view on its panel, and stops its last
    /// view's thread. An app with no panel free has its conduit closed, unless a
    /// view ended: it takes that one's panel.
    #[test]
    fn views_take_the_panels_from_ahead() {
        let mut views = Views::default();
        let mut servers: Vec<_> =
            (0..PANELS).map(|n| connect(&mut views, &format!("app-{n}"), Counter::default())).collect();
        let apps = |views: &Views| views.views.each_ref().map(|view| view.as_ref().map(|view| view.app.clone()));
        let expected = std::array::from_fn(|n| Some(format!("app-{n}")));
        assert_eq!(apps(&views), expected);
        let last = Arc::downgrade(&views.views[1].as_ref().unwrap().shared);
        servers[1] = connect(&mut views, "app-1", Counter::default());
        assert_eq!(apps(&views), expected);
        until(&views, &mut [], |_| last.upgrade().is_none());
        let (shell, view) = pair(SocketType::SEQPACKET);
        views.connect("late", shell);
        assert_eq!(apps(&views), expected);
        assert_eq!(rustix::io::read(&view, &mut [0; 16]).unwrap(), 0, "the conduit is closed");
        drop(servers.remove(3));
        until(&views, &mut [], |shown| says(shown, 3, "app-3", Some("ended: closed")));
        let _late = connect(&mut views, "late", Counter::default());
        assert_eq!(views.views[3].as_ref().map(|view| view.app.as_str()), Some("late"));
    }

    /// A view with text left out says so; one whose app closed its conduit stays
    /// as last drawn, and says it ended; so does one whose conduit is none.
    #[test]
    fn the_chrome_says_how_a_view_is() {
        let mut views = Views::default();
        let mut long = connect(&mut views, "long", Counter { count: 0, long: 20_000 });
        let mut closing = connect(&mut views, "closing", Counter::default());
        let shown = until(&views, &mut [&mut long, &mut closing], |shown| {
            says(shown, 0, "long", Some("content left out")) && says(shown, 1, "closing", None)
        });
        let view = shown[1].as_deref().unwrap();
        let view = &view[..view.len() - 6 * chrome("closing", None).len()];
        drop(closing);
        let shown = until(&views, &mut [], |shown| says(shown, 1, "closing", Some("ended: closed")));
        assert!(shown[1].as_deref().unwrap().starts_with(view));
        views.connect("stream", pair(SocketType::STREAM).0);
        let ended = Some("ended: the conduit failed".into());
        until(&views, &mut [], |shown| shown[2].as_deref() == Some(&vertices(2, "stream", None, ended.clone())));
    }

    /// While an app sends a document a millisecond, its view is laid out at most
    /// once in `RELAYOUT`, and last of its latest document. Seen from the frames, a
    /// view handed over late is missed, never made up, so no load fails this.
    #[test]
    fn layouts_are_spaced_and_of_the_latest_document() {
        let root = Box::new(s4_rui::View::<()>::new(view::text(format!("ticks {TICKS}"))).into_protocol());
        let last = Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root, focus: None };
        let layout = Layout::new(&last, VIEWPORT);
        let last = vertices(0, "ticker", Some(&layout.draw(None, &mut Scrolls::default())), None);
        let (start, mut views) = (Instant::now(), Views::default());
        let mut server = connect(&mut views, "ticker", Ticker::default());
        let (mut seen, mut handovers) = (views.shown()[0].clone(), 0);
        until(&views, &mut [&mut server], |shown| {
            let now = shown[0].clone();
            handovers += usize::from(!now.as_ref().zip(seen.as_ref()).is_some_and(|(a, b)| Arc::ptr_eq(a, b)));
            seen = now;
            seen.as_deref() == Some(&last[..])
        });
        let most = start.elapsed().as_millis() / RELAYOUT.as_millis() + 1;
        assert!((1..=most as usize).contains(&handovers), "{handovers} layouts in {:?}", start.elapsed());
    }

    /// Shows `demo`'s view on the first panel, until it is laid out.
    fn shown(views: &mut Views, demo: &Demo) -> Server {
        let mut server = connect(views, "demo", demo.clone());
        until(views, &mut [&mut server], |shown| says(shown, 0, "demo", None));
        server
    }

    /// Gives the view on the first panel `keys`, then turns `server` until its
    /// app's count and selected row are `state`.
    fn keyed(views: &Views, server: &mut Server, keys: &[Key], demo: &Demo, state: (i64, u64)) {
        for &key in keys {
            views.key(0, key);
        }
        until(views, &mut [server], |_| *demo.0.lock().unwrap() == state);
    }

    /// Through the view's thread: Tab and Shift+Tab move the focus among the
    /// buttons, and Enter presses the one focused, the app's count going up, then
    /// down. A key for a panel with no view is dropped.
    #[test]
    fn keys_press_the_buttons_of_the_view_ahead() {
        let (mut views, demo) = (Views::default(), Demo::default());
        let mut server = shown(&mut views, &demo);
        views.key(1, Key::Tab);
        keyed(&views, &mut server, &[Key::Tab, Key::Tab, Key::Enter], &demo, (1, 0));
        keyed(&views, &mut server, &[Key::BackTab, Key::Enter, Key::Enter], &demo, (-1, 0));
    }

    /// A view's thread's work, done in steps: its `Viewer` and `Client`, and the
    /// server of its app at the other end.
    struct Steps {
        viewer: Viewer,
        client: Client,
        server: Server,
        /// The pipe of the keys typed while a layout is made: its ends.
        typing: (OwnedFd, OwnedFd),
    }

    impl Steps {
        /// The view of `app`, laid out once.
        fn new(app: impl App + Send) -> Steps {
            let mut steps = Steps::connected(app);
            steps.lay_out();
            steps
        }

        /// The view of `app`, its document taken but not laid out.
        fn connected(app: impl App + Send) -> Steps {
            let (shell, view) = pair(SocketType::SEQPACKET);
            let (server, client) = (Server::new(view, app).unwrap(), Client::connect(shell, VIEWPORT).unwrap());
            let typing = pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK).unwrap();
            let mut steps = Steps { viewer: Viewer::new(0, "app"), client, server, typing };
            steps.settle();
            steps
        }

        /// Types `keys` while the next layout is made.
        fn type_meanwhile(&self, keys: &[Key]) {
            let bytes: Vec<u8> = keys.iter().flat_map(|&key| Input::Key(key).record()).collect();
            assert_eq!(rustix::io::write(&self.typing.1, &bytes).unwrap(), bytes.len());
        }

        /// Gives the view `keys`, which must not end it.
        fn keys(&mut self, keys: &[Key]) {
            self.viewer.input(&mut self.client, keys.iter().map(|&key| Input::Key(key)), Instant::now()).unwrap();
        }

        /// Gives the view the gaze at `point`, by `now`.
        fn gaze(&mut self, point: Option<[u16; 2]>, now: Instant) {
            self.viewer.input(&mut self.client, [Input::Gaze(point)], now).unwrap();
        }

        /// Lets the gaze dwell until `now`.
        fn dwell(&mut self, now: Instant) {
            self.viewer.dwelt(&mut self.client, now).unwrap();
        }

        /// The `n`th target of the view as last drawn, in the order of the tree,
        /// and the middle of where it shows.
        fn target(&self, n: usize) -> (Target, [u16; 2]) {
            let (target, rect) = self.viewer.shown.as_ref().unwrap().view.targets()[n];
            let [[left, top], [right, bottom]] = rect.unwrap();
            (target, [(left + right) / 2.0, (top + bottom) / 2.0].map(|at| at as u16))
        }

        /// Turns the server, the client taking what it sends, a turn for each
        /// event that can be waiting.
        fn settle(&mut self) {
            for _ in 0..16 {
                assert_eq!(self.server.turn().unwrap(), ControlFlow::Continue(()));
                self.client.try_recv().unwrap();
            }
        }

        fn lay_out(&mut self) {
            self.viewer.lay_out(&mut self.client, &self.typing.0).unwrap();
        }

        /// The last event the app acknowledged.
        fn acknowledged(&self) -> u64 {
            self.client.documents().document().unwrap().input_ack
        }
    }

    /// A press at a node that a patch has since changed is dropped, and the view
    /// goes on. A button whose label its presses change keeps the focus.
    #[test]
    fn a_stale_press_is_dropped() {
        let presses = Presses::default();
        let mut steps = Steps::new(presses.clone());
        steps.keys(&[Key::Tab, Key::Enter]);
        steps.settle();
        assert_eq!(*presses.0.lock().unwrap(), 1);
        // Its button says so: what it means changed, and the view was not laid out again.
        let (focus, drawn) = (steps.viewer.focus, steps.viewer.shown.as_ref().unwrap().drawing);
        assert!(matches!(steps.client.try_send(keys::press(focus.unwrap()).unwrap(), drawn), Err(Error::Stale)));
        let acknowledged = steps.acknowledged();
        steps.keys(&[Key::Enter]);
        steps.settle();
        assert_eq!(steps.acknowledged(), acknowledged, "nothing went");
        steps.lay_out();
        assert_eq!(steps.viewer.focus, focus);
        steps.keys(&[Key::Enter]);
        steps.settle();
        assert_eq!(*presses.0.lock().unwrap(), 2);
    }

    /// A list is one stop, entered at its selected row; the arrows walk its rows,
    /// stopping at the ends, and Enter selects the one focused.
    #[test]
    fn keys_select_the_rows_of_a_list() {
        let demo = Demo::default();
        let mut steps = Steps::new(demo.clone());
        for (keys, state) in [
            (&[Key::Tab, Key::Tab, Key::Tab, Key::Down, Key::Down, Key::Enter][..], (0, 2)),
            (&[Key::Up; 6][..], (0, 2)),
            (&[Key::Enter], (0, 0)),
            (&[Key::Tab, Key::Enter], (-1, 0)),
            (&[Key::BackTab, Key::Down, Key::Down, Key::Down, Key::Down, Key::Down, Key::Enter], (-1, 5)),
        ] {
            steps.keys(keys);
            steps.settle();
            assert_eq!(*demo.0.lock().unwrap(), state, "{keys:?}");
        }
        // Laid out again with row 5 selected, the list is entered there.
        steps.lay_out();
        steps.keys(&[Key::Tab, Key::BackTab, Key::Down, Key::Enter]);
        steps.settle();
        assert_eq!(*demo.0.lock().unwrap(), (-1, 6));
    }

    /// The focus stays on a button, or a row, through the patches its presses
    /// bring, laid out again.
    #[test]
    fn the_focus_stays_through_the_app_s_changes() {
        let demo = Demo::default();
        let mut steps = Steps::new(demo.clone());
        for (keys, state) in
            [(&[Key::Tab, Key::Tab, Key::Enter][..], (1, 0)), (&[Key::Tab, Key::Down, Key::Enter], (1, 1))]
        {
            steps.keys(keys);
            steps.settle();
            assert_eq!(*demo.0.lock().unwrap(), state);
            let focus = steps.viewer.focus;
            steps.lay_out();
            assert_eq!(steps.viewer.focus, focus);
        }
        steps.keys(&[Key::Down, Key::Enter, Key::BackTab, Key::Enter]);
        steps.settle();
        assert_eq!(*demo.0.lock().unwrap(), (2, 2));
    }

    /// A first button that the app focuses at its start, and one that hides
    /// itself when pressed.
    #[derive(Default)]
    struct Hides(bool);

    impl App for Hides {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let column = view::column().child(view::button_at(Id::root("first"), "first", ()));
            s4_rui::View::new(if self.0 { column } else { column.button("hide", ()) })
        }

        fn update(&mut self, _press: (), _cx: &mut Cx<()>) {
            self.0 = true;
        }

        fn start(&mut self, cx: &mut Cx<()>) {
            cx.focus(Id::root("first"));
        }
    }

    /// The focus starts where the document says; once the user's target is gone,
    /// it is on none, not where the document said.
    #[test]
    fn a_target_gone_leaves_no_focus() {
        let mut steps = Steps::new(Hides::default());
        let first = steps.viewer.focus;
        assert!(matches!(first, Some(Target::Button(_))));
        steps.keys(&[Key::Tab]);
        assert!(steps.viewer.focus.is_some() && steps.viewer.focus != first);
        steps.keys(&[Key::Enter]);
        steps.settle();
        steps.lay_out();
        assert_eq!(steps.viewer.focus, None);
    }

    /// A first button that the app focuses at its start, and a second, keyed,
    /// whose presses remove the first; how often it was pressed, as the tests
    /// see it.
    #[derive(Clone, Default)]
    struct Removes(Arc<Mutex<u32>>);

    impl App for Removes {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let first = (*self.0.lock().unwrap() == 0).then(|| view::button_at(Id::root("first"), "first", ()));
            let column = first.into_iter().fold(view::column(), |column, first| column.child(first));
            s4_rui::View::new(column.child(view::button_at(Id::root("second"), "second", ())))
        }

        fn update(&mut self, _press: (), _cx: &mut Cx<()>) {
            *self.0.lock().unwrap() += 1;
        }

        fn start(&mut self, cx: &mut Cx<()>) {
            cx.focus(Id::root("first"));
        }
    }

    /// When the node the document focused goes, and the document's focus with
    /// it, the user's focus stays where it is.
    #[test]
    fn the_document_s_focus_gone_leaves_the_user_s() {
        let removes = Removes::default();
        let mut steps = Steps::new(removes.clone());
        steps.keys(&[Key::Tab, Key::Enter]);
        steps.settle();
        assert_eq!(steps.client.documents().document().unwrap().focus, None);
        let second = steps.viewer.focus;
        steps.lay_out();
        assert_eq!(steps.viewer.focus, second);
        steps.keys(&[Key::Enter]);
        steps.settle();
        assert_eq!(*removes.0.lock().unwrap(), 2);
    }

    /// A key typed while a layout is made is taken as the user saw the view
    /// before: a press at a node the new document changed is dropped.
    #[test]
    fn keys_typed_during_a_layout_are_of_the_view_before() {
        let presses = Presses::default();
        let mut steps = Steps::new(presses.clone());
        steps.keys(&[Key::Tab, Key::Enter]);
        steps.settle();
        steps.type_meanwhile(&[Key::Enter]);
        steps.lay_out();
        steps.settle();
        assert_eq!(*presses.0.lock().unwrap(), 1);
        steps.keys(&[Key::Enter]);
        steps.settle();
        assert_eq!(*presses.0.lock().unwrap(), 2);
    }

    /// Forty buttons in a column, more than the panel shows, and those pressed,
    /// as the tests see them.
    #[derive(Clone, Default)]
    struct Buttons(Arc<Mutex<Vec<usize>>>);

    impl App for Buttons {
        type Message = usize;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<usize> {
            s4_rui::View::new((0..40).fold(view::column(), |column, n| column.button(format!("button {n}"), n)))
        }

        fn update(&mut self, n: usize, _cx: &mut Cx<usize>) {
            self.0.lock().unwrap().push(n);
        }
    }

    /// A focused target that does not show is not pressed.
    #[test]
    fn a_target_that_does_not_show_is_not_pressed() {
        let buttons = Buttons::default();
        let mut steps = Steps::new(buttons.clone());
        steps.keys(&[Key::BackTab, Key::Enter]);
        steps.settle();
        let shown = steps.viewer.shown.as_ref().unwrap();
        assert_eq!(
            shown.view.targets().last().map(|&(target, rect)| (Some(target), rect)),
            Some((steps.viewer.focus, None))
        );
        assert_eq!(*buttons.0.lock().unwrap(), []);
        steps.keys(&[Key::Tab, Key::Enter]);
        steps.settle();
        assert_eq!(*buttons.0.lock().unwrap(), [0]);
    }

    #[test]
    fn an_input_is_a_record() {
        let keys = [Key::Tab, Key::BackTab, Key::Down, Key::Up, Key::Enter].map(Input::Key);
        let gazes = [Some([0, 0]), Some([1291, 860]), Some([u16::MAX; 2]), None].map(Input::Gaze);
        for input in keys.into_iter().chain(gazes) {
            assert_eq!(Input::from_record(input.record()), Some(input));
        }
        assert_eq!(Input::from_record([5, 1, 2, 3, 4]), None);
    }

    /// The inputs waiting on the pipe's end `read`.
    fn told(read: &OwnedFd) -> Vec<Input> {
        let mut bytes = [0; 64 * RECORD];
        let read = rustix::io::read(read, &mut bytes).unwrap_or(0);
        bytes[..read].as_chunks().0.iter().map(|&record| Input::from_record(record).unwrap()).collect()
    }

    /// The view ahead is told the gaze as it comes, leaves, or moves `GAZE_MOVES`
    /// pixels from where it was told; a view the gaze left is told it did; and a
    /// view whose pipe was full is told once it has room.
    #[test]
    fn the_gaze_is_told_as_it_moves() {
        let mut views = Views::default();
        let [two, three] = [2, 3].map(|panel| {
            let (read, input) = pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK).unwrap();
            let shared = Viewer::new(panel, "app").shared;
            views.views[panel] = Some(AppView { app: "app".into(), shared, input, told: None });
            read
        });
        views.gaze(2, None);
        assert_eq!(told(&two), []);
        for point in [[100.7, 200.2], [103.9, 197.5], [97.0, 203.0]] {
            views.gaze(2, Some(point));
        }
        views.gaze(2, Some([104.0, 200.0]));
        assert_eq!(told(&two), [Input::Gaze(Some([100, 200])), Input::Gaze(Some([104, 200]))]);
        views.gaze(3, Some([10.0, 10.0]));
        assert_eq!((told(&two), told(&three)), (vec![Input::Gaze(None)], vec![Input::Gaze(Some([10, 10]))]));
        views.gaze(3, None);
        views.gaze(3, None);
        assert_eq!(told(&three), [Input::Gaze(None)]);
        // Full, then emptied.
        let tab = Input::Key(Key::Tab);
        while views.views[3].as_ref().unwrap().give(tab) {}
        views.gaze(3, Some([10.0, 10.0]));
        let mut waiting = Vec::new();
        while let inputs @ [_, ..] = &told(&three)[..] {
            waiting.extend_from_slice(inputs);
        }
        assert!(waiting.iter().all(|&input| input == tab), "the gaze did not fit");
        views.gaze(3, Some([10.0, 10.0]));
        assert_eq!(told(&three), [Input::Gaze(Some([10, 10]))]);
    }

    /// The gaze moves the focus to a target it rests on for `DWELL`, which is
    /// reported once; held there, or moved within it, it does nothing more, and
    /// it never presses. A key's move then holds until the gaze rests on another
    /// target; one it leaves before then is not focused.
    #[test]
    fn the_gaze_focuses_what_it_rests_on() {
        let demo = Demo::default();
        let mut steps = Steps::new(demo.clone());
        let ([(minus, at_minus), (plus, at_plus)], start) = ([0, 1].map(|n| steps.target(n)), Instant::now());
        let (reported, after) = (steps.acknowledged(), |dwells: u32| start + dwells * DWELL);
        assert_eq!(steps.viewer.focus, None);
        steps.gaze(Some(at_plus), start);
        // A key that moves nothing leaves the gaze dwelling.
        steps.keys(&[Key::Down]);
        steps.dwell(after(1) - Duration::from_millis(1));
        assert_eq!(steps.viewer.focus, None);
        steps.dwell(after(1));
        assert_eq!(steps.viewer.focus, Some(plus));
        let [x, y] = at_plus;
        steps.gaze(Some([x + 3, y + 2]), after(2));
        // Off it and back on: dwelt on again, focused already, with nothing to wait for.
        steps.gaze(None, after(3));
        steps.gaze(Some(at_plus), after(3));
        steps.dwell(after(4));
        assert_eq!(steps.viewer.dwell, None);
        steps.dwell(after(10));
        steps.settle();
        assert_eq!((steps.viewer.focus, steps.acknowledged()), (Some(plus), reported + 1));
        // Tab moves the focus on, to the list, and the gaze on + leaves it there.
        steps.keys(&[Key::Tab]);
        let list = steps.viewer.focus;
        assert!(matches!(list, Some(Target::Row { .. })));
        steps.gaze(Some(at_plus), after(11));
        steps.dwell(after(20));
        assert_eq!(steps.viewer.focus, list);
        // On − too briefly, then long enough.
        steps.gaze(Some(at_minus), after(21));
        steps.gaze(None, after(21) + DWELL / 2);
        steps.dwell(after(30));
        assert_eq!(steps.viewer.focus, list);
        steps.gaze(Some(at_minus), after(31));
        steps.dwell(after(32));
        assert_eq!(steps.viewer.focus, Some(minus));
        steps.settle();
        assert_eq!(*demo.0.lock().unwrap(), (0, 0), "nothing was pressed");
    }

    /// The gaze on a list's row focuses the list there, and Enter selects it.
    #[test]
    fn the_gaze_focuses_a_list_s_row() {
        let demo = Demo::default();
        let mut steps = Steps::new(demo.clone());
        let ((row, at), start) = (steps.target(5), Instant::now());
        assert!(matches!(row, Target::Row { index: 3, .. }), "{row:?}");
        steps.gaze(Some(at), start);
        steps.dwell(start + DWELL);
        assert_eq!(steps.viewer.focus, Some(row));
        steps.keys(&[Key::Enter]);
        steps.settle();
        assert_eq!(*demo.0.lock().unwrap(), (0, 3));
    }

    /// A list of forty rows, more than the panel shows.
    struct Rows;

    impl App for Rows {
        type Message = u64;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<u64> {
            let rows = (0..40).map(|row| ListItem::new(format!("row {row}"))).collect();
            s4_rui::View::new(view::list(rows, std::convert::identity).build())
        }

        fn update(&mut self, _row: u64, _cx: &mut Cx<u64>) {}
    }

    /// Keys that scroll a list under a gaze held still keep the focus: the row
    /// then under the gaze counts as dwelt on.
    #[test]
    fn keys_scrolling_a_list_under_the_gaze_keep_the_focus() {
        let mut steps = Steps::new(Rows);
        let ((first, at), start) = (steps.target(0), Instant::now());
        steps.gaze(Some(at), start);
        steps.dwell(start + DWELL);
        assert_eq!(steps.viewer.focus, Some(first));
        steps.keys(&[Key::Down; 39]);
        let Target::Row { list, .. } = first else { panic!("{first:?}") };
        let last = Some(Target::Row { list, index: 39 });
        assert_eq!(steps.viewer.focus, last);
        assert!(steps.viewer.gazed().is_some_and(|under| under != first), "scrolled under the gaze");
        steps.gaze(Some(at), start + 2 * DWELL);
        steps.dwell(start + 10 * DWELL);
        assert_eq!(steps.viewer.focus, last);
    }

    /// Buttons a and b, and once one is pressed, a new one before them; all keyed.
    #[derive(Default)]
    struct Grows(bool);

    impl App for Grows {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let new = self.0.then(|| view::button_at(Id::root("new"), "new", ()));
            let column = new.into_iter().fold(view::column(), |column, new| column.child(new));
            let [a, b] = ["a", "b"].map(|name| view::button_at(Id::root(name), name, ()));
            s4_rui::View::new(column.child(a).child(b))
        }

        fn update(&mut self, _press: (), _cx: &mut Cx<()>) {
            self.0 = true;
        }
    }

    /// A layout that puts another target under a gaze held still starts no
    /// dwell: the focus a key moved stays.
    #[test]
    fn a_layout_never_starts_a_dwell() {
        let mut steps = Steps::new(Grows::default());
        let ([(a, at), (b, _)], start) = ([0, 1].map(|n| steps.target(n)), Instant::now());
        steps.gaze(Some(at), start);
        steps.dwell(start + DWELL);
        assert_eq!(steps.viewer.focus, Some(a));
        steps.keys(&[Key::Tab, Key::Enter]);
        steps.settle();
        steps.lay_out();
        assert_eq!(steps.viewer.focus, Some(b));
        assert!(steps.viewer.gazed().is_some_and(|under| under != a), "another target is under the gaze");
        steps.gaze(Some(at), start + 2 * DWELL);
        steps.dwell(start + 10 * DWELL);
        assert_eq!(steps.viewer.focus, Some(b));
    }

    /// The first layout under a gaze held still keeps the focus where the
    /// document says.
    #[test]
    fn the_first_layout_under_the_gaze_keeps_the_document_s_focus() {
        let at = Steps::new(Hides::default()).target(1).1;
        let (mut steps, start) = (Steps::connected(Hides::default()), Instant::now());
        steps.gaze(Some(at), start);
        steps.lay_out();
        steps.dwell(start + 10 * DWELL);
        assert_eq!(steps.viewer.gazed(), Some(steps.target(1).0));
        assert_eq!(steps.viewer.focus, Some(steps.target(0).0));
    }

    /// Buttons a, b and c, keyed: a focused by the app at its start, and c once
    /// one is pressed.
    struct Moves;

    impl App for Moves {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let buttons = ["a", "b", "c"].map(|name| view::button_at(Id::root(name), name, ()));
            s4_rui::View::new(buttons.into_iter().fold(view::column(), |column, button| column.child(button)))
        }

        fn update(&mut self, _press: (), cx: &mut Cx<()>) {
            cx.focus(Id::root("c"));
        }

        fn start(&mut self, cx: &mut Cx<()>) {
            cx.focus(Id::root("a"));
        }
    }

    /// A dwell under way goes on through a layout that keeps the focus and what
    /// is under the gaze, and ends at one where the document moves the focus.
    #[test]
    fn a_layout_keeps_a_dwell_unless_the_document_moves_the_focus() {
        let demo = Demo::default();
        let mut steps = Steps::new(demo.clone());
        let ((minus, at), start) = (steps.target(0), Instant::now());
        steps.keys(&[Key::Tab, Key::Tab, Key::Enter]);
        steps.gaze(Some(at), start);
        steps.settle();
        steps.lay_out();
        assert_eq!(*demo.0.lock().unwrap(), (1, 0));
        steps.dwell(start + DWELL);
        assert_eq!(steps.viewer.focus, Some(minus));
        let mut steps = Steps::new(Moves);
        let ([(a, _), (b, at), (c, _)], start) = ([0, 1, 2].map(|n| steps.target(n)), Instant::now());
        assert_eq!(steps.viewer.focus, Some(a));
        steps.keys(&[Key::Enter]);
        steps.gaze(Some(at), start);
        steps.settle();
        steps.lay_out();
        assert_eq!((steps.viewer.focus, steps.viewer.gazed()), (Some(c), Some(b)));
        steps.dwell(start + 10 * DWELL);
        assert_eq!(steps.viewer.focus, Some(c));
    }

    /// Through the view's thread: the gaze resting on + focuses it, and Enter
    /// presses it.
    #[test]
    fn the_gaze_focuses_through_the_view_s_thread() {
        let at = Steps::new(Demo::default()).target(1).1;
        let (mut views, demo) = (Views::default(), Demo::default());
        let mut server = shown(&mut views, &demo);
        let drawn = views.shown()[0].clone().unwrap();
        views.gaze(0, Some(at.map(f32::from)));
        until(&views, &mut [&mut server], |shown| shown[0].as_ref().is_some_and(|now| !Arc::ptr_eq(now, &drawn)));
        keyed(&views, &mut server, &[Key::Enter], &demo, (1, 0));
    }

    /// The chrome is above its panel: the app's name, then its status after it.
    #[test]
    fn the_chrome_is_above_the_panel() {
        let name = chrome("demo", None);
        let both = chrome("demo", Some("ended: closed"));
        assert!(!name.is_empty() && both.len() > name.len() && both[..name.len()] == name);
        for Quad { rect: [[left, top], [_, bottom]], .. } in &both {
            // A glyph's quad reaches a little past its pen.
            assert!(*left >= -0.2 * NAME && -ABOVE <= *top && *bottom <= 0.0, "{both:?}");
        }
        let name_right = name.iter().map(|quad| quad.rect[1][0]).fold(0.0, f32::max);
        assert!(both[name.len()..].iter().all(|quad| quad.rect[0][0] > name_right));
    }
}
