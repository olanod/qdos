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

use panels::{Color, Layout, PANEL, Quad, SOLID, Scrolls, View};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
    pipe::{PipeFlags, pipe_with},
};
use s4_conduit::{Client, Error};

use crate::scene::{PANELS, VIEWPORT, Vertex, placed};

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
    /// The end of a pipe that its thread watches: dropped, it stops the thread.
    _stop: OwnedFd,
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
        let vertices = vertices(panel, app, None, status(None, None)).into();
        let shared = Arc::new(Mutex::new(Handover { vertices, ended: false }));
        let viewer = Viewer { panel, app: app.into(), shared: shared.clone(), view: None, scrolls: Scrolls::default() };
        let spawned = pipe_with(PipeFlags::CLOEXEC).map_err(io::Error::from).and_then(|(stopped, stop)| {
            thread::Builder::new().name(format!("view {app}")).spawn(move || viewer.run(socket, stopped))?;
            Ok(stop)
        });
        match spawned {
            Ok(stop) => {
                eprintln!("App {app}: its view shows in slot {}", panel + 1);
                self.views[panel] = Some(AppView { app: app.into(), shared, _stop: stop });
            }
            Err(e) => eprintln!("App {app}: no thread for its view: {e}"),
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
    /// Its last layout, drawn.
    view: Option<View>,
    scrolls: Scrolls,
}

impl Viewer {
    /// Shows the app's view over its conduit `socket` until the view ends, and
    /// says so, or `stop` closes.
    fn run(mut self, socket: OwnedFd, stop: OwnedFd) {
        if let Err(why) = self.serve(socket, &stop) {
            self.hand_over(Some(why));
            eprintln!("App {}: its view ended: {why}", self.app);
        }
    }

    /// Takes in what the app sends over `socket`, and lays its document out again
    /// once it changed, at most once in `RELAYOUT`, until `stop` closes; or fails
    /// with why the view ended.
    fn serve(&mut self, socket: OwnedFd, stop: &OwnedFd) -> Result<(), &'static str> {
        let mut client = Client::connect(socket, VIEWPORT).map_err(|e| ended(&e))?;
        // Whether the document changed since it was last laid out, and when it may
        // be laid out next.
        let (mut changed, mut next) = (false, Instant::now());
        loop {
            let wait = changed.then(|| Timespec::try_from(next.saturating_duration_since(Instant::now())).ok());
            let mut fds = [PollFd::new(&client, PollFlags::IN), PollFd::new(stop, PollFlags::IN)];
            match poll(&mut fds, wait.flatten().as_ref()) {
                Ok(_) | Err(Errno::INTR) => {}
                Err(_) => return Err("failed"),
            }
            let [sent, stopped] = fds.map(|fd| !fd.revents().is_empty());
            if stopped {
                return Ok(());
            }
            changed |= sent && client.try_recv().map_err(|e| ended(&e))?;
            if changed && Instant::now() >= next {
                changed = false;
                if let Some(document) = client.documents().document() {
                    let layout = Layout::new(document, VIEWPORT);
                    self.view = Some(layout.draw(layout.focus(), &mut self.scrolls));
                    self.hand_over(None);
                }
                next = Instant::now() + RELAYOUT;
            }
        }
    }

    /// Hands over the view as last drawn, `ended` if it did.
    fn hand_over(&self, ended: Option<&str>) {
        let view = self.view.as_ref();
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
        s4_rui::{self, App, Cx, Subscriptions, ViewContext, view},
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
