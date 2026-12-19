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
use s4_conduit::{Client, Drawing, Error, s4_protocol::NodeId};

use crate::{
    keys::{self, Key},
    scene::{PANELS, VIEWPORT, Vertex, placed},
};

/// The least time between the end of a view's layout and the start of its next.
const RELAYOUT: Duration = Duration::from_millis(33);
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
    /// The end of a pipe its thread reads keys from, a byte each: dropped, it
    /// stops the thread.
    keys: OwnedFd,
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
        // Neither end waits: a key for a thread that has many waiting is dropped.
        let pipe = pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK).map_err(io::Error::from);
        let spawned = pipe.and_then(|(read, keys)| {
            thread::Builder::new().name(format!("view {app}")).spawn(move || viewer.run(socket, read))?;
            Ok(keys)
        });
        match spawned {
            Ok(keys) => {
                eprintln!("App {app}: its view shows in slot {}", panel + 1);
                self.views[panel] = Some(AppView { app: app.into(), shared, keys });
            }
            Err(e) => eprintln!("App {app}: no thread for its view: {e}"),
        }
    }

    /// Gives `key` to the view on `panel`, if any. A view whose thread has many
    /// keys waiting drops it, as does one that ended: Rust's runtime ignores
    /// SIGPIPE.
    pub fn key(&self, panel: usize, key: Key) {
        if let Some(view) = self.views.get(panel).and_then(Option::as_ref) {
            let _ = rustix::io::write(&view.keys, &[key.byte()]);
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
        Viewer { panel, app: app.into(), shared, shown: None, scrolls: Scrolls::default(), focus: None }
    }

    /// Shows the app's view over its conduit `socket`, with the keys that come
    /// on `keys`, until the view ends, and says so, or `keys` closes.
    fn run(mut self, socket: OwnedFd, keys: OwnedFd) {
        if let Err(why) = self.serve(socket, &keys) {
            self.hand_over(Some(why));
            eprintln!("App {}: its view ended: {why}", self.app);
        }
    }

    /// Takes the keys that come on `keys` and what the app sends over `socket`,
    /// and lays its document out again once it changed, at most once in
    /// `RELAYOUT`, until `keys` closes; or fails with why the view ended.
    fn serve(&mut self, socket: OwnedFd, keys: &OwnedFd) -> Result<(), &'static str> {
        let mut client = Client::connect(socket, VIEWPORT).map_err(|e| ended(&e))?;
        // Whether the document changed since it was last laid out, and when it may
        // be laid out next.
        let (mut changed, mut next) = (false, Instant::now());
        loop {
            let wait = changed.then(|| Timespec::try_from(next.saturating_duration_since(Instant::now())).ok());
            let mut fds = [PollFd::new(&client, PollFlags::IN), PollFd::new(keys, PollFlags::IN)];
            match poll(&mut fds, wait.flatten().as_ref()) {
                Ok(_) | Err(Errno::INTR) => {}
                Err(_) => return Err("failed"),
            }
            let [sent, keyed] = fds.map(|fd| fd.revents());
            if keyed.contains(PollFlags::HUP) {
                return Ok(());
            }
            // First, as the user saw the view as last drawn.
            if !keyed.is_empty() {
                self.take_keys(&mut client, keys)?;
            }
            changed |= !sent.is_empty() && client.try_recv().map_err(|e| ended(&e))?;
            if changed && Instant::now() >= next {
                changed = false;
                self.lay_out(&mut client, keys)?;
                next = Instant::now() + RELAYOUT;
            }
        }
    }

    /// Takes the keys waiting on `keys` (`Viewer::keys`).
    fn take_keys(&mut self, client: &mut Client, keys: &OwnedFd) -> Result<(), &'static str> {
        let mut bytes = [0; 16];
        loop {
            let read = match rustix::io::read(keys, &mut bytes) {
                Ok(read) => read,
                Err(Errno::AGAIN | Errno::INTR) => 0,
                Err(_) => return Err("failed"),
            };
            self.keys(client, bytes.iter().take(read).filter_map(|&byte| Key::from_byte(byte)))?;
            if read < bytes.len() {
                return Ok(());
            }
        }
    }

    /// Lays out the document `client` has, if any, draws it and hands it over;
    /// the keys that came on `keys` meanwhile are taken first, as the user saw
    /// the view before. The focus is where the document says at the first
    /// layout and once the document moves it to a node, and else on its target
    /// if the layout has it.
    fn lay_out(&mut self, client: &mut Client, keys: &OwnedFd) -> Result<(), &'static str> {
        let (Some(document), Some(drawing)) = (client.documents().document(), client.drawing()) else { return Ok(()) };
        let (layout, asked) = (Layout::new(document, VIEWPORT), document.focus);
        self.take_keys(client, keys)?;
        self.focus = match (&self.shown, asked) {
            (Some(shown), Some(_)) if shown.asked != asked => layout.focus(),
            (Some(_), _) => self.focus.filter(|&target| layout.has(target)),
            (None, _) => layout.focus(),
        };
        let view = layout.draw(self.focus, &mut self.scrolls);
        self.shown = Some(Shown { layout, drawing, asked, view });
        self.hand_over(None);
        Ok(())
    }

    /// Moves the focus as `keys` ask, among the targets of the view as last drawn,
    /// and sends `client`'s app each report of the focus moved, and each press of
    /// a focused target that shows, bound to the drawing it came from; each move
    /// draws the view again, as the user will see it, and the last drawing is
    /// handed over.
    fn keys(&mut self, client: &mut Client, keys: impl IntoIterator<Item = Key>) -> Result<(), &'static str> {
        let Some(shown) = &mut self.shown else { return Ok(()) };
        let mut drawn = false;
        for key in keys {
            let event = if key == Key::Enter {
                let shows =
                    |focus| shown.view.targets().iter().any(|&(target, rect)| target == focus && rect.is_some());
                self.focus.filter(|&focus| shows(focus)).and_then(keys::press)
            } else {
                let from = self.focus;
                self.focus = keys::moved(shown.view.targets(), |list| shown.layout.entry(list), from, key);
                if self.focus != from {
                    shown.view = shown.layout.draw(self.focus, &mut self.scrolls);
                    drawn = true;
                }
                keys::report(from, self.focus)
            };
            if let Some(event) = event {
                match client.try_send(event, shown.drawing) {
                    Ok(_) | Err(Error::Stale) => {}
                    Err(e) => return Err(ended(&e)),
                }
            }
        }
        if drawn {
            self.hand_over(None);
        }
        Ok(())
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
        Error::Session(_) | Error::Effect | Error::App(_) | Error::System(_) => "failed",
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
            let (shell, view) = pair(SocketType::SEQPACKET);
            let (server, client) = (Server::new(view, app).unwrap(), Client::connect(shell, VIEWPORT).unwrap());
            let typing = pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK).unwrap();
            let mut steps = Steps { viewer: Viewer::new(0, "app"), client, server, typing };
            steps.settle();
            steps.lay_out();
            steps
        }

        /// Types `keys` while the next layout is made.
        fn type_meanwhile(&self, keys: &[Key]) {
            let bytes: Vec<u8> = keys.iter().map(|key| key.byte()).collect();
            assert_eq!(rustix::io::write(&self.typing.1, &bytes).unwrap(), bytes.len());
        }

        /// Gives the view `keys`, which must not end it.
        fn keys(&mut self, keys: &[Key]) {
            self.viewer.keys(&mut self.client, keys.iter().copied()).unwrap();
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
