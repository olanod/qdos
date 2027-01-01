use super::*;
use std::{cell::RefCell, ops::ControlFlow, sync::mpsc::channel};

use glasses::Quat;
use models::{Detail, Material};
use panels::DIP;
use qdos::{sound, wifi};
use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
use s4_conduit::{
    Server,
    panel::stands,
    s4_protocol::{
        Document, MainAlign, NodeId, Route, VirtualizationSpec, WidgetInstance,
        spatial::{Transform, poses::Pose},
    },
    s4_rui::{
        self, App, Command, Cx, Effect, Field, Id, ListItem, MenuItem, NodeBuilder, Picture, ScrollAxis,
        Subscriptions, Tone, ViewContext, view,
    },
    world::{Body, arrives, goes, pulled, thing, without_floor, world},
};
use speech::{
    Heard, Line, ShellEnd, Stopped, ToVoice,
    speaker::{Said, ToSpeaker},
};

use crate::{
    gpu::{board, cube},
    pad::{self, tests::at},
    scene::{
        Of, PAD, SIDE, Scene,
        tests::{aside, on, placed},
    },
    speaker::tests::Mouth,
    voice::tests::{Ear, logged},
};

/// `levels`, on a panel that asks for nothing.
fn levels(panel: usize, app: &str, view: &View, status: Option<&str>) -> Vec<Level> {
    super::levels(panel.into(), VIEWPORT, view, &chrome(Some(app), status, None))
}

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

/// A switch, whether it is on, and whether the app lets it be turned; and what it was
/// turned to, each time.
#[derive(Clone, Default)]
struct Switch(Arc<Mutex<(bool, bool, Vec<bool>)>>);

impl App for Switch {
    type Message = bool;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<bool> {
        s4_rui::View::new(view::column().child(view::switch("on", self.0.lock().unwrap().0, |on| on)))
    }

    fn update(&mut self, on: bool, _cx: &mut Cx<bool>) {
        let (is, lets, turned) = &mut *self.0.lock().unwrap();
        turned.push(on);
        if *lets {
            *is = on;
        }
    }
}

/// Switches that are alike, by number, under a button that drops the first; and which were
/// turned.
#[derive(Clone)]
struct Alike(Arc<Mutex<(Vec<u32>, Vec<u32>)>>);

impl App for Alike {
    /// The switch turned, or none for the button.
    type Message = Option<u32>;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<Option<u32>> {
        let page = view::column().button("Drop", None);
        let switches = self.0.lock().unwrap().0.clone();
        let switch = |n| view::switch("on", false, move |_| Some(n));
        s4_rui::View::new(switches.into_iter().fold(page, |page, n| page.child(switch(n))))
    }

    fn update(&mut self, turned: Option<u32>, _cx: &mut Cx<Option<u32>>) {
        let (switches, all) = &mut *self.0.lock().unwrap();
        match turned {
            Some(n) => all.push(n),
            None => drop(switches.remove(0)),
        }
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

/// A page with the command `CLOSE` on its root, or in it, and whether that is enabled; and how
/// often the app was asked to close, which changes nothing in it: its question is up already.
#[derive(Clone, Default)]
struct Draft {
    inside: bool,
    disabled: bool,
    asked: Arc<AtomicU64>,
}

impl App for Draft {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
        let close = Command::new(CLOSE, "Close", ()).unwrap().enabled(!self.disabled);
        let page = view::column().text("Save the list?");
        s4_rui::View::new(if self.inside {
            page.child(view::column().command(close).unwrap().build())
        } else {
            page.command(close).unwrap()
        })
    }

    fn update(&mut self, _close: (), _cx: &mut Cx<()>) {
        self.asked.fetch_add(1, Ordering::Relaxed);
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
    views.connect(name, shell, May::default());
    Server::new(view, app).unwrap()
}

type Frame = [Option<Shown>; PANELS];

/// The levels panel `panel` shows of its view, if any.
fn levels_on(shown: &Frame, panel: usize) -> Option<&[Level]> {
    shown[panel].as_ref().map(|shown| &shown.levels[..])
}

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

/// Whether panel `panel` shows the notice `text`, and nothing else.
fn notes(shown: &Frame, panel: usize, text: &str) -> bool {
    levels_on(shown, panel) == Some(&notice(panel.into(), VIEWPORT, text).levels[..])
}

/// Whether panel `panel` shows `app`'s view, its chrome saying `status`.
fn says(shown: &Frame, panel: usize, app: &str, status: Option<&str>) -> bool {
    shown[panel].as_ref().is_some_and(|shown| chrome_is(shown, panel, app, status))
}

fn chrome_is(shown: &Shown, panel: usize, app: &str, status: Option<&str>) -> bool {
    shown.levels[0].ink.ends_with(&placed(panel, &chrome(Some(app), status, None)))
}

/// A view with as many quads as there may be, under as long a chrome, has its panel's
/// share of a frame's vertices, but for the 128 quads kept for the pills of scrolls.
#[test]
fn a_full_panel_is_within_its_share() {
    let dots = |_| view::column::<()>().text(".".repeat(300)).build().height_units(0.0);
    let root = (0..40).map(dots).fold(view::column(), |column, line| column.child(line));
    let view = drawn(s4_rui::View::new(root).into_protocol());
    let levels = levels(0, &"W".repeat(2 * CHROME_QUADS), &view, None);
    let vertices: usize = levels.iter().map(|level| level.solid.len() + level.ink.len()).sum();
    assert!(view.cut());
    let small = panels::max_quads(crate::gpu::MOST) + 1;
    let menu = panels::max_quads(MENU) + CHROME_QUADS;
    let marker = crate::voice::MARKER_QUADS;
    let views = scene::MAX_VERTICES - 6 * (panels::max_quads(PAD) + menu + small + 2 + marker);

    assert_eq!(vertices + 6 * 128, views / PANELS);
}

/// With no view at all, the first panel says that nothing is open. A view speaks for
/// itself in its own place, whatever the others show: that its app is starting, until it
/// is laid out, as when a new conduit replaces it, or that it stopped before.
#[test]
fn a_view_says_how_it_is_until_it_shows() {
    let mut views = Views::default();
    let shown = views.shown();
    assert!(notes(&shown, 0, "Nothing is open yet") && shown[1..].iter().all(Option::is_none));
    let late = connect(&mut views, "late", Counter::default());
    let mut demo = connect(&mut views, "demo", Counter::default());
    let shown = views.shown();
    assert!(notes(&shown, 0, "late is starting…") && notes(&shown, 1, "demo is starting…"));
    let shown = until(&views, &mut [&mut demo], |shown| says(shown, 1, "demo", None));
    assert!(notes(&shown, 0, "late is starting…") && shown[2..].iter().all(Option::is_none));
    drop(late);
    let shown = until(&views, &mut [], |shown| notes(shown, 0, "late stopped before it showed anything"));
    assert!(says(&shown, 1, "demo", None));
    let _new = connect(&mut views, "demo", Counter::default());
    assert!(notes(&views.shown(), 1, "demo is starting…"));
}

/// What an app says that has a world with a cube in it or not, as it was told last.
struct Outside(mpsc::Receiver<bool>, bool);

impl App for Outside {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
        let page = view::column().text(if self.1 { "outside" } else { "inside" });
        let (cube, group) = cube(Material::Satin, Detail::High);
        let thing = thing(&Body::new(&cube, &[&group]).unwrap(), models::Pose::IDENTITY).unwrap();
        s4_rui::View::new(if self.1 { page.child(world().unwrap().child(thing)) } else { page })
    }

    fn update(&mut self, _look: (), _cx: &mut Cx<()>) {
        self.1 = self.0.try_iter().last().unwrap_or(self.1);
    }

    fn subscriptions(&self) -> Subscriptions<()> {
        Subscriptions::new().timer("look", 5, |_| ())
    }
}

/// Counts the presses of two buttons on the screen of a thing in its world, where a field and a switch are too:
/// "Back", which goes with the second press of the other, and one that is called something else after its third.
/// And how often it hears of a pull: its world goes on by as much. So many characters go across the screen.
struct Sign([usize; 3], u32);

impl App for Sign {
    type Message = usize;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<usize> {
        let (model, groups) = board();
        let body = Body::new(&model, &groups.each_ref()).unwrap();
        let [back, next, pulls] = self.0;
        // As wide.
        let row = view::row().button(if next < 3 { "Spot" } else { "Stop" }, 1);
        let sign = view::column()
            .child(view::field("beans", |_| 9))
            .child(view::switch("Hose", false, |_| 9))
            .text(format!("{} of 5, {back} back", next % 3))
            .child(if next < 2 { row.button("Back", 0) } else { row });
        let thing = thing(&body, models::Pose::IDENTITY).unwrap().screen("front", sign).columns(self.1);
        let world = goes(without_floor().unwrap(), &[(right(pulls as f32), Duration::ZERO)]);
        let world = pulled(world, |_| 2).unwrap().child(thing);
        s4_rui::View::new(view::column().button("Next", 0).child(world))
    }

    fn update(&mut self, pressed: usize, _cx: &mut Cx<usize>) {
        self.0[pressed] += 1;
    }
}

/// What an app says on a screen in its world is not on its panel. A press is for the button that the user looks at,
/// or for the only one if they look beside all: it is down at once, and comes up. A switch or a field takes none,
/// nor does a view that is gone but for the frames, unless the buttons are the same. It is laid out with the panel,
/// and changes without another world.
#[test]
fn a_screen_in_the_world_is_pressed() {
    s4_conduit::world::ACROSS.step_by(18).for_each(is_pressed);
}

fn is_pressed(columns: u32) {
    let mut steps = Steps::connecting(0, Sign([0; 3], columns));
    while !steps.viewer.changed {
        assert_eq!(steps.server.turn().unwrap(), ControlFlow::Continue(()));
        steps.viewer.receive(&mut steps.client).unwrap();
    }
    steps.lay_out();
    assert!(steps.viewer.on_screen.is_none() && !steps.viewer.changed);
    // Now the files of the thing come, and nothing else.
    steps.settle();
    assert!(steps.viewer.lays_out_at().is_some());
    steps.lay_out();
    assert_eq!(steps.viewer.shown.as_ref().unwrap().view.targets().len(), 1);
    let world = |steps: &Steps| steps.viewer.shared.world().clone().unwrap();
    let small = |steps: &Steps| world(steps).small.unwrap();
    let (first, now) = (world(&steps), Instant::now());
    let old = small(&steps).nth;
    let woken = Arc::new(AtomicU64::new(0));
    let wakes = woken.clone();
    steps.viewer.wake = Some(Arc::new(move || _ = wakes.fetch_add(1, Ordering::Relaxed)));
    // Whether a press with the look there is of something; and what the app says then.
    let press = |steps: &mut Steps, looks: Option<([f32; 2], u64)>| {
        let looked = small(steps);
        let looks = looks.map(|(at, nth)| Looked { at, nth });
        woken.store(0, Ordering::Relaxed);
        steps.viewer.input(&mut steps.client, [Input::Behind(looks), Input::PressBehind], now).unwrap();
        let pressed = small(steps);
        steps.viewer.come_up(now + HELD / 2);
        assert!(Arc::ptr_eq(&small(steps), &pressed));
        steps.viewer.come_up(now + HELD);
        let up = small(steps);
        let woken = woken.load(Ordering::Relaxed);
        steps.settle();
        assert!(Arc::ptr_eq(&small(steps), &up), "it is laid out for each document");
        steps.lay_out();
        let is_down = !Arc::ptr_eq(&looked, &pressed);
        assert_eq!(steps.viewer.shared.went_down.swap(false, Ordering::Relaxed), is_down, "{looks:?}");
        assert_eq!((is_down, woken), (!Arc::ptr_eq(&pressed, &up), if is_down { 2 } else { 0 }), "{looks:?}");
        let root = format!("{:?}", steps.client.documents().document().unwrap().root);
        let says = (0..9).find(|n| root.contains(&format!("{} of 5, {} back", n % 3, n / 3)));
        (is_down, says.unwrap())
    };
    let targets = steps.viewer.on_screen.as_ref().unwrap().targets();
    let [field, switch, next, back] = targets[..] else { panic!("{targets:?}") };
    // On the text between them.
    let beside = [next[0], (switch[1] + next[1]) / 2.0 + 8.0];
    for (at, is) in [(beside, (false, 0)), (field, (false, 0)), (switch, (false, 0)), (back, (true, 3))] {
        assert_eq!(press(&mut steps, Some((at, old))), is, "{at:?}");
    }
    // It says something else now, over the same buttons.
    assert_eq!(press(&mut steps, Some((next, old))), (true, 4));
    assert_eq!(press(&mut steps, Some((next, old))), (true, 5));
    // Now one button is gone.
    let new = small(&steps).nth;
    assert!(new != old);
    assert_eq!(press(&mut steps, Some((next, old))), (false, 5));
    assert_eq!([press(&mut steps, None), press(&mut steps, Some((switch, new)))], [(false, 5); 2]);
    assert_eq!(press(&mut steps, Some((beside, new))), (true, 3));
    assert!(small(&steps).nth != new, "the button says something else");
    assert!(world(&steps).are(&first));
}

/// The whole of a screen in the world, to press. It tells of each press, and of how the user pulls at that world.
struct Pane(mpsc::Sender<Option<Pull>>);

impl App for Pane {
    type Message = Option<Pull>;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<Option<Pull>> {
        let (model, groups) = board();
        let body = Body::new(&model, &groups.each_ref()).unwrap();
        let pane = view::column().width_fraction(1.0).height_fraction(1.0).text("Beans").on_press("Open", None);
        let thing = thing(&body, models::Pose::IDENTITY).unwrap().screen("front", pane);
        s4_rui::View::new(view::column().child(pulled(world().unwrap(), Some).unwrap().child(thing)))
    }

    fn update(&mut self, told: Option<Pull>, _cx: &mut Cx<Option<Pull>>) {
        self.0.send(told).unwrap();
    }
}

/// What has no surface has none as it is pressed either: what is behind the screen shows all the time.
#[test]
fn a_press_covers_nothing_of_the_world() {
    let mut steps = Steps::connecting(0, Pane(mpsc::channel().0));
    steps.settle();
    steps.lay_out();
    steps.settle();
    let screen = steps.viewer.on_screen.as_mut().unwrap();
    let drawn = |screen: &OnScreen| format!("{:?}", screen.levels());
    let (rests, at, nth) = (drawn(screen), screen.targets()[0], screen.small.nth);
    screen.look(Some(Looked { at, nth }));
    let now = Instant::now();
    assert!(screen.press(now).is_some() && screen.comes_up.is_some() && screen.draws());
    assert_eq!(drawn(screen), rests);
}

/// A press on a screen in the world counts though the app is told first that the user has hold of that, and says
/// anew where it is.
#[test]
fn a_screen_is_pressed_in_a_world_that_is_held() {
    let mut steps = Steps::connecting(0, Sign([0; 3], 36));
    steps.settle();
    steps.lay_out();
    steps.settle();
    let (now, nth) = (Instant::now(), steps.viewer.on_screen.as_ref().unwrap().small.nth);
    let [.., next, _] = steps.viewer.on_screen.as_ref().unwrap().targets()[..] else { panic!() };
    *steps.viewer.shared.pulls() = Some(Pulls { goes_on: true, ..Pulls::default() });
    steps.viewer.shared.pulls().as_mut().unwrap().goes(pulls(0.0));
    steps.viewer.shared.pulls().as_mut().unwrap().due = 1;
    steps.viewer.tells_pulls(&mut steps.client).unwrap();
    // The app has said so before the press comes, and the view not taken that in.
    (0..4).for_each(|_| assert_eq!(steps.server.turn().unwrap(), ControlFlow::Continue(())));
    let looks = Input::Behind(Some(Looked { at: next, nth }));
    steps.viewer.input(&mut steps.client, [looks, Input::PressBehind], now).unwrap();
    steps.settle();
    let root = format!("{:?}", steps.client.documents().document().unwrap().root);
    assert!(root.contains("1 of 5, 0 back"), "{root}");
}

/// The look and a press on a screen in the world are for the app whose world shows.
#[test]
fn a_look_behind_is_for_the_app_that_has_the_world() {
    let (mut views, [one, two]) = (Views::default(), [0; 2].map(|_| inputs().unwrap()));
    views.views[1] = Some(unserved(1, one.0));
    views.views[2] = Some(unserved(2, two.0));
    *views.views[2].as_ref().unwrap().shared.world() = Some(Things::default());
    views.press_behind();
    let at = |at, nth| Some(Looked { at: [at; 2], nth });
    for looks in [at(5.0, 0), at(5.2, 0), at(9.0, 0), at(9.0, 1), None] {
        views.looks_behind(looks);
        views.press_behind();
    }
    assert_eq!(one.1.take().unwrap(), []);
    let [first, further, other] = [at(5.0, 0), at(9.0, 0), at(9.0, 1)].map(Input::Behind);
    let press = Input::PressBehind;
    let told = [first, press, press, further, press, other, press, Input::Behind(None)];
    assert_eq!(two.1.take().unwrap(), told);
}

/// With the glasses a press is for what one looks at in the world, and only beside that a pull with no way: not
/// while nobody knows where they look.
#[test]
fn a_press_beside_all_in_the_world_is_a_pull() {
    let (mut views, (give, takes)) = (Views::default(), inputs().unwrap());
    let view = unserved(1, give);
    (*view.shared.world(), *view.shared.pulls()) = (Some(Things::default()), Some(Pulls::default()));
    views.views[1] = Some(view);
    let looks = Some(Looked { at: [5.0; 2], nth: 0 });
    let on = (looks, true, vec![Input::Behind(looks), Input::PressBehind], vec![]);
    let lost = (None, false, vec![Input::Behind(None)], vec![]);
    for (at, tracks, told, pulled) in [on, lost, (None, true, vec![], vec![ends(0.0)])] {
        views.looks_behind(at);
        views.press_beside(tracks);
        assert_eq!(takes.take().unwrap(), told);
        let pulls = views.views[1].as_ref().unwrap().shared.pulls();
        assert_eq!(pulls.as_ref().unwrap().waits, pulled);
    }
}

/// A world shows while an app that may have one says so, however often it changes that, and no
/// longer than its view and the app last, whatever the others do or say. What stands in it comes too.
#[test]
fn a_world_is_there_while_its_app_says_so() {
    let mut views = Views::default();
    let outside = |views: &mut Views, name: &str, may| {
        let ((shell, view), (tell, told)) = (pair(SocketType::SEQPACKET), mpsc::channel());
        views.connect(name, shell, May { have_world: may, ..May::default() });
        (tell, Server::new(view, Outside(told, false)).unwrap())
    };
    let (tell_other, mut other) = outside(&mut views, "other", false);
    let page = |shown: &Frame| levels_on(shown, 0).map(|levels| levels[0].ink.len());
    let inside = page(&until(&views, &mut [&mut other], |shown| says(shown, 0, "other", None)));
    tell_other.send(true).unwrap();
    until(&views, &mut [&mut other], |shown| page(shown) != inside);
    assert!(views.world().is_none());
    for held in [true, false] {
        let (tell, mut demo) = outside(&mut views, "demo", true);
        views.app_ended("other");
        assert!(views.world().is_none());
        for is in [true, false].repeat(5).into_iter().chain([true]) {
            tell.send(is).unwrap();
            until(&views, &mut [&mut demo, &mut other], |_| views.world().is_some() == is);
        }
        until(&views, &mut [&mut demo], |_| views.world().is_some_and(|things| things.floor && things.len() == 1));
        if held {
            views.app_ended("demo");
            assert!(views.world().is_none());
        }
        drop(demo);
        until(&views, &mut [], |_| views.views[1].as_ref().is_some_and(AppView::ended));
        assert!(views.world().is_none());
    }
}

/// Whose world goes so far to the right as it was told last, or if `follows`, without a way; and how often it heard
/// that this is there.
struct Arrives(mpsc::Receiver<(f32, bool)>, (f32, bool), usize);

impl App for Arrives {
    type Message = bool;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<bool> {
        let (to, follows) = self.1;
        let way = [(right(to), Duration::from_secs(u64::from(!follows)))];
        let world = arrives(goes(without_floor().unwrap(), &way), |_| true).unwrap();
        s4_rui::View::new(view::column().text(".".repeat(self.2)).child(world))
    }

    fn update(&mut self, arrived: bool, _cx: &mut Cx<bool>) {
        self.1 = self.0.try_recv().unwrap_or(self.1);
        self.2 += usize::from(arrived);
    }

    fn subscriptions(&self) -> Subscriptions<bool> {
        Subscriptions::new().timer("look", 5, |_| false)
    }
}

fn right(at: f32) -> models::Pose {
    models::Pose { at: [at, -4.3, 0.1], turn: [0.1, 0.7, -0.2, 0.6], scale: [0.17; 3] }
}

/// The app whose world shows hears that it is there once for each last place that it names, also if the world is
/// there still.
#[test]
fn an_app_hears_that_its_world_is_there() {
    let mut views = Views::default();
    let _other = connect(&mut views, "other", Counter::default());
    let ((shell, view), (tell, told)) = (pair(SocketType::SEQPACKET), mpsc::channel());
    views.connect("demo", shell, May { have_world: true, ..May::default() });
    let mut demo = Server::new(view, Arrives(told, (0.0, false), 0)).unwrap();
    let ink = |shown: &Frame| levels_on(shown, 1).map_or(0, |levels| levels[0].ink.len());
    let none =
        ink(&until(&views, &mut [&mut demo], |shown| views.world().is_some() && says(shown, 1, "demo", None)));
    // It has heard so `often` by then: each time shows as a dot, of one quad.
    let mut goes = |to: Option<(f32, bool)>, rests: Option<f32>, often: usize| {
        if let Some((to, follows)) = to {
            tell.send((to, follows)).unwrap();
            let goes = || views.world()?.seen?.way.last().copied();
            let is = |(at, time): (_, Duration)| at == right(to) && time.is_zero() == follows;
            until(&views, &mut [&mut demo], |_| goes().is_some_and(is));
        }
        views.rests(rests.map(right));
        let heard = |shown: &Frame| (ink(shown) - none) / 6;
        until(&views, &mut [&mut demo], |shown| heard(shown) == often);
        // Long enough for a second word to come.
        let until_then = Instant::now() + Duration::from_millis(300);
        assert_eq!(heard(&until(&views, &mut [&mut demo], |_| Instant::now() > until_then)), often);
    };
    // It only follows.
    goes(Some((2.0, true)), Some(2.0), 0);
    let mut hears = |to: Option<f32>, rests, often| goes(to.map(|to| (to, false)), rests, often);
    hears(Some(0.0), None, 0);
    hears(None, Some(0.0), 1);
    // It goes nowhere else since.
    hears(None, None, 1);
    hears(None, Some(0.0), 1);
    // It is not there yet, and goes back before it set out.
    hears(Some(1.0), Some(0.0), 1);
    hears(Some(0.0), Some(0.0), 2);
    hears(Some(1.0), None, 2);
    hears(None, Some(1.0), 3);
}

/// Whose world is pulled at, whom it tells how, whether it asks to be told, and how long it shows: it goes
/// elsewhere all the while, and for part of it a card shows too.
struct Pulled {
    tells: mpsc::Sender<Pull>,
    asks: Arc<AtomicBool>,
    ticks: u16,
}

impl App for Pulled {
    type Message = Option<Pull>;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<Option<Pull>> {
        let is_odd = (self.ticks / 8) % 2 == 1;
        let world = goes(without_floor().unwrap(), &[(right(self.ticks.into()), Duration::ZERO)]);
        let world = if self.asks.load(Ordering::Relaxed) { pulled(world, Some).unwrap() } else { world };
        let page = view::column().text("a garden");
        let page = if is_odd { page.text("a card") } else { page };
        s4_rui::View::new(page.child(world))
    }

    fn update(&mut self, pull: Option<Pull>, _cx: &mut Cx<Option<Pull>>) {
        match pull {
            Some(pull) => self.tells.send(pull).unwrap(),
            None => self.ticks = (self.ticks + 1) % 32,
        }
    }

    fn subscriptions(&self) -> Subscriptions<Option<Pull>> {
        Subscriptions::new().timer("goes", 10, |_| None)
    }
}

/// It, once it shows; what it tells; and whether it is to ask for that.
fn pulled_at() -> (Views, Server, mpsc::Receiver<Pull>, Arc<AtomicBool>) {
    let mut views = Views::default();
    let ((shell, view), (tells, told)) = (pair(SocketType::SEQPACKET), mpsc::channel());
    let asks = Arc::new(AtomicBool::new(true));
    views.connect("demo", shell, May { have_world: true, ..May::default() });
    let mut demo = Server::new(view, Pulled { tells, asks: asks.clone(), ticks: 0 }).unwrap();
    until(&views, &mut [&mut demo], |_| views.is_pulled());
    (views, demo, told, asks)
}

fn pulls(right: f32) -> Pull {
    Pull { by: [right, 0.0, 0.0].into(), speed: None }
}

fn ends(right: f32) -> Pull {
    Pull { speed: Some(Move::default()), ..pulls(right) }
}

/// However often its view changes meanwhile, an app hears once how each pull ended, in order.
#[test]
fn an_app_hears_how_each_pull_ended() {
    let (views, mut demo, told, _) = pulled_at();
    let mut heard = Vec::new();
    for nth in 0..100 {
        views.begins_pull();
        [pulls(0.5), ends(nth as f32)].into_iter().for_each(|pull| views.pulled(pull));
        until(&views, &mut [&mut demo], |_| {
            heard.extend(told.try_iter().filter(|pull| pull.speed.is_some()));
            heard.len() > nth
        });
    }
    assert_eq!(heard, (0..100).map(|nth| ends(nth as f32)).collect::<Vec<_>>());
}

/// A press on a screen in the world is told before the end of the pull that it is too, however soon that comes.
#[test]
fn a_press_is_told_before_its_pull_ends() {
    let mut views = Views::default();
    let ((shell, view), (tells, told)) = (pair(SocketType::SEQPACKET), mpsc::channel());
    views.connect("demo", shell, May { have_world: true, ..May::default() });
    let mut demo = Server::new(view, Pane(tells)).unwrap();
    let small = |views: &Views| views.world().and_then(|things| things.small);
    until(&views, &mut [&mut demo], |_| views.is_pulled() && small(&views).is_some());
    let room = small(&views).unwrap().glass.room();
    let at = [room.pixel_width, room.pixel_height].map(|long| long as f32 / 2.0);
    for nth in 0..100 {
        views.looks_behind(Some(Looked { at, nth: small(&views).unwrap().nth }));
        views.begins_pull();
        views.pulled(pulls(0.0));
        views.press_behind();
        views.pulled(ends(0.0));
        let mut heard = Vec::new();
        until(&views, &mut [&mut demo], |_| {
            heard.extend(told.try_iter().filter(|told| *told != Some(pulls(0.0))));
            heard.len() == 2
        });
        assert_eq!(heard, [None, Some(ends(0.0))], "{nth}");
    }
}

/// Of what goes on an app hears the last, but how each pull ended, and of too many the first and the last; and
/// of none that began before it asked.
#[test]
fn pulls_wait_for_an_app() {
    let mut waits = Pulls::default();
    let mut goes = |begins: bool, pull| {
        waits.goes_on |= begins;
        waits.goes(pull);
        waits.waits.iter().copied().collect::<Vec<_>>()
    };
    assert_eq!([goes(false, pulls(1.0)), goes(false, ends(2.0))], [[], []]);
    goes(true, pulls(1.0));
    assert_eq!(goes(false, pulls(2.0)), [pulls(2.0)]);
    assert_eq!(goes(false, ends(3.0)), [ends(3.0)]);
    assert_eq!(goes(false, ends(4.0)), [ends(3.0)], "it is over");
    assert_eq!(goes(true, pulls(1.0)), [ends(3.0), pulls(1.0)]);
    (5..40).for_each(|nth| _ = goes(true, ends(nth as f32)));
    let all = goes(true, ends(40.0));
    assert_eq!((all.len(), all[0], all[PULLS - 1]), (PULLS, ends(3.0), ends(40.0)));
}

/// The end of a pull is not told before what was pressed before it. One that goes on is told in its turn,
/// or an app would hear of none while its view is slow.
#[test]
fn only_the_end_of_a_pull_waits_for_a_press() {
    let mut waits = Pulls { goes_on: true, waits: [pulls(1.0)].into(), due: 1 };
    waits.goes(pulls(2.0));
    assert_eq!((&waits.waits[0], waits.due), (&pulls(2.0), 1));
    waits.goes(ends(3.0));
    assert_eq!((&waits.waits[0], waits.due), (&ends(3.0), 0));
}

/// One that asks anew in the midst of a pull hears of the next only.
#[test]
fn an_app_that_asks_anew_hears_of_the_next_pull() {
    let (views, mut demo, told, asks) = pulled_at();
    views.begins_pull();
    asks.store(false, Ordering::Relaxed);
    until(&views, &mut [&mut demo], |_| !views.is_pulled());
    asks.store(true, Ordering::Relaxed);
    until(&views, &mut [&mut demo], |_| views.is_pulled());
    views.pulled(ends(1.0));
    views.begins_pull();
    views.pulled(ends(2.0));
    let mut heard = None;
    until(&views, &mut [&mut demo], |_| {
        heard = heard.or(told.try_iter().next());
        heard.is_some()
    });
    assert_eq!(heard, Some(ends(2.0)));
}

/// A notice is on its panel, above its middle and clear of the reticle there.
#[test]
fn a_notice_is_clear_of_the_reticle() {
    let Shown { levels, boxes, .. } = notice(0.into(), VIEWPORT, "player stopped before it showed anything");
    assert!(boxes.is_empty() && !levels[0].ink.is_empty());
    for vertex in &levels[0].ink {
        let [x, y, _] = vertex.at;
        assert!(x.abs() < 0.6 && (0.02..0.4).contains(&y), "{vertex:?}");
    }
}

/// An app's view shows on its panel once its first layout is made, under its app's
/// name, and alone.
#[test]
fn an_app_s_view_shows_on_its_panel() {
    let mut views = Views::default();
    let mut server = connect(&mut views, "demo", Counter::default());
    let shown = until(&views, &mut [&mut server], |shown| says(shown, 0, "demo", None));
    assert!(shown[1..].iter().all(Option::is_none));
    // The panel's corners, the count's glyphs, and the button's, which are its border's too, its
    // shade and its label.
    let [shown] = levels_on(&shown, 0).unwrap() else { panic!("{shown:?}") };
    let empty = Layout::empty(VIEWPORT).draw(&mut Kept::default());
    let [empty] = &levels(0, "demo", &empty, None)[..] else { panic!("more than a level") };
    assert_eq!(shown.ink.len(), 6 * (4 + 6 + 4 + 6 + 1 + chrome(Some("demo"), None, None).len()));
    assert!(shown.solid.len() > empty.solid.len() && shown.solid.starts_with(&empty.solid));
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
    views.connect("late", shell, May::default());
    assert_eq!(apps(&views), expected);
    assert_eq!(rustix::io::read(&view, &mut [0; 16]).unwrap(), 0, "the conduit is closed");
    drop(servers.remove(3));
    until(&views, &mut [], |shown| notes(shown, 3, "app-3 stopped before it showed anything"));
    let _late = connect(&mut views, "late", Counter::default());
    assert_eq!(views.views[3].as_ref().map(|view| view.app.as_str()), Some("late"));
}

/// A view with text left out says so; one whose app closed its conduit stays
/// as last drawn, and says it stopped.
#[test]
fn the_chrome_says_how_a_view_is() {
    let mut views = Views::default();
    let mut long = connect(&mut views, "long", Counter { count: 0, long: 20_000 });
    let mut closing = connect(&mut views, "closing", Counter::default());
    let shown = until(&views, &mut [&mut long, &mut closing], |shown| {
        says(shown, 0, "long", Some("content left out")) && says(shown, 1, "closing", None)
    });
    let [view] = levels_on(&shown, 1).unwrap() else { panic!("{shown:?}") };
    let ink = &view.ink[..view.ink.len() - 6 * chrome(Some("closing"), None, None).len()];
    drop(closing);
    let shown = until(&views, &mut [], |shown| says(shown, 1, "closing", Some("stopped")));
    let [ended] = levels_on(&shown, 1).unwrap() else { panic!("{shown:?}") };
    assert!(ended.solid == view.solid && ended.ink.starts_with(ink));
}

/// A page as large as its panel, which it writes down as its app is told that.
#[derive(Clone, Default)]
struct Told {
    size: Arc<Mutex<[u32; 2]>>,
    place: Option<panel::Place>,
}

impl Told {
    fn aside() -> Told {
        Told { place: Some(panel::Place::Side), ..Told::default() }
    }
}

/// `page`, its panel at `place`.
fn standing<M>(page: NodeBuilder<M>, place: Option<panel::Place>) -> NodeBuilder<M> {
    match place {
        Some(place) => page.child(stands(place).unwrap()),
        None => page,
    }
}

impl App for Told {
    type Message = ();

    fn view(&self, context: &ViewContext) -> s4_rui::View<()> {
        *self.size.lock().unwrap() = [context.columns(), context.rows()];
        s4_rui::View::new(standing(view::column().text("Peas"), self.place))
    }

    fn update(&mut self, _none: (), _cx: &mut Cx<()>) {}
}

/// Two sizes of a panel at the side.
const ONE: Viewport = scene::sized([500, 800]);
const OTHER: Viewport = scene::sized([640, 480]);

/// The sizes of the panels elsewhere, with this one at the side.
fn sizes(side: Viewport) -> Sizes {
    Sizes { side, ..Sizes::default() }
}

/// The view of an app that wants to be at the side has the size of the panel there, whenever
/// that changes, and its app is told it; any other view is as without one.
#[test]
fn a_view_at_the_side_has_the_size_of_the_panel_there() {
    let (mut views, [aside, other]) = (Views::default(), [Told::aside(), Told::default()]);
    let mut at_side = connect(&mut views, "aside", aside.clone());
    let mut beside = connect(&mut views, "other", other.clone());
    for side in [ONE, OTHER] {
        views.have_sizes(sizes(side));
        assert!(views.gaze(0, None));
        until(&views, &mut [&mut at_side, &mut beside], |shown| {
            [(&aside, side, true), (&other, VIEWPORT, false)].iter().zip(shown).all(
                |(&(app, size, at_side), shown)| {
                    let drawn =
                        |shown: &&Shown| !shown.levels[0].solid.is_empty() && shown.place.is_some() == at_side;
                    let told = *app.size.lock().unwrap() == [size.columns, size.rows];
                    told && shown.as_ref().filter(drawn).and_then(Shown::size) == Some(size)
                },
            )
        });
    }
}

/// A view at the side names its app once there is another view to tell it from, and once it
/// stopped.
#[test]
fn a_view_at_the_side_names_its_app_beside_another() {
    let names = |shown: &[Option<Shown>; PANELS], status| {
        let chrome = super::placed(aside(0), ONE, &chrome(Some("peas"), status, Some((panel::Place::Side, ONE))));
        levels_on(shown, 0).is_some_and(|levels| levels[0].ink.ends_with(&chrome))
    };
    for has_other in [false, true] {
        let mut views = Views::default();
        views.have_sizes(sizes(ONE));
        let mut peas = connect(&mut views, "peas", Told::aside());
        assert!(views.gaze(0, None));
        until(&views, &mut [&mut peas], |shown| levels_on(shown, 0).is_some_and(|on| !on[0].solid.is_empty()));
        assert!(!names(&views.shown(), None));
        if has_other {
            let mut beans = connect(&mut views, "beans", Told::default());
            assert!(views.gaze(0, None));
            until(&views, &mut [&mut peas, &mut beans], |shown| names(shown, None));
        }
        drop(peas);
        until(&views, &mut [], |shown| names(shown, Some("stopped")));
        // What stands in its place as the window closes stays at the side.
        views.views[0].as_mut().unwrap().asked = Some(1);
        assert!(views.gaze(0, None));
        assert!(views.shown()[0].as_ref().unwrap().place.is_some());
    }
}

/// A view at the side is not laid out before its app has had time to answer with one of that
/// size, but no longer than that, and it says there that it starts. An app that there is no room
/// to tell is told once there is.
#[test]
fn a_view_waits_for_the_one_of_its_new_size() {
    let told = Told::aside();
    let mut steps = Steps::connecting(0, told.clone());
    // After the viewer's own, however long that took.
    let then = Instant::now() + RELAYOUT;
    steps.viewer.sizes = sizes(ONE);
    steps.settle();
    assert_eq!(*told.size.lock().unwrap(), [VIEWPORT.columns, VIEWPORT.rows]);
    steps.viewer.resize(&mut steps.client, then).unwrap();
    assert_eq!(steps.viewer.lays_out_at(), Some(then + ANSWERS));
    {
        let handed = lock(&steps.viewer.shared);
        let waits = waits(aside(0), ONE, "app", false);
        assert!(handed.shown.place.is_some() && handed.shown.levels[0].ink == waits.levels[0].ink);
    }
    steps.settle();
    assert_eq!(*told.size.lock().unwrap(), [ONE.columns, ONE.rows]);
    steps.viewer.resize(&mut steps.client, then).unwrap();
    assert!(steps.viewer.lays_out_at().is_some_and(|at| at <= then));
    steps.lay_out();

    let drawn = steps.client.drawing().unwrap();
    let full = (0..10_000).any(|_| {
        let sent = steps.client.try_send(UiEvent::Focus { node: None }, drawn);
        sent.unwrap().is_none()
    });
    assert!(full, "always room");
    // One that comes as a layout is made is for the next.
    assert!(steps.viewer.lays_out_at().is_none() && steps.typing.0.give(Input::Sizes(sizes(OTHER), true)));
    steps.lay_out();
    assert!(steps.viewer.lays_out_at().is_some());
    for told in [ONE, OTHER] {
        steps.viewer.resize(&mut steps.client, then + ANSWERS).unwrap();
        assert_eq!(steps.viewer.told_size, told);
        (0..100).for_each(|_| steps.settle());
    }
    assert_eq!(*told.size.lock().unwrap(), [OTHER.columns, OTHER.rows]);
}

/// A page that wants to be at the side if it is wide.
struct Turns;

impl App for Turns {
    type Message = ();

    fn view(&self, context: &ViewContext) -> s4_rui::View<()> {
        let is_wide = context.columns() >= VIEWPORT.columns;
        s4_rui::View::new(standing(view::column().text("Peas"), is_wide.then_some(panel::Place::Side)))
    }

    fn update(&mut self, _none: (), _cx: &mut Cx<()>) {}
}

/// An app whose answer to each size is one that asks for the other still shows, and is told a size, for
/// its panel to go there, no more often than any app has time to answer.
#[test]
fn a_view_that_goes_by_its_size_shows() {
    let mut steps = Steps::connecting(0, Turns);
    steps.viewer.sizes = sizes(ONE);
    steps.settle();
    let (start, mut told) = (Instant::now() + RELAYOUT, Vec::new());
    for n in 0..100 {
        steps.viewer.resize(&mut steps.client, start + n * ANSWERS / 20).unwrap();
        assert!(steps.viewer.lays_out_at().is_some_and(|at| at <= start + (n / 20 + 1) * ANSWERS), "{n}");
        told.push(steps.viewer.told_size);
        steps.settle();
        steps.viewer.resize(&mut steps.client, start + n * ANSWERS / 20).unwrap();
        assert!(steps.viewer.lays_out_at().is_some_and(|at| at <= start), "{n}");
    }
    told.dedup();
    assert_eq!(told, [ONE, VIEWPORT, ONE, VIEWPORT, ONE]);
}

/// The view of `app`, laid out where that says it stands, in a window or on the glasses.
fn standing_in(app: impl App + Send, in_window: bool) -> Steps {
    let mut steps = Steps::connecting(0, app);
    steps.viewer.pointer = in_window;
    steps.goes();
    steps
}

/// `Joins` at `place`.
fn joins_at(place: Option<panel::Place>) -> Joins {
    Joins(Arc::new(Mutex::new(Joining { place, ..Joining::default() })))
}

/// On the glasses all of a view at the side stands there, its volumes and the keys too. A window has it
/// stand as any other.
#[test]
fn all_of_a_view_at_the_side_stands_there() {
    for (in_window, place) in [(false, aside(0)), (true, Stand::default())] {
        let spinner = Spinner(Arc::new(Mutex::new(Spin { place: Some(panel::Place::Side), ..Spin::default() })));
        let steps = standing_in(spinner, in_window);
        let [(_, [from, to])] = steps.viewer.shown.as_ref().unwrap().view.volumes()[..] else {
            panic!("no volume")
        };
        let shown = lock(&steps.viewer.shared).shown.clone();
        let [box_at] = &shown.boxes[..] else { panic!("not a box") };
        let spatial::Panel { top_left, across, pixel, .. } = scene::panel(place, SIDE);
        let at: f32 = [0, 2].iter().map(|&i| (box_at.model[3][i] - top_left[i]) * across[i]).sum();
        assert!((from[0]..to[0]).contains(&(at / pixel)), "{in_window}: {}", at / pixel);

        let mut steps = standing_in(joins_at(Some(panel::Place::Side)), in_window);
        steps.press(0);
        let levels = lock(&steps.viewer.shared).shown.levels.clone();
        assert!(levels.len() == 2 && levels.iter().all(|level| (level.panel, level.size) == (place, SIDE)));
    }
}

/// A panel goes where its view says, and back, once the app had time to make a view of the size there. On
/// the glasses it glides from where it was, and in a window the look does.
#[test]
fn a_panel_goes_where_its_view_says() {
    let ways = [None, Some(panel::Place::Side), Some(panel::Place::Top), None];
    for in_window in [false, true] {
        let joins = Joins::default();
        let mut steps = standing_in(joins.clone(), in_window);
        for (was, place) in ways.into_iter().zip(ways.into_iter().skip(1)) {
            // The last way is over.
            steps.viewer.glides = Default::default();
            joins.0.lock().unwrap().place = place;
            steps.press(2);
            steps.goes();
            let shown = lock(&steps.viewer.shared).shown.clone();
            let size = if place == Some(panel::Place::Side) { SIDE } else { VIEWPORT };
            assert_eq!((shown.size(), shown.place), (Some(size), place));
            let [from, to] = [was, place].map(|place| Stand::new(0, place.filter(|_| !in_window)));
            let glides = shown.levels[0].glides.map(|went| went.from);
            assert_eq!(glides, from.off(to), "{in_window} {place:?}");
        }
    }
}

/// The keys on the screen go with the panel to one of another size, by the field there, and back.
#[test]
fn the_keys_go_with_their_panel() {
    let joins = Joins::default();
    let mut steps = standing_in(joins.clone(), false);
    steps.press(0);
    for (place, size, name) in [(Some(panel::Place::Side), SIDE, "pg"), (None, VIEWPORT, "pgpg")] {
        joins.0.lock().unwrap().place = place;
        steps.press_at(at(steps.viewer.pad.as_ref().unwrap(), "p"), steps.past_deaf());
        steps.goes();
        let levels = lock(&steps.viewer.shared).shown.levels.clone();
        let there = (Stand::new(0, place), size);
        assert!(levels.len() == 2 && levels.iter().all(|level| (level.panel, level.size) == there));
        let field = steps.viewer.typed_on().unwrap();
        assert!(pad::tests::is_by(steps.viewer.pad.as_ref().unwrap(), field, size));
        steps.tap(&["g"]);
        assert_eq!(joins.0.lock().unwrap().name, name);
    }
}

/// A card at the top, or the bottom, with a menu, and one in the middle once that is asked for.
struct Bar(panel::Place, bool);

impl App for Bar {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
        let menu = view::menu("Tools", ["Plane", "Saw", "Vice"].map(MenuItem::item).into(), |_| ());
        let tools = view::row().gap(1.0).child(menu).button("Orders", ());
        let middle = |card: s4_rui::Card<()>| view::row().justify(MainAlign::Center).child(card.build());
        let page = view::column().child(stands(self.0).unwrap());
        let orders = || view::card().header(view::text("Orders")).body(view::text("Two chairs, by Friday"));
        let orders = self.1.then(|| middle(orders()).build());
        let bar = middle(view::card().body(tools)).build();
        let parts = if self.0 == panel::Place::Bottom {
            let rest = orders.into_iter().fold(view::column().justify(MainAlign::Center), NodeBuilder::child);
            [Some(rest.build().grow(1.0)), Some(bar), None]
        } else {
            [Some(bar), Some(view::column().height_units(9.0).build()), orders]
        };
        s4_rui::View::new(parts.into_iter().flatten().fold(page, NodeBuilder::child))
    }

    fn update(&mut self, _asked: (), _cx: &mut Cx<()>) {
        self.1 = !self.1;
    }
}

/// The view on the first panel of an app that has a bar at this `place`, with the button in it pressed, or
/// with the menu open, all risen to where it rests.
pub(crate) fn bar(place: panel::Place, pressed: usize) -> Shown {
    let mut steps = standing_in(Bar(place, false), false);
    steps.press(pressed);
    steps.goes();
    rested(&steps)
}

/// A panel at the top is only what stands on it: the look goes past it between that, but for while
/// something is open there, as a menu, which a press anywhere beside it on the panel closes.
#[test]
fn the_look_goes_past_what_is_at_the_top() {
    let [menu, orders] = [0, 1].map(|pressed| bar(panel::Place::Top, pressed));
    assert_eq!((orders.levels.len(), menu.levels.len()), (1, 2));
    let [width, _] = pixels(VIEWPORT);
    let on = [[width / 2.0, 20.0], [width / 2.0, 500.0], [20.0, 20.0], [width / 2.0, 840.0]];
    assert_eq!(on.map(|at| orders.is_on(at)), [true, true, false, false]);
    assert_eq!(on.map(|at| menu.is_on(at)), [true; 4]);
    // Where something is drawn, the look comes on it: but for its shade, which is ink.
    let ground = Role::Panel.color();
    assert!(orders.levels[0].solid.iter().all(|vertex| vertex.color != ground));
}

/// So it is at the bottom, where the bar is at the lower edge and a menu opens upwards, all of it on the panel.
#[test]
fn a_bar_at_the_bottom_opens_upwards() {
    let [menu, orders] = [0, 1].map(|pressed| bar(panel::Place::Bottom, pressed));
    let [width, height] = pixels(VIEWPORT);
    let on = [height - 20.0, height / 2.0, 20.0].map(|down| [width / 2.0, down]);
    assert_eq!(on.map(|at| orders.is_on(at)), [true, true, false]);
    assert_eq!(on.map(|at| menu.is_on(at)), [true; 3]);
    let opened = menu.levels[1].surfaces.iter().map(|(rect, _)| rect);
    assert!(opened.clone().count() > 0);
    for [[_, top], [_, bottom]] in opened {
        assert!(0.0 < *top && *bottom < height - 60.0, "{top} {bottom}");
    }
}

/// While the line of a splitter is in hand it goes with the look wherever that is, so at the top the look
/// does not go past beside it then; it does again once a press has set the line.
#[test]
fn the_look_that_holds_a_line_goes_past_nothing() {
    let mut steps = standing_in(Halves(0.5, true, Some(panel::Place::Top)), false);
    let (_, [x, y]) = steps.target(0);
    let beside = [x + 200, y + 100];
    let is_on = |steps: &Steps| lock(&steps.viewer.shared).shown.is_on(beside.map(f32::from));
    assert!(!is_on(&steps));
    steps.select([x, y]);
    assert!(is_on(&steps));
    steps.gaze(Some(beside), Instant::now());
    let held = steps.target(0).1;
    assert!(held[0] > x + 100 && is_on(&steps));
    steps.select(beside);
    assert!(steps.target(0).1 == held && !is_on(&steps));
}

/// A bar at the top, and two cards further down, of which the second peeks from beside the first.
struct Benches;

impl App for Benches {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
        let middle = |node: s4_rui::Node<()>| view::row().justify(MainAlign::Center).child(node);
        let card = |title, text, does| {
            let body = view::column().gap(1.0).child(view::text(text)).child(view::row().button(does, ()));
            view::card().header(view::text(title)).body(body).build().width_units(44.0)
        };
        let cards = view::row().gap(1.0).child(card("Orders", "Two chairs, by Friday", "Begin")).child(card(
            "Stock",
            "Oak for one table",
            "Count",
        ));
        let cards = view::scroll().axis(ScrollAxis::Horizontal).child(cards).build().width_units(52.0);
        let bar = view::card().body(view::row().gap(1.0).button("Plane", ()).button("Saw", ())).build();
        let page = view::column().child(stands(panel::Place::Top).unwrap()).child(middle(bar));
        s4_rui::View::new(page.child(view::column().height_units(9.0)).child(middle(cards)))
    }

    fn update(&mut self, _done: (), _cx: &mut Cx<()>) {}
}

/// Where the second card of `Benches` peeks.
fn peeks(steps: &Steps) -> [u16; 2] {
    let [[_, top], [right, _]] = lock(&steps.viewer.shared).shown.levels[0].across[0].0;
    [right - 10.0, top + 10.0].map(|side| side as u16)
}

/// The view of `Benches` as it opens, or with this part of the way `left` to the second card, all risen to
/// where it rests.
pub(crate) fn benches(left: Option<f32>) -> Shown {
    let mut steps = standing_in(Benches, false);
    if let Some(left) = left {
        steps.select(peeks(&steps));
        steps.viewer.kept.glides(left);
        steps.viewer.draw();
        steps.viewer.hand_over(false);
    }
    rested(&steps)
}

/// The card that peeks takes a press though its pill has gone, as it is there to be seen; and the view then
/// goes there in steps, each handed over, until it is there.
#[test]
fn a_page_glides_in_as_it_is_pressed() {
    let mut steps = standing_in(Benches, false);
    let start = Instant::now();
    let [x, y] = peeks(&steps);
    steps.gaze(Some([x - 200, y]), start);
    steps.viewer.watch(start);
    steps.gaze(None, start);
    steps.viewer.watch(start);
    steps.viewer.watch(start + Duration::from_secs(9));
    assert!(!lock(&steps.viewer.shared).shown.levels[0].pills[0].1);
    steps.select([x, y]);
    assert!(steps.viewer.kept.is_on_way() && steps.viewer.slides[1] == panels::GOES);
    let mut last = lock(&steps.viewer.shared).shown.clone();
    for left in [0.6, 0.2, 0.0] {
        steps.slides(left);
        let shown = lock(&steps.viewer.shared).shown.clone();
        assert!(!shown.is(&last) && shown.levels[0].ink != last.levels[0].ink, "{left}");
        assert_eq!(steps.viewer.kept.is_on_way(), left > 0.0);
        last = shown;
    }
}

/// As the app stops, what goes across is where it goes to: if it is on its way, and if it is only to set out.
#[test]
fn a_page_is_there_as_the_app_stops() {
    for is_out in [true, false] {
        let [ended, there] = [false, true].map(|was_there| {
            let mut steps = standing_in(Benches, false);
            let Viewer { shown, kept, .. } = &mut steps.viewer;
            let Laid { layout, view, .. } = shown.as_ref().unwrap();
            let (count, _) = view.targets()[3];
            layout.select(view, kept, Some(count));
            if is_out || was_there {
                steps.viewer.draw();
                assert!(steps.viewer.kept.is_on_way());
            }
            if was_there {
                steps.viewer.kept.glides(0.0);
                steps.viewer.draw();
            }
            let Steps { viewer, typing: (_giver, inputs), .. } = steps;
            let shared = viewer.shared.clone();
            let (shell, app) = pair(SocketType::SEQPACKET);
            drop(app);
            viewer.run(shell, &inputs);
            lock(&shared).shown.levels[0].ink.clone()
        });
        assert!(ended == there, "{is_out}");
    }
}

/// A pull goes on by a card, but not if it began on something to press; a swipe does wherever it is.
#[test]
fn a_pull_from_a_button_turns_no_page() {
    let mut steps = standing_in(Benches, false);
    let ([x, y], button) = (peeks(&steps), steps.target(2).1);
    for (at, pressed, goes) in [(button, true, false), ([x - 200, y], true, true), (button, false, true)] {
        steps.select(at);
        let swipe = |way| Input::Swipe { gaze: at.map(f32::from), way, pressed };
        steps.viewer.input(&mut steps.client, [swipe(Way::Down)], Instant::now()).unwrap();
        assert_eq!(steps.viewer.kept.is_on_way(), goes, "{at:?} {pressed}");
        steps.viewer.kept.glides(0.0);
        steps.viewer.input(&mut steps.client, [swipe(Way::Up)], Instant::now()).unwrap();
        steps.viewer.kept.glides(0.0);
    }
}

/// The view on the first panel of an app that asks for a name, at `place` on the glasses, and once the
/// user picked the field or not, all risen to where it rests.
pub(crate) fn asks(place: Option<panel::Place>, picked: bool) -> Shown {
    let mut steps = standing_in(joins_at(place), false);
    if picked {
        steps.press(0);
    }
    rested(&steps)
}

/// A key typed while a view is laid out for a panel of another size shows on the panel it was
/// typed on.
#[test]
fn a_key_during_a_layout_shows_where_it_was_typed() {
    let mut steps = Steps::connecting(0, joins_at(Some(panel::Place::Side)));
    steps.viewer.sizes = sizes(ONE);
    steps.settle();
    steps.lay_out();
    let (shared, seen) = (steps.viewer.shared.clone(), Arc::new(Mutex::new(Vec::new())));
    let handed = seen.clone();
    steps.viewer.wake = Some(Arc::new(move || handed.lock().unwrap().extend(lock(&shared).shown.size())));
    steps.viewer.sizes = sizes(OTHER);
    steps.type_meanwhile(&[Key::Tab]);
    steps.lay_out();
    assert_eq!(*seen.lock().unwrap(), [ONE, OTHER]);
}

/// While an app sends a document a millisecond, its view is laid out at most
/// once in `RELAYOUT`, and last of its latest document. Seen from the frames, a
/// view handed over late is missed, never made up, so no load fails this.
#[test]
fn layouts_are_spaced_and_of_the_latest_document() {
    let root = Box::new(s4_rui::View::<()>::new(view::text(format!("ticks {TICKS}"))).into_protocol());
    let last = Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root, focus: None };
    let layout = Layout::new(&last, VIEWPORT);
    let last = levels(0, "ticker", &layout.draw(&mut Kept::default()), None);
    let (start, mut views) = (Instant::now(), Views::default());
    let mut server = connect(&mut views, "ticker", Ticker::default());
    let (mut seen, mut handovers) = (views.shown()[0].clone(), 0);
    until(&views, &mut [&mut server], |shown| {
        let now = shown[0].clone();
        handovers +=
            usize::from(!now.as_ref().zip(seen.as_ref()).is_some_and(|(a, b)| Arc::ptr_eq(&a.levels, &b.levels)));
        seen = now;
        seen.as_ref().is_some_and(|seen| *seen.levels == last[..])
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
fn keyed(views: &mut Views, server: &mut Server, keys: &[Key], demo: &Demo, state: (i64, u64)) {
    for &key in keys {
        views.key(0, key, false);
    }
    until(views, &mut [server], |_| *demo.0.lock().unwrap() == state);
}

/// How far one went in, and back.
struct Deep(u64);

impl App for Deep {
    type Message = u64;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<u64> {
        let page = view::column().text(format!("{} deep", self.0));
        let out = self.0.checked_sub(1);
        let out = out.map(|to| panel::goes_back(view::button("Out", to), to).unwrap());
        s4_rui::View::new(out.into_iter().fold(page, |page, out| page.child(out)))
    }

    fn update(&mut self, to: u64, _cx: &mut Cx<u64>) {
        self.0 = to;
    }
}

/// An Escape goes back in an app that says what does, as far as that goes, and the view says whether it does.
#[test]
fn an_escape_goes_back_in_the_app() {
    let mut steps = Steps::new(Deep(2));
    for goes in [true, true, false, false] {
        let shown = lock(&steps.viewer.shared).shown.clone();
        assert_eq!(shown.goes_back, goes);
        steps.keys(&[Key::Escape]);
        steps.settle();
        steps.lay_out();
    }
}

/// Through the view's thread: Tab and Shift+Tab move the focus among the
/// buttons, and Enter presses the one focused, the app's count going up, then
/// down.
#[test]
fn keys_press_the_buttons_of_the_view_ahead() {
    let (mut views, demo) = (Views::default(), Demo::default());
    let mut server = shown(&mut views, &demo);
    keyed(&mut views, &mut server, &[Key::Tab, Key::Tab, Key::Enter], &demo, (1, 0));
    keyed(&mut views, &mut server, &[Key::BackTab, Key::Enter, Key::Enter], &demo, (-1, 0));
}

/// A press of `key` for a view that is the one ahead.
fn faced(key: Key) -> Input {
    Input::Key { key, faced: true, repeat: false }
}

/// A view's thread's work, done in steps: its `Viewer` and `Client`, and the
/// server of its app at the other end.
struct Steps {
    viewer: Viewer,
    client: Client,
    server: Server,
    /// The keys typed while a layout is made: both their ends.
    typing: (Giver, Inputs),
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
        Steps::connected_on(0, app)
    }

    /// The view of `app` on `panel`, its document taken but not laid out.
    fn connected_on(panel: usize, app: impl App + Send) -> Steps {
        let mut steps = Steps::connecting(panel, app);
        steps.settle();
        steps
    }

    /// The view of `app` on `panel`, and its shell's hello sent.
    fn connecting(panel: usize, app: impl App + Send) -> Steps {
        let (shell, view) = pair(SocketType::SEQPACKET);
        let client = Client::connect(shell, VIEWPORT, Offers { world: true, speech: true, system: false }).unwrap();
        let viewer = Viewer::new(panel, VIEWPORT, "app");
        Steps { viewer, client, server: Server::new(view, app).unwrap(), typing: inputs().unwrap() }
    }

    /// Types `keys` while the next layout is made.
    fn type_meanwhile(&self, keys: &[Key]) {
        assert!(keys.iter().all(|&key| self.typing.0.give(faced(key))));
    }

    /// Gives the view `keys`, which must not end it.
    fn keys(&mut self, keys: &[Key]) {
        self.viewer.input(&mut self.client, keys.iter().copied().map(faced), Instant::now()).unwrap();
        self.viewer.report(&mut self.client).unwrap();
    }

    /// Gives the view the gaze at `point`, by `now`.
    fn gaze(&mut self, point: Option<[u16; 2]>, now: Instant) {
        self.viewer.input(&mut self.client, [Input::Gaze(point.map(gaze_at))], now).unwrap();
    }

    /// Presses the glasses' select with the gaze at `point`.
    fn select(&mut self, point: [u16; 2]) {
        self.viewer
            .input(
                &mut self.client,
                [Input::Select { aim: gaze_at(point), keymap: None, at: Instant::now(), holds: false }],
                Instant::now(),
            )
            .unwrap();
        self.viewer.report(&mut self.client).unwrap();
    }

    /// Whether the pills of the only scroll show by `now`, and whether the view was handed over for that,
    /// which was not drawn again.
    fn pill(&mut self, now: Instant) -> (bool, bool) {
        let handed = |steps: &Steps| lock(&steps.viewer.shared).shown.levels.clone();
        let last = handed(self);
        assert!(!self.viewer.kept.changed());
        self.viewer.watch(now);
        let levels = handed(self);
        let mut pills = levels.iter().flat_map(|level| &level.pills);
        (pills.next().unwrap().1, !Arc::ptr_eq(&levels, &last))
    }

    /// Whether that is scrolled, but not to its end: it has two pills then.
    fn is_scrolled(&self) -> bool {
        lock(&self.viewer.shared).shown.levels[0].pills.len() == 2
    }

    /// Lets the gaze dwell until `now`.
    fn dwell(&mut self, now: Instant) {
        self.viewer.dwelt(now);
        self.viewer.report(&mut self.client).unwrap();
    }

    /// The `n`th target of the view as last drawn, in the order of the tree,
    /// and the middle of where it shows.
    fn target(&self, n: usize) -> (Target, [u16; 2]) {
        let (target, shown) = self.viewer.shown.as_ref().unwrap().view.targets()[n];
        let [[left, top], [right, bottom]] = shown.unwrap();
        (target, [(left + right) / 2.0, (top + bottom) / 2.0].map(|at| at as u16))
    }

    /// Turns the server, the view taking what it sends, a turn for each event
    /// that can be waiting.
    fn settle(&mut self) {
        for _ in 0..16 {
            assert_eq!(self.server.turn().unwrap(), ControlFlow::Continue(()));
            self.viewer.receive(&mut self.client).unwrap();
        }
    }

    /// Lays the view out, once the app has answered where that says it stands.
    fn goes(&mut self) {
        self.settle();
        self.viewer.resize(&mut self.client, Instant::now()).unwrap();
        self.settle();
        self.lay_out();
    }

    fn lay_out(&mut self) {
        self.viewer.lay_out(&mut self.client, &self.typing.1).unwrap();
        self.viewer.report(&mut self.client).unwrap();
    }

    /// What is in the field that the user is typing in.
    fn written(&self) -> Written {
        self.viewer.kept.written(&self.viewer.shown.as_ref().unwrap().layout).unwrap().1
    }

    /// The last event the app acknowledged.
    fn acknowledged(&self) -> u64 {
        self.client.acknowledged()
    }
}

/// Shows a picture, as someone's photo, until its button is pressed.
struct Snapshot(Option<Picture>);

impl App for Snapshot {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
        let page = view::column().button("Put away", ());
        s4_rui::View::new(match &self.0 {
            Some(photo) => page.child(view::avatar("Ada Moss", Tone::Neutral, Some(photo))),
            None => page.text("Nothing here"),
        })
    }

    fn update(&mut self, _put_away: (), _cx: &mut Cx<()>) {
        self.0 = None;
    }
}

/// A PNG of so many pixels, as far as anyone reads who does not show it.
fn png(width: u32, height: u32) -> Picture {
    let sides = [width, height].map(u32::to_be_bytes).concat();
    Picture::png([b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR", &sides[..], &[0; 9]].concat()).unwrap()
}

fn file(of: &Picture) -> Bytes {
    Bytes(of.bytes().to_vec())
}

/// Names its picture as one of a single pixel, then as what it is.
struct Misnamed(Picture);

impl App for Misnamed {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
        let small = view::image_at::<()>(Id::root("small"), "Beans", &self.0);
        let mut small = s4_rui::View::new(small).into_protocol();
        small.props.insert("picture".into(), PictureRef { width: 1, height: 1, ..self.0.reference() }.into());
        let small = s4_rui::Node::from_protocol(small);
        s4_rui::View::new(view::column().child(small).child(view::image("Beans", &self.0)))
    }

    fn update(&mut self, _: (), _cx: &mut Cx<()>) {}
}

/// Names its pictures.
struct Several(Vec<Picture>);

impl App for Several {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
        let images = self.0.iter().map(|picture| view::image("Beans", picture));
        s4_rui::View::new(images.fold(view::column(), |page, image| page.child(image)))
    }

    fn update(&mut self, _: (), _cx: &mut Cx<()>) {}
}

/// A view keeps only so many pictures, however small, whatever the app sends; the log is for one that
/// names more.
#[test]
fn a_view_has_room_for_so_many_pictures() {
    let most = u32::from(VIEW_FILES);
    let app: Vec<_> = (1..=most + 1).map(|width| png(width, 1)).collect();
    assert!(!Steps::connected(Several(app[1..].to_vec())).viewer.overfull);
    let mut steps = Steps::connected(Several(app.clone()));
    assert!(steps.viewer.overfull);
    steps.viewer.pictures.clear();
    let keep = |steps: &mut Steps, of: &Picture| steps.viewer.keep(&steps.client, of.reference(), file(of));
    let (last, first) = app.split_last().unwrap();
    assert!(first.iter().all(|picture| keep(&mut steps, picture)) && !keep(&mut steps, last));
    steps.viewer.pictures.remove(0);
    assert!(keep(&mut steps, last));
}

/// However small its pictures are, a view keeps only so many bytes of their files until they are read,
/// and one let go of leaves its room to another.
#[test]
fn a_view_has_room_for_so_many_bytes_not_read() {
    let app = [1, 2, 3].map(|width| png(width, 1));
    let mut steps = Steps::connected(Several(app.to_vec()));
    steps.viewer.pictures.clear();
    let keep = |steps: &mut Steps, picture: &Picture, bytes: u64| {
        let mut file = file(picture);
        file.0.resize(bytes as usize, 0);
        steps.viewer.keep(&steps.client, picture.reference(), file)
    };
    assert!(keep(&mut steps, &app[0], UNREAD / 2) && keep(&mut steps, &app[1], UNREAD / 2));
    assert!(!steps.viewer.overfull);
    assert!(!keep(&mut steps, &app[2], 100) && steps.viewer.overfull);
    steps.viewer.pictures.remove(0);
    assert!(!keep(&mut steps, &app[2], UNREAD / 2 + 1) && keep(&mut steps, &app[2], UNREAD / 2));
}

/// The size a file says is the one that counts, whatever else its document names it with.
#[test]
fn a_picture_named_with_two_sizes_has_the_size_of_its_file() {
    for (size, kept) in [([2048, 1024], true), ([4096, 4096], false)] {
        let beans = png(size[0], size[1]);
        let mut steps = Steps::connected(Misnamed(beans.clone()));
        let named = named(&steps.client);
        assert_eq!(named.iter().map(|of| of.width).collect::<Vec<_>>(), [1, size[0]]);
        steps.viewer.pictures.clear();
        assert_eq!(steps.viewer.keep(&steps.client, named[0], file(&beans)), kept);
        let pictures: Vec<_> = steps.viewer.pictures.iter().map(|picture| picture.of).collect();
        assert_eq!(pictures, if kept { vec![beans.reference()] } else { Vec::new() });
        assert_eq!(steps.viewer.overfull, !kept);
    }
}

/// A picture is handed over once its file came, and let go of as the document names it no more.
/// What came for one that is not named is not kept, nor what a view has no room for.
#[test]
fn a_view_keeps_the_pictures_its_document_names() {
    let beans = png(300, 200);
    let mut steps = Steps::connected(Snapshot(Some(beans.clone())));
    steps.lay_out();
    let handed = |steps: &Steps| {
        let shown = lock(&steps.viewer.shared).shown.clone();
        let [(place, picture)] = &shown.levels[0].pictures[..] else { panic!("{:?}", shown.levels[0].pictures) };
        assert_eq!(place.of, beans.reference());
        picture.clone()
    };
    steps.settle();
    let picture = Arc::downgrade(&handed(&steps).unwrap());
    assert_eq!(picture.upgrade().unwrap().of, beans.reference());
    let mut keep = |of: &Picture| steps.viewer.keep(&steps.client, of.reference(), file(of));
    assert!(!keep(&beans), "twice");
    assert!(!keep(&png(301, 200)), "not named");
    assert!(
        !steps.viewer.keep(&steps.client, beans.reference(), file(&png(301, 200))),
        "of another size than is named"
    );
    let large = png(4096, 1024);
    steps.viewer.pictures[0] = Arc::new(super::Picture::new(large.reference(), file(&large)).unwrap());
    assert!(!steps.viewer.keep(&steps.client, beans.reference(), file(&beans)), "no room");
    steps.viewer.pictures.clear();
    assert!(steps.viewer.keep(&steps.client, beans.reference(), file(&beans)));
    steps.keys(&[Key::Tab, Key::Enter]);
    steps.settle();
    steps.lay_out();
    assert!(steps.viewer.pictures.is_empty() && picture.upgrade().is_none());
}

/// Its pictures, each on the screen of a thing of its own; the first is another once its button is pressed.
struct Frames([Picture; 3]);

impl App for Frames {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
        let (model, groups) = board();
        let body = Body::new(&model, &groups.each_ref()).unwrap();
        let frame = |picture: &Picture| {
            thing(&body, models::Pose::IDENTITY).unwrap().screen("front", view::image("Beans", picture))
        };
        let world = self.0[..2].iter().fold(world().unwrap(), |world, picture| world.child(frame(picture)));
        s4_rui::View::new(view::column().button("Next", ()).child(world))
    }

    fn update(&mut self, _next: (), _cx: &mut Cx<()>) {
        self.0.swap(0, 2);
    }
}

/// The frames have the picture of each thing's screen as its file came, and another in its place in the same world.
#[test]
fn things_have_pictures_as_these_come() {
    let [beans, peas, chard] = [1, 2, 3].map(|width| png(width, 1));
    let mut steps = Steps::connected(Frames([beans.clone(), peas.clone(), chard.clone()]));
    steps.lay_out();
    steps.settle();
    let world = |steps: &Steps| steps.viewer.shared.world().clone().unwrap();
    let of =
        |things: &Things| things.pictures.iter().filter_map(|on| Some(on.picture.as_ref()?.of)).collect::<Vec<_>>();
    let first = world(&steps);
    assert_eq!((of(&first), first.small.is_none()), (vec![beans.reference(), peas.reference()], true));
    assert!(first.iter().map(|thing| thing.node).eq(first.pictures.iter().map(|on| on.node)));
    steps.keys(&[Key::Tab, Key::Enter]);
    steps.settle();
    // The next one is still to come: its thing has none until then.
    let nodes = |things: &Things| things.pictures.iter().map(|on| on.node).collect::<Vec<_>>();
    assert_eq!(nodes(&world(&steps)), nodes(&first));
    let mut there = Things::new(false, []);
    assert!(!there.may_sway());
    there.pictures = first.pictures.clone();
    assert!(there.may_sway());
    steps.lay_out();
    steps.settle();
    let next = world(&steps);
    assert_eq!(of(&next), [chard.reference(), peas.reference()]);
    let second = |things: &Things| things.pictures[1].picture.clone().unwrap();
    assert!(next.are(&first) && Arc::ptr_eq(&second(&next), &second(&first)));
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
    let (focus, drawn) = (steps.viewer.kept.focus(), steps.viewer.shown.as_ref().unwrap().drawing);
    let press = UiEvent::Activate { node: focus.unwrap().node };
    assert!(matches!(steps.client.try_send(press, drawn), Err(Error::Stale)));
    let acknowledged = steps.acknowledged();
    steps.keys(&[Key::Enter]);
    steps.settle();
    assert_eq!(steps.acknowledged(), acknowledged, "nothing went");
    steps.lay_out();
    assert_eq!(steps.viewer.kept.focus(), focus);
    steps.keys(&[Key::Enter]);
    steps.settle();
    assert_eq!(*presses.0.lock().unwrap(), 2);
}

impl Steps {
    /// Takes it for the shell's own menu, open.
    fn in_menu(&mut self) {
        let (menu, ..) = Menu::begin(Voice::default()).unwrap();
        menu.opens(true);
        self.viewer.menu = Some((menu, Spot::of_menu(0, None)));
    }

    /// Lets the app answer, lays that out, and does what waited for it.
    fn catch_up(&mut self) {
        self.settle();
        self.lay_out();
        self.keys(&[]);
        self.settle();
    }
}

/// Enter in a field of the menu waits for the layout as its page has changed since the last, and what comes behind it
/// too, as Escape. If the field is another then, neither goes anywhere, nor does a press behind it on what may be.
#[test]
fn enter_waits_for_the_menu_to_be_laid_out() {
    let (enter, b) = (Key::Enter, Key::Char('b'));
    for (changes, behind, typed, submitted) in [
        (false, &[enter, b][..], "ab", 1),
        (false, &[enter, Key::Escape], "a", 1),
        (false, &[enter, Key::Tab, enter], "a", 1),
        (true, &[enter, b], "a", 0),
    ] {
        let names = Names { changes, counts: true, ..Names::new(|text| text) };
        let mut steps = Steps::new(names.clone());
        steps.in_menu();
        steps.keys(&[Key::Tab, Key::Char('a')]);
        steps.settle();
        steps.keys(behind);
        steps.settle();
        assert_eq!(names.got(), (vec!["a".into()], vec![]), "{behind:?}");
        steps.catch_up();
        let (all, sent) = names.got();
        assert_eq!((all.last().unwrap().as_str(), sent.len()), (typed, submitted), "{changes} {behind:?}");
    }
}

/// It waits only in a field: on a button of a page that has changed it is dropped, as ever.
#[test]
fn enter_on_a_button_of_the_menu_does_not_wait() {
    let names = Names { counts: true, ..Names::new(|text| text) };
    let mut steps = Steps::new(names.clone());
    steps.in_menu();
    steps.keys(&[Key::Tab, Key::Char('a'), Key::Tab]);
    steps.settle();
    steps.keys(&[Key::Enter]);
    steps.catch_up();
    assert_eq!(names.got(), (vec!["a".into()], vec![]));
}

/// That of the keys on the screen waits too, and goes nowhere if the field is another then.
#[test]
fn enter_on_the_screen_waits_for_the_menu() {
    for changes in [false, true] {
        let names = Names { changes, counts: true, ..Names::new(|text| text) };
        let mut steps = Steps::new(names.clone());
        steps.in_menu();
        // Its panel is of another size.
        steps.lay_out();
        steps.press(0);
        for label in ["a", "Enter"] {
            steps.press_at(at(steps.viewer.pad.as_ref().unwrap(), label), steps.past_deaf());
            steps.settle();
        }
        assert_eq!((names.got(), steps.viewer.held.len()), ((vec!["a".into()], vec![]), 1));
        steps.catch_up();
        assert_eq!(names.got().1.len(), usize::from(!changes));
    }
}

/// Names in rows, each with a field for a message and a button that takes it away, all without ids of their own. The
/// first goes as the user types anything.
#[derive(Clone)]
struct Messages {
    names: Vec<&'static str>,
    got: Arc<Mutex<Vec<(&'static str, &'static str)>>>,
}

impl App for Messages {
    type Message = (usize, Option<&'static str>);

    fn view(&self, _context: &ViewContext) -> s4_rui::View<Self::Message> {
        let row = |(place, &name)| {
            let field = view::field("", move |_| (place, None)).on_submit((place, Some("sent")));
            view::row().text(name).child(field).button("Take", (place, Some("taken")))
        };
        s4_rui::View::new(self.names.iter().enumerate().map(row).fold(view::column(), NodeBuilder::child))
    }

    fn update(&mut self, (place, does): Self::Message, _cx: &mut Cx<Self::Message>) {
        match does {
            Some(does) => self.got.lock().unwrap().push((self.names[place], does)),
            None if self.names.len() == 4 => drop(self.names.remove(0)),
            None => {}
        }
    }
}

/// In an app nothing waits so: the field's id may be that of the next row's by then, and so a press behind Enter would
/// be for another too.
#[test]
fn enter_goes_to_no_other_row() {
    for (tabs, behind, take) in [(3, &[][..], None), (3, &[Key::Char('b')], None), (1, &[], Some(3))] {
        let got = Arc::default();
        let names = vec!["Ada", "Ben", "Cleo", "Dee"];
        let mut steps = Steps::new(Messages { names, got: Arc::clone(&got) });
        steps.keys(&[&vec![Key::Tab; tabs][..], &[Key::Char('a')]].concat());
        steps.settle();
        assert!(steps.viewer.changed);
        steps.keys(&[&[Key::Enter], behind].concat());
        if let Some(take) = take {
            steps.select(steps.target(take).1);
        }
        steps.catch_up();
        assert_eq!(*got.lock().unwrap(), [], "{tabs} {behind:?} {take:?}");
    }
}

/// What a press makes of the button of `Runs`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Then {
    /// It has another label; and it declares the command itself.
    ChangedItsOwn,
    Changed,
    Disabled,
    Gone,
}

/// A button that runs a command, declared by the column it is in or by itself, and how often
/// it was pressed.
#[derive(Clone)]
struct Runs(Then, Presses);

impl App for Runs {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
        let (Runs(then, presses), go) = (self, Command::new("go", "Go", ()).unwrap());
        let (pressed, page) = (*presses.0.lock().unwrap(), view::column());
        let button = view::button(format!("pressed {pressed}"), ());
        let same = view::button("Go", ());
        let button = match then {
            Then::ChangedItsOwn => {
                let button = button.command(go).unwrap().invoke("go").unwrap();
                return s4_rui::View::new(page.child(button));
            }
            Then::Gone if pressed > 0 => return s4_rui::View::new(page.command(go).unwrap().text("Gone")),
            Then::Changed => button,
            Then::Disabled => same.disabled(pressed > 0),
            Then::Gone => same,
        };
        s4_rui::View::new(page.command(go).unwrap().child(button.invoke("go").unwrap()))
    }

    fn update(&mut self, press: (), cx: &mut Cx<()>) {
        self.1.update(press, cx);
    }
}

/// Nor does a press run the command that another node declares, once what was pressed has
/// changed: it may mean something else by now, or nothing.
#[test]
fn a_stale_press_runs_no_command() {
    for (then, again) in [(Then::ChangedItsOwn, 2), (Then::Changed, 2), (Then::Disabled, 1), (Then::Gone, 1)] {
        let presses = Presses::default();
        let mut steps = Steps::new(Runs(then, presses.clone()));
        for _ in 0..2 {
            steps.keys(&[Key::Tab, Key::Enter]);
            steps.settle();
            assert_eq!(*presses.0.lock().unwrap(), 1, "{then:?}");
        }
        steps.lay_out();
        steps.keys(&[Key::Tab, Key::Enter]);
        steps.settle();
        assert_eq!(*presses.0.lock().unwrap(), again, "{then:?}");
    }
}

/// Names in rows, each with a button that takes it away, all of these alike. Each says
/// which to take by its place; or, if they `run`, names the command of its place, which the
/// page declares.
#[derive(Clone)]
struct Taken {
    run: bool,
    names: Arc<Mutex<Vec<&'static str>>>,
}

impl App for Taken {
    type Message = usize;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<usize> {
        let id = |place| format!("take-{place}");
        let row = |(place, &name)| {
            let take = view::button("Take", place);
            let take = if self.run { take.invoke(&id(place)).unwrap() } else { take };
            view::row().text(name).child(take)
        };
        let rows = self.names.lock().unwrap().iter().enumerate().map(row).fold(view::column(), NodeBuilder::child);
        let take =
            |page: NodeBuilder<_>, place| page.command(Command::new(&id(place), "Take", place).unwrap()).unwrap();
        s4_rui::View::new((0..10).fold(view::column(), take).child(rows))
    }

    fn update(&mut self, place: usize, _cx: &mut Cx<usize>) {
        self.names.lock().unwrap().remove(place);
    }
}

/// Nor is a press on what is as it was, but may be in the place of another by now: the one
/// taken is the one that the user saw beside the button.
#[test]
fn a_press_on_a_row_that_moved_takes_no_other() {
    for run in [false, true] {
        let names = Arc::new(Mutex::new(vec!["Beans", "Peas", "Kale"]));
        let mut steps = Steps::new(Taken { run, names: names.clone() });
        for keys in [&[Key::Tab, Key::Enter, Key::Enter][..], &[Key::Enter]] {
            steps.keys(keys);
            steps.settle();
            assert_eq!(*names.lock().unwrap(), ["Peas", "Kale"], "{run}");
        }
        assert!(steps.viewer.changed);
        steps.lay_out();
        steps.keys(&[Key::Enter]);
        steps.settle();
        assert_eq!(*names.lock().unwrap(), ["Kale"], "{run}");
    }
}

/// Two buttons, each named by how often it was pressed, and where the app was told the
/// focus is, as the tests see it.
#[derive(Clone, Default)]
struct Focuses(Arc<Mutex<Vec<Option<NodeId>>>>, [u32; 2]);

impl App for Focuses {
    type Message = Result<usize, Option<NodeId>>;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<Self::Message> {
        let button = |column: s4_rui::NodeBuilder<_>, n: usize| column.button(format!("{}", self.1[n]), Ok(n));
        s4_rui::View::new([0, 1].into_iter().fold(view::column(), button)).on_focus(Err)
    }

    fn update(&mut self, message: Self::Message, _cx: &mut Cx<Self::Message>) {
        match message {
            Ok(n) => self.1[n] += 1,
            Err(focus) => self.0.lock().unwrap().push(focus),
        }
    }
}

/// The app is told where the focus is once there is room for it, and again once it is
/// laid out if its node changed on the way.
#[test]
fn the_focus_is_told_at_last() {
    let focuses = Focuses::default();
    let mut steps = Steps::new(focuses.clone());
    let told = || focuses.0.lock().unwrap().last().copied().flatten();
    let drawn = steps.viewer.shown.as_ref().unwrap().drawing;
    while steps.client.try_send(UiEvent::Focus { node: None }, drawn).unwrap().is_some() {}
    steps.keys(&[Key::Tab]);
    let [first, second] = [0, 1].map(|n| Some(steps.target(n).0.node));
    while steps.viewer.kept.report().is_some() {
        assert_eq!(told(), None);
        steps.settle();
        steps.viewer.report(&mut steps.client).unwrap();
    }
    while told() != first {
        steps.settle();
    }
    // The second's press, then the focus on it told, before the shell has what it did.
    steps.keys(&[Key::Tab, Key::Enter, Key::BackTab]);
    assert_eq!(steps.server.turn().unwrap(), ControlFlow::Continue(()));
    steps.keys(&[Key::Tab]);
    steps.settle();
    assert_eq!(told(), first, "dropped as stale");
    steps.lay_out();
    steps.settle();
    assert_eq!(told(), second);
}

/// A switch shows what it is turned to as it is pressed, and until its app answers.
/// Once the app lets it, it goes on so, with no moment between that shows it as it was;
/// if the app does not, it shows what it was, though the app sends no document.
#[test]
fn a_switch_turns_at_once() {
    let switch = Switch::default();
    let mut steps = Steps::new(switch.clone());
    let shown = |steps: &Steps| {
        let levels = lock(&steps.viewer.shared).shown.levels.clone();
        levels.iter().flat_map(|level| &level.solid).any(|vertex| vertex.color == Role::Accent.color())
    };
    steps.keys(&[Key::Tab, Key::Enter]);
    assert!(shown(&steps));
    steps.settle();
    assert!(!shown(&steps), "refused");
    switch.0.lock().unwrap().1 = true;
    steps.keys(&[Key::Enter]);
    assert!(shown(&steps));
    steps.settle();
    assert!(steps.viewer.changed && shown(&steps), "answered, and not laid out");
    steps.lay_out();
    assert!(shown(&steps));
    // Pressed twice before the app answers, it is turned and turned back.
    steps.keys(&[Key::Enter, Key::Space]);
    assert!(shown(&steps));
    steps.settle();
    assert_eq!(switch.0.lock().unwrap().2, [true, true, false, true]);
    assert!(shown(&steps));
}

/// Two halves of a page, the share of the first, which it takes from the user or not, and where it stands.
#[derive(Clone)]
struct Halves(f64, bool, Option<panel::Place>);

impl App for Halves {
    type Message = f64;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<f64> {
        let [beds, notes] = ["Beds", "Notes"].map(view::text);
        let halves = view::splitter(beds, notes, self.0, 0.1, |ratio| ratio).build();
        s4_rui::View::new(match self.2 {
            Some(_) => standing(view::column().child(halves), self.2).build(),
            None => halves,
        })
    }

    fn update(&mut self, ratio: f64, _cx: &mut Cx<f64>) {
        if self.1 {
            self.0 = ratio;
        }
    }
}

/// The line of a splitter moves as the user sets it, before the app answers. It stays there if the app
/// takes that, and goes back if not, though the app sends no document. Each time one layout is made, also
/// if the user does something meanwhile; and none while the line is in hand.
#[test]
fn a_line_moves_at_once() {
    for takes in [true, false] {
        let mut steps = Steps::new(Halves(0.5, takes, None));
        let left = |steps: &Steps| steps.target(0).1[0];
        let is_due = |steps: &Steps| steps.viewer.lays_out_at().is_some();
        let was = left(&steps);
        steps.keys(&[Key::Tab, Key::Enter, Key::Right]);
        let moved = left(&steps);
        assert!(moved > was && !is_due(&steps), "{moved} {was}");
        steps.keys(&[Key::Enter]);
        assert!(is_due(&steps) && left(&steps) == moved);
        steps.type_meanwhile(&[Key::Enter, Key::Escape]);
        steps.lay_out();
        assert!(left(&steps).abs_diff(moved) <= 1 && !is_due(&steps));
        steps.settle();
        assert!(is_due(&steps));
        steps.lay_out();
        let ends = if takes { moved } else { was };
        assert!(left(&steps).abs_diff(ends) <= 1 && !is_due(&steps));
    }
}

/// A select on the grip takes the line, which then goes with the look, but not with the head's tremble,
/// and stays where the look leaves the panel. The next select sets it, wherever it is, and the app is told
/// once. A press beside the panel and a picture that is gone put it back, and the app is told nothing.
/// Meanwhile no layout is due.
#[test]
fn a_line_in_hand_goes_with_the_look() {
    let ends = [None, Some(Input::PutBack), Some(Input::Seen(false)), Some(faced(Key::Escape))];
    for end in ends {
        let mut steps = Steps::new(Halves(0.5, true, None));
        let (grip, [x, y]) = steps.target(0);
        let told = steps.acknowledged();
        steps.select([x, y]);
        let now = Instant::now();
        steps.gaze(Some([x + 170, y]), now);
        steps.gaze(Some([x + 260, y]), now);
        let held = steps.target(0).1;
        assert!(held[0] > x + 200 && held[1] == y, "{held:?}");
        let trembles = Aim { gaze: [f32::from(x) + 200.0, f32::from(y)], ..gaze_at([x + 260, y]) };
        steps.viewer.input(&mut steps.client, [Input::Gaze(Some(trembles))], now).unwrap();
        steps.gaze(None, now);
        assert_eq!((steps.target(0).1, steps.viewer.kept.focus()), (held, Some(grip)));
        steps.settle();
        assert_eq!(steps.acknowledged(), told + 1, "the focus alone");
        assert!(steps.viewer.lays_out_at().is_none());
        match end {
            None => steps.select([x + 260, y - 100]),
            Some(end) => steps.viewer.input(&mut steps.client, [end], now).unwrap(),
        }
        assert!(!steps.viewer.kept.holds_line());
        assert_eq!(steps.target(0).1, if end.is_none() { held } else { [x, y] }, "{end:?}");
        assert_eq!(steps.viewer.lays_out_at().is_some(), end.is_none());
        steps.viewer.report(&mut steps.client).unwrap();
        steps.settle();
        assert_eq!(steps.acknowledged(), told + 1 + u64::from(end.is_none()));
    }
}

/// The line in hand of a view whose app stopped is back where it was in what the view shows then.
#[test]
fn a_line_in_hand_is_back_as_the_app_stops() {
    let mut steps = Steps::new(Halves(0.5, true, None));
    let shown = |shared: &Shared| lock(shared).shown.levels[0].solid.clone();
    steps.keys(&[Key::Tab]);
    let was = shown(&steps.viewer.shared);
    steps.keys(&[Key::Enter, Key::Right, Key::Right]);
    let Steps { viewer, typing: (_giver, inputs), .. } = steps;
    let shared = viewer.shared.clone();
    assert!(shown(&shared) != was);
    let (shell, app) = pair(SocketType::SEQPACKET);
    drop(app);
    viewer.run(shell, &inputs);
    assert!(lock(&shared).ended && shown(&shared) == was);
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
        let focus = steps.viewer.kept.focus();
        steps.lay_out();
        assert_eq!(steps.viewer.kept.focus(), focus);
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
    let first = steps.viewer.kept.focus();
    assert!(matches!(first, Some(Target { part: Part::Whole, .. })));
    steps.keys(&[Key::Tab]);
    assert!(steps.viewer.kept.focus().is_some() && steps.viewer.kept.focus() != first);
    steps.keys(&[Key::Enter]);
    steps.settle();
    steps.lay_out();
    assert_eq!(steps.viewer.kept.focus(), None);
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
    let second = steps.viewer.kept.focus();
    steps.lay_out();
    assert_eq!(steps.viewer.kept.focus(), second);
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
    let (last, at) = *shown.view.targets().last().unwrap();
    assert_eq!((Some(last), at), (steps.viewer.kept.focus(), None));
    assert_eq!(*buttons.0.lock().unwrap(), []);
    steps.keys(&[Key::Tab, Key::Enter]);
    steps.settle();
    assert_eq!(*buttons.0.lock().unwrap(), [0]);
}

/// A view on `panel` given its `inputs`, with no thread.
fn unserved(panel: usize, inputs: Giver) -> AppView {
    let shared = Viewer::new(panel, VIEWPORT, "app").shared;
    AppView {
        app: "app".into(),
        shared,
        inputs,
        told: None,
        told_behind: None,
        told_system: None,
        told_sizes: (Sizes::default(), false),
        left: false,
        ahead: false,
        says_lost: false,
        hides_focus: false,
        asked: None,
        told_asked: 0,
        warned: false,
        runs: true,
        spent: Duration::ZERO,
    }
}

/// The view ahead is told the gaze as it comes, leaves, or moves `GAZE_MOVES`
/// pixels from where it was told; a view the user turned from is told it did, and that so they let go of a
/// line in hand; and a
/// view that had too many inputs waiting is told once it has room.
#[test]
fn the_gaze_is_told_as_it_moves() {
    let mut views = Views::default();
    let [two, three] = [2, 3].map(|panel| {
        let (inputs, taken) = inputs().unwrap();
        views.views[panel] = Some(unserved(panel, inputs));
        taken
    });
    views.gaze(2, None);
    // That each is one of two.
    for view in [&two, &three] {
        assert_eq!(view.take().unwrap(), [Input::Sizes(Sizes::default(), true)]);
    }
    let at = |at| Some(Aim::from(at));
    for point in [[100.0, 200.0], [103.9, 197.5], [97.0, 203.0], [104.0, 200.0]] {
        views.gaze(2, at(point));
    }
    assert_eq!(two.take().unwrap(), [[100.0, 200.0], [104.0, 200.0]].map(|point| Input::Gaze(at(point))));
    // It moves as far without the head's tremble alone.
    let [near, far] = [3.0, 5.0].map(|x| Aim { gaze: [104.0, 200.0], steady: [104.0 + x, 200.0] });
    for aim in [near, far] {
        views.gaze(2, Some(aim));
    }
    assert_eq!(two.take().unwrap(), [Input::Gaze(Some(far))]);
    let ten = at([10.0; 2]);
    views.gaze(3, ten);
    assert_eq!(two.take().unwrap(), [Input::PutBack, Input::Gaze(None)]);
    assert_eq!(three.take().unwrap(), [Input::Gaze(ten)]);
    views.gaze(3, None);
    views.gaze(3, None);
    assert_eq!(three.take().unwrap(), [Input::Gaze(None)]);
    // Full, then emptied.
    let tab = faced(Key::Tab);
    while views.views[3].as_ref().unwrap().inputs.give(tab) {}
    assert!(!views.gaze(3, ten));
    let mut waiting = Vec::new();
    while let inputs @ [_, ..] = &three.take().unwrap()[..] {
        waiting.extend_from_slice(inputs);
    }
    assert!(waiting.iter().all(|&input| input == tab), "the gaze did not fit");
    views.gaze(3, ten);
    assert_eq!(three.take().unwrap(), [Input::Gaze(ten)]);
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
    assert_eq!(steps.viewer.kept.focus(), None);
    steps.gaze(Some(at_plus), start);
    // A key that moves nothing leaves the gaze dwelling.
    steps.keys(&[Key::Down]);
    steps.dwell(after(1) - Duration::from_millis(1));
    assert_eq!(steps.viewer.kept.focus(), None);
    steps.dwell(after(1));
    assert_eq!(steps.viewer.kept.focus(), Some(plus));
    let [x, y] = at_plus;
    steps.gaze(Some([x + 3, y + 2]), after(2));
    // Off it and back on: dwelt on again, focused already, with nothing to wait for.
    steps.gaze(None, after(3));
    steps.gaze(Some(at_plus), after(3));
    steps.dwell(after(4));
    assert_eq!(steps.viewer.dwell, None);
    steps.dwell(after(10));
    steps.settle();
    assert_eq!((steps.viewer.kept.focus(), steps.acknowledged()), (Some(plus), reported + 1));
    // Tab moves the focus on, to the list, and the gaze on + leaves it there.
    steps.keys(&[Key::Tab]);
    let list = steps.viewer.kept.focus();
    assert!(matches!(list, Some(Target { part: Part::Item(_), .. })));
    steps.gaze(Some(at_plus), after(11));
    steps.dwell(after(20));
    assert_eq!(steps.viewer.kept.focus(), list);
    // On − too briefly, then long enough.
    steps.gaze(Some(at_minus), after(21));
    steps.gaze(None, after(21) + DWELL / 2);
    steps.dwell(after(30));
    assert_eq!(steps.viewer.kept.focus(), list);
    steps.gaze(Some(at_minus), after(31));
    steps.dwell(after(32));
    assert_eq!(steps.viewer.kept.focus(), Some(minus));
    steps.settle();
    assert_eq!(*demo.0.lock().unwrap(), (0, 0), "nothing was pressed");
}

/// The gaze on a list's row focuses the list there, and Enter selects it.
#[test]
fn the_gaze_focuses_a_list_s_row() {
    let demo = Demo::default();
    let mut steps = Steps::new(demo.clone());
    let ((row, at), start) = (steps.target(5), Instant::now());
    assert_eq!(row.part, Part::Item(3));
    steps.gaze(Some(at), start);
    steps.dwell(start + DWELL);
    assert_eq!(steps.viewer.kept.focus(), Some(row));
    steps.keys(&[Key::Enter]);
    steps.settle();
    assert_eq!(*demo.0.lock().unwrap(), (0, 3));
}

/// The glasses' select presses the target at the point it says at once, with no dwell,
/// though the gaze was told elsewhere and a key moved the focus; at a text or a blank
/// place, it presses nothing, and the focus stays.
#[test]
fn a_select_presses_what_is_looked_at() {
    let demo = Demo::default();
    let mut steps = Steps::new(demo.clone());
    let ((minus, at_minus), (plus, at_plus), now) = (steps.target(0), steps.target(1), Instant::now());
    let select = |steps: &mut Steps, point: [u16; 2]| {
        steps
            .viewer
            .input(&mut steps.client, [Input::Select { aim: gaze_at(point), keymap: None, at: now, holds: false }], now)
            .unwrap();
        steps.settle();
        (steps.viewer.kept.focus(), demo.0.lock().unwrap().0)
    };
    steps.keys(&[Key::Tab]);
    steps.gaze(Some(at_plus), now);
    assert_eq!(steps.viewer.kept.focus(), Some(minus));
    assert_eq!(select(&mut steps, at_plus), (Some(plus), 1));
    assert_eq!(select(&mut steps, at_minus), (Some(minus), 0));
    for nothing in [[5, 5], [1200, at_plus[1]]] {
        assert_eq!(select(&mut steps, nothing), (Some(minus), 0));
    }
    steps.gaze(None, now);
    assert_eq!(select(&mut steps, at_plus), (Some(plus), 1));
}

/// A select on a row near the end of what shows leaves the list as it is, and one on the
/// pill there scrolls it, again and again until its end, and then does nothing while the
/// gaze stays.
#[test]
fn a_select_scrolls_by_a_pill() {
    let mut steps = Steps::new(Rows);
    let now = Instant::now();
    let shown = |steps: &Steps| {
        let targets = steps.viewer.shown.as_ref().unwrap().view.targets().iter();
        targets.filter(|(_, shown)| shown.is_some()).copied().collect::<Vec<_>>()
    };
    let mut select = |point: [u16; 2]| {
        steps
            .viewer
            .input(&mut steps.client, [Input::Select { aim: gaze_at(point), keymap: None, at: now, holds: false }], now)
            .unwrap();
        steps.settle();
        steps.slides(0.0);
        shown(&steps)
    };
    let middle = |rect: Rect| [0, 1].map(|axis| ((rect[0][axis] + rect[1][axis]) / 2.0) as u16);
    let first = select([5, 5]);
    let [.., (row, Some([[left, top], _])), (pill, Some(at_pill))] = first[..] else { panic!("{first:?}") };
    assert_eq!((row.part, pill.part), (Part::Item(first.len() as u64 - 2), Part::Scroll(Way::Down)));
    assert_eq!(select([left as u16 + 9, top as u16 + 9]), first);
    let mut last = first;
    for _ in 0..6 {
        let next = select(middle(at_pill));
        assert!(next.iter().any(|(target, _)| *target == pill), "{next:?}");
        last = next;
    }
    assert!(last.iter().any(|(target, _)| target.part == Part::Item(39)));
    assert_eq!(select(middle(at_pill)), last);
    let beside = [at_pill[0][0] as u16 + 40, middle(at_pill)[1]];
    assert!(select(beside).iter().all(|(target, _)| *target != pill), "it goes with the gaze");
    let pressed = steps.viewer.kept.focus().map(|target| target.part);
    assert_eq!(pressed, Some(Part::Item(39)), "the row beside it");
}

/// Who presses on at one place on the strip of a pill, in its middle or at its side, with the gaze there all the
/// time or a finger lifted each time, presses nothing by once too often; but does once they mean what is there, and
/// at once in the row above the strip.
#[test]
fn a_press_too_many_presses_no_row() {
    let ways = [0.5, 0.1].into_iter().flat_map(|across| [(across, true), (across, false)]);
    for ((across, is_lifted), above) in ways.flat_map(|way| [(way, true), (way, false)]) {
        let mut steps = Steps::new(Rows);
        let (_, Some([[left, top], [right, bottom]])) =
            *steps.viewer.shown.as_ref().unwrap().view.targets().last().unwrap()
        else {
            panic!()
        };
        let at = [left + across * (right - left), (top + bottom) / 2.0].map(|along| along as u16);
        let mut press = |at| {
            steps.select(at);
            steps.slides(0.0);
            if is_lifted {
                steps.gaze(None, Instant::now());
            }
            (steps.viewer.kept.focus().unwrap().part, steps.viewer.ends.is_some())
        };
        let pages = (1..).find(|_| press(at) == (Part::Scroll(Way::Down), true)).unwrap();
        assert!(pages > 1, "{pages}");
        if above {
            assert_eq!(press([at[0], top as u16 - 5]).0, Part::Item(38), "{across} {is_lifted}");
            continue;
        }
        assert_eq!(press(at).0, Part::Scroll(Way::Down), "{across} {is_lifted}");
        assert_eq!(press([at[0] + 100, at[1]]).0, Part::Item(39), "{across} {is_lifted}");
    }
}

/// A field for a name, a button and another field, and what the app got, as the tests see
/// it: each text typed, and each submitted. Its fields are as `kind` makes them. It takes a
/// text as `takes` makes it, and may change what its field is for at the first. If it `ticks`, a count
/// over them goes up by itself every few ms.
#[derive(Clone)]
struct Names {
    kind: fn(Field<Got>) -> Field<Got>,
    got: Arc<Mutex<(Vec<String>, Vec<String>)>>,
    name: String,
    takes: fn(String) -> String,
    changes: bool,
    /// Whether it says how long the name is, under all else, once it has one.
    counts: bool,
    ticks: Option<u32>,
    /// Whether it asks for the focus on the name at its start.
    asks: bool,
}

#[derive(Clone)]
enum Got {
    Typed(String),
    Submitted,
    Ticks,
}

impl Names {
    fn new(takes: fn(String) -> String) -> Names {
        let (got, name) = (Arc::default(), String::new());
        Names { kind: |field| field, got, name, takes, changes: false, counts: false, ticks: None, asks: false }
    }

    /// The texts typed, and those submitted.
    fn got(&self) -> (Vec<String>, Vec<String>) {
        self.got.lock().unwrap().clone()
    }
}

impl App for Names {
    type Message = Got;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<Got> {
        let field = |id, value: &str| {
            let field = view::field(value, Got::Typed).on_submit(Got::Submitted).with_id(Id::root(id));
            (self.kind)(field)
        };
        let changed = self.changes && !self.got().0.is_empty();
        let name = field("name", &self.name).placeholder(if changed { "Town" } else { "Name" });
        let column = self.ticks.iter().fold(view::column(), |column, ticks| column.text(ticks.to_string()));
        let column = column.child(name).button("Next", Got::Submitted).child(field("last", ""));
        let counts = self.counts && !self.name.is_empty();
        s4_rui::View::new(if counts { column.text(self.name.len().to_string()) } else { column })
    }

    fn update(&mut self, got: Got, _cx: &mut Cx<Got>) {
        let (typed, submitted) = &mut *self.got.lock().unwrap();
        match got {
            Got::Typed(text) => {
                typed.push(text.clone());
                self.name = (self.takes)(text);
            }
            Got::Submitted => submitted.push(self.name.clone()),
            Got::Ticks => self.ticks = self.ticks.map(|ticks| ticks + 1),
        }
    }

    fn subscriptions(&self) -> Subscriptions<Got> {
        let subscriptions = Subscriptions::new();
        if self.ticks.is_some() { subscriptions.timer("tick", 4, |_| Got::Ticks) } else { subscriptions }
    }

    fn start(&mut self, cx: &mut Cx<Got>) {
        if self.asks {
            cx.focus(Id::root("name"));
        }
    }
}

/// The keys that type `text`.
pub(crate) fn typing(text: &str) -> Vec<Key> {
    text.chars().map(Key::Char).collect()
}

/// Whether the view as last drawn shows `text`, on a line.
fn shows(steps: &Steps, text: &str) -> bool {
    let glyphs: Vec<_> = panels::quads(text, 1.0, [0.0; 2], Role::Text.color()).map(|quad| quad.uv).collect();
    let ink = &steps.viewer.shown.as_ref().unwrap().view.levels()[0].ink;
    ink.windows(glyphs.len()).any(|quads| quads.iter().map(|quad| quad.uv).eq(glyphs.iter().copied()))
}

/// What is typed shows though the app is slow, and stays through the documents it sends of
/// what it had until then; it gets every text, and what is submitted whole.
#[test]
fn what_is_typed_stays_until_a_slow_app_has_it() {
    let names = Names::new(|text| text);
    let mut steps = Steps::new(names.clone());
    assert!(shows(&steps, "Name"));
    steps.keys(&[Key::Tab]);
    for text in ["A", "Ad", "Ada"] {
        steps.keys(&typing(&text[text.len() - 1..]));
        assert!(shows(&steps, text));
    }
    // The focus told, and the first text.
    for _ in 0..2 {
        assert_eq!(steps.server.turn().unwrap(), ControlFlow::Continue(()));
    }
    steps.viewer.receive(&mut steps.client).unwrap();
    steps.lay_out();
    assert_eq!(names.got().0, ["A"]);
    assert!(shows(&steps, "Ada"));
    steps.keys(&[Key::Left, Key::Backspace, Key::Enter]);
    assert!(shows(&steps, "Aa"));
    steps.settle();
    assert!(shows(&steps, "Aa"), "answered, and not laid out");
    steps.lay_out();
    assert!(shows(&steps, "Aa"));
    assert_eq!(names.got(), (["A", "Ad", "Ada", "Aa"].map(String::from).to_vec(), vec!["Aa".into()]));
    // The caret is where it was.
    steps.keys(&typing("v"));
    assert!(shows(&steps, "Ava"));
}

/// Once the app has had what was typed its own word shows, and the user goes on from it:
/// of an app that refuses it, though it sends no document, and of one that changes it.
#[test]
fn an_app_has_the_last_word_on_what_is_typed() {
    let mut steps = Steps::new(Names::new(|_| String::new()));
    steps.keys(&[&[Key::Tab], &typing("Ada")[..]].concat());
    assert!(shows(&steps, "Ada"));
    steps.settle();
    assert!(shows(&steps, "Name") && !shows(&steps, "A"));
    let names = Names::new(|text| text.trim().to_uppercase() + "!");
    let mut steps = Steps::new(names.clone());
    steps.keys(&[&[Key::Tab], &typing("ada ")[..]].concat());
    steps.settle();
    steps.lay_out();
    assert!(shows(&steps, "ADA!"));
    steps.keys(&typing("b"));
    steps.settle();
    assert_eq!(names.got().0.last().unwrap(), "ADA!b");
}

/// An app need not take a field's Enter: the view goes on.
#[test]
fn a_field_need_not_be_submitted() {
    struct Plain(Arc<Mutex<Vec<String>>>);
    impl App for Plain {
        type Message = String;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<String> {
            let text = self.0.lock().unwrap().last().cloned().unwrap_or_default();
            s4_rui::View::new(view::column().child(view::field(text, |text| text)))
        }

        fn update(&mut self, text: String, _cx: &mut Cx<String>) {
            self.0.lock().unwrap().push(text);
        }
    }
    let got = Arc::default();
    let mut steps = Steps::new(Plain(Arc::clone(&got)));
    for keys in [&[Key::Tab, Key::Char('A')][..], &[Key::Enter], &[Key::Char('d')]] {
        steps.keys(keys);
        steps.settle();
        steps.lay_out();
    }
    steps.keys(&[Key::Enter, Key::Char('a')]);
    steps.settle();
    assert_eq!(*got.lock().unwrap(), ["A", "Ad", "Ada"]);
    assert!(shows(&steps, "Ada"));
}

/// What there was no room to send is sent once there is, as it is then, and is not
/// submitted before.
#[test]
fn what_is_typed_is_sent_at_last() {
    let names = Names::new(|text| text);
    let mut steps = Steps::new(names.clone());
    steps.keys(&[Key::Tab]);
    let drawn = steps.viewer.shown.as_ref().unwrap().drawing;
    while steps.client.try_send(UiEvent::Focus { node: None }, drawn).unwrap().is_some() {}
    steps.keys(&[&typing("Ada")[..], &[Key::Enter]].concat());
    assert!(shows(&steps, "Ada"));
    while steps.viewer.kept.report().is_some() {
        assert_eq!(names.got(), Default::default());
        steps.settle();
        steps.viewer.report(&mut steps.client).unwrap();
    }
    while names.got().0.is_empty() {
        steps.settle();
    }
    assert_eq!(names.got(), (vec!["Ada".into()], vec![]));
    steps.keys(&[Key::Enter]);
    steps.settle();
    assert_eq!(names.got().1, ["Ada"]);
}

/// A value given while there was no room is sent once the app made some, though it says
/// that it had what came before.
#[test]
fn a_value_is_sent_at_last() {
    let demo = Demo::default();
    let mut steps = Steps::new(demo.clone());
    steps.keys(&[Key::Tab, Key::Tab, Key::Tab, Key::Down]);
    steps.settle();
    let drawn = steps.viewer.shown.as_ref().unwrap().drawing;
    let mut waiting = 0;
    while steps.client.try_send(UiEvent::Focus { node: None }, drawn).unwrap().is_some() {
        waiting += 1;
    }
    steps.keys(&[Key::Enter]);
    assert!(steps.viewer.kept.is_due());
    // The app takes one at a turn.
    for _ in 0..=waiting {
        steps.settle();
        steps.viewer.report(&mut steps.client).unwrap();
    }
    assert_eq!(demo.0.lock().unwrap().1, 1);
}

/// A switch turned while there was no room, whose place another just like it takes before
/// there is, turns neither: not as the app's change comes, nor once that is laid out.
#[test]
fn a_value_is_never_sent_to_another_in_its_place() {
    let alike = Alike(Arc::new(Mutex::new((vec![0, 1, 2], Vec::new()))));
    let mut steps = Steps::new(alike.clone());
    steps.keys(&[Key::Tab, Key::Enter]);
    let drawn = steps.viewer.shown.as_ref().unwrap().drawing;
    // The focus and the press on Drop wait first, and the app takes one at a turn.
    let first = 2;
    let mut waiting = first;
    while steps.client.try_send(UiEvent::Focus { node: None }, drawn).unwrap().is_some() {
        waiting += 1;
    }
    steps.keys(&[Key::Tab, Key::Tab, Key::Enter]);
    assert!(steps.viewer.kept.is_due());
    for turn in 0..=waiting {
        if turn == first {
            assert!(steps.viewer.changed && alike.0.lock().unwrap().0 == [1, 2]);
            steps.lay_out();
        }
        assert_eq!(steps.server.turn().unwrap(), ControlFlow::Continue(()));
        steps.viewer.receive(&mut steps.client).unwrap();
        steps.viewer.report(&mut steps.client).unwrap();
    }
    assert!(!steps.viewer.kept.is_due());
    steps.settle();
    assert!(alike.0.lock().unwrap().1.is_empty());
}

/// What is typed for a field is never sent to what takes its place: a field that asks for
/// something else shows its own text.
#[test]
fn a_field_that_changes_drops_what_was_typed() {
    let names = Names { changes: true, ..Names::new(|_| String::new()) };
    let mut steps = Steps::new(names.clone());
    steps.keys(&[Key::Tab, Key::Char('A'), Key::Char('d')]);
    steps.settle();
    steps.keys(&typing("a"));
    steps.lay_out();
    steps.settle();
    assert_eq!(names.got().0, ["A"]);
    assert!(shows(&steps, "Town"));
    steps.keys(&typing("Ur"));
    steps.settle();
    assert_eq!(names.got().0, ["A", "U", "Ur"]);
}

/// While the user types, the gaze moves no focus, but a select does; and it does again once
/// they stopped.
#[test]
fn the_gaze_moves_no_focus_while_typing() {
    let names = Names::new(|text| text);
    let mut steps = Steps::new(names.clone());
    let ([(field, at_field), (next, at_next)], start) = ([0, 1].map(|n| steps.target(n)), Instant::now());
    let look = |steps: &mut Steps, at, dwells: u32| {
        steps.gaze(Some(at), start + dwells * DWELL);
        steps.dwell(start + (dwells + 1) * DWELL);
        steps.viewer.kept.focus()
    };
    let select = |steps: &mut Steps, at| {
        steps
            .viewer
            .input(
                &mut steps.client,
                [Input::Select { aim: gaze_at(at), keymap: None, at: start, holds: false }],
                start,
            )
            .unwrap();
        steps.settle();
        steps.viewer.kept.focus()
    };
    assert_eq!(look(&mut steps, at_field, 0), Some(field));
    assert_eq!(look(&mut steps, at_next, 2), Some(next), "not typing yet");
    look(&mut steps, at_field, 4);
    assert_eq!((select(&mut steps, at_field), look(&mut steps, at_next, 6)), (Some(field), Some(field)));
    steps.keys(&typing("Ada"));
    assert_eq!(
        (select(&mut steps, at_next), names.got()),
        (Some(next), (["A", "Ad", "Ada"].map(String::from).to_vec(), vec!["Ada".into()]))
    );
    assert_eq!(look(&mut steps, at_field, 8), Some(field));
    steps.keys(&[Key::Char('m'), Key::Escape]);
    assert_eq!(look(&mut steps, at_next, 10), Some(next));
}

/// A pointer that rests moves the focus among buttons, but neither into a field nor out of
/// one, typing or not: what is typed next is never in another field than the user chose.
#[test]
fn a_pointer_focuses_no_field_by_resting() {
    let mut steps = Steps::new(Form);
    steps.viewer.pointer = true;
    let ([name, secret, send, clear], start) = ([0, 1, 2, 3].map(|n| steps.target(n)), Instant::now());
    let rests = |steps: &mut Steps, (_, at): (Target, _), dwells: u32| {
        steps.gaze(Some(at), start + dwells * DWELL);
        steps.dwell(start + (dwells + 1) * DWELL);
        steps.viewer.kept.focus()
    };
    let on = [(send, 0), (clear, 2), (name, 4)].map(|(on, at)| rests(&mut steps, on, at));
    assert_eq!(on, [send, clear, clear].map(|(button, _)| Some(button)));
    steps.select(secret.1);
    steps.keys(&[Key::Char('x'), Key::Escape]);
    assert_eq!([(name, 6), (send, 8)].map(|(on, at)| rests(&mut steps, on, at)), [Some(secret.0); 2]);
}

/// Where the gaze rests, or the glasses' select presses, the focus has its ring; where a pointer does, it is as much,
/// but has that only once a key moves it on from there.
#[test]
fn the_focus_is_ringed_but_for_a_pointer() {
    for pointer in [false, true] {
        let (mut steps, start) = (Steps::new(Form), Instant::now());
        steps.viewer.pointer = pointer;
        let [send, clear] = [2, 3].map(|n| steps.target(n));
        let is_on = |steps: &Steps, (on, _): (Target, _)| {
            assert_eq!(steps.viewer.kept.focus(), Some(on));
            is_ringed(&lock(&steps.viewer.shared).shown)
        };
        steps.gaze(Some(clear.1), start);
        steps.dwell(start + DWELL);
        assert_eq!(is_on(&steps, clear), !pointer);
        steps.select(send.1);
        assert_eq!(is_on(&steps, send), !pointer);
        steps.keys(&[Key::Tab]);
        assert!(is_on(&steps, clear));
        steps.select(clear.1);
        assert_eq!(is_on(&steps, clear), !pointer);
    }
}

/// Where an app puts the focus as it starts, it has its ring on the glasses, and in a window only once a key moves it.
#[test]
fn the_first_focus_is_ringed_but_in_a_window() {
    for mut views in [Views::default(), Views::for_window(|| (), Board::default())] {
        let mut hides = connect(&mut views, "hides", Hides::default());
        let focus = |shown: &Frame| shown[0].as_ref().filter(|shown| has_focus(shown)).map(is_ringed);
        let shown = until(&views, &mut [&mut hides], |shown| focus(shown).is_some());
        assert_eq!(focus(&shown), Some(!views.pointer));
    }
}

/// Whether what is `shown` has the focus's ring.
fn is_ringed(shown: &Shown) -> bool {
    let Level { solid, ink, .. } = &shown.levels[0];
    solid.iter().chain(ink).any(|vertex| vertex.color == Role::Focus.color())
}

/// Two fields and two buttons.
struct Form;

impl App for Form {
    type Message = ();

    fn view(&self, _: &ViewContext) -> s4_rui::View<()> {
        let field = || view::field("", |_| ());
        s4_rui::View::new(view::column().child(field()).child(field()).button("Send", ()).button("Clear", ()))
    }

    fn update(&mut self, _: (), _: &mut Cx<()>) {}
}

/// A name and a password. It asks something, in a dialog, once that is two characters long,
/// until it is answered.
#[derive(Clone, Default)]
pub(crate) struct Joins(Arc<Mutex<Joining>>);

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Joining {
    name: String,
    password: String,
    answered: bool,
    /// Whether it takes no more names: there is a button in the name's place, of the same id.
    full: bool,
    /// Whether the name is typed as a password.
    secret: bool,
    /// Where its panel stands, if not as any other.
    place: Option<panel::Place>,
}

#[derive(Clone)]
pub(crate) enum Join {
    Name(String),
    Password(String),
    Answer,
}

impl App for Joins {
    type Message = Join;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<Join> {
        let Joining { name, password, answered, full, secret: hidden, place } = self.0.lock().unwrap().clone();
        if full {
            return s4_rui::View::new(
                view::column().child(view::button("Too late", Join::Answer).with_id(Id::root("name"))),
            );
        }
        let long = password.len() == 2;
        let secret = view::field(password, Join::Password).password();
        let name = view::field(name, Join::Name).with_id(Id::root("name"));
        let name = if hidden { name.password() } else { name };
        let labelled = |label, field: s4_rui::Node<Join>| view::form_field(field).label(view::text(label));
        let form = standing(view::column(), place)
            .padding(1.0)
            .gap(1.0)
            .child(view::text("Join the seed library"))
            .child(labelled("Your name", name.into()))
            .child(labelled("Password", secret.into()))
            .child(view::button("Join", Join::Answer));
        let ask = || view::dialog().header(view::text("Is it yours?")).footer(view::button("Yes", Join::Answer));
        s4_rui::View::new(if long && !answered { form.child(ask().build()) } else { form })
    }

    fn update(&mut self, join: Join, _cx: &mut Cx<Join>) {
        let mut joining = self.0.lock().unwrap();
        match join {
            Join::Name(name) => joining.name = name,
            Join::Password(password) => joining.password = password,
            Join::Answer => joining.answered = true,
        }
    }
}

impl Steps {
    /// Now, or once a press is no more taken for a second one of the last.
    fn past_deaf(&self) -> Instant {
        self.viewer.deaf.unwrap_or_else(Instant::now)
    }

    /// Presses the glasses' button on the `n`th target, with no keyboard there.
    fn press(&mut self, n: usize) {
        self.press_at(gaze_at(self.target(n).1), self.past_deaf());
    }

    /// Has what glides be where so much of its way is `left`, as of its time.
    fn slides(&mut self, left: f32) {
        const TAKES: Duration = Duration::from_secs(3600);
        let gone = TAKES.mul_f32(1.0 - left.cbrt());
        self.viewer.slides = [clock(ClockId::Monotonic).saturating_sub(gone), TAKES];
        thread::sleep(self.viewer.next_draw.saturating_duration_since(Instant::now()));
        self.viewer.slide();
    }

    /// The same, looking there, at this time.
    fn press_at(&mut self, aim: Aim, now: Instant) {
        self.presses(aim, now, false);
    }

    /// Holds a finger there until this time.
    fn hold_at(&mut self, aim: Aim, now: Instant) {
        self.presses(aim, now, true);
    }

    fn presses(&mut self, aim: Aim, now: Instant, holds: bool) {
        let select = Input::Select { aim, keymap: Some(Keymap::default()), at: now, holds };
        self.viewer.shared.waiting.store(1, Ordering::Relaxed);
        self.viewer.input(&mut self.client, [select], now).unwrap();
        // Those that wait for what is said yet are not taken.
        assert_eq!(self.viewer.shared.waiting.load(Ordering::Relaxed), self.viewer.held.len() as u64);
        self.viewer.report(&mut self.client).unwrap();
    }

    /// Presses the keys on the screen of these `labels`, and lets the app answer each.
    fn tap(&mut self, labels: &[&str]) {
        for label in labels {
            self.press_at(at(self.viewer.pad.as_ref().unwrap(), label), self.past_deaf());
            self.settle();
            self.lay_out();
        }
    }

    /// The keys on the screen, as handed over, but at rest: the last level, if it is theirs.
    fn pad(&self) -> Option<Level> {
        let last = lock(&self.viewer.shared).shown.levels.last().cloned()?;
        let last = Level { rising: Vec::new(), ..last };
        (last == self.viewer.pad.as_ref()?.at_rest(0.into())).then_some(last)
    }
}

/// With the glasses alone, a press of a field opens keys, whose presses type in it, a
/// capital and a digit too, until Done; in a password too, which shows as dots.
#[test]
fn a_name_and_a_password_are_typed_with_the_glasses() {
    let joins = Joins::default();
    let mut steps = Steps::new(joins.clone());
    assert!(steps.pad().is_none());
    steps.press(0);
    let name = steps.viewer.kept.focus();
    assert!(steps.pad().is_some());
    steps.tap(&["Shift", "R", "o", "x", "Delete", "s", " ", "123", "2", "abc", "a"]);
    assert_eq!(joins.0.lock().unwrap().name, "Ros 2a");
    assert!(shows(&steps, "Ros 2a") && steps.pad().is_some());
    assert_eq!((steps.viewer.kept.focus(), steps.viewer.kept.typing()), (name, true));
    steps.tap(&["‹", "‹", "Done"]);
    assert!(steps.viewer.pad.is_none() && !steps.viewer.kept.typing());
    assert_eq!(steps.viewer.kept.focus(), name);
    // Pressed again, it has the caret at the end, wherever that was.
    steps.press(0);
    steps.tap(&["b", "Done"]);
    assert_eq!(joins.0.lock().unwrap().name, "Ros 2ab");

    steps.press(1);
    steps.tap(&["b", "3", "Delete", "e", "e"]);
    assert_eq!(steps.viewer.kept.around_caret(&steps.viewer.shown.as_ref().unwrap().layout), None);
    assert_eq!(joins.0.lock().unwrap().password, "bee");
    assert!(shows(&steps, "•••") && !shows(&steps, "bee"));

    // A letter that was forgotten: a press in the field is about there, and an arrow goes the rest.
    let caret = |steps: &Steps| steps.viewer.shown.as_ref().unwrap().view.caret().unwrap();
    let [[left, top], _] = caret(&steps);
    steps.press_at([left, top + 1.0].into(), steps.past_deaf());
    steps.settle();
    steps.tap(&["›", "r"]);
    assert_eq!(joins.0.lock().unwrap().password, "bree");
    steps.tap(&["‹", "‹", "a"]);
    assert_eq!(joins.0.lock().unwrap().password, "abree");
    steps.tap(&["Enter"]);
    assert!(steps.viewer.pad.is_none());
}

/// Two presses on a word, one soon after the other, select it, for what is typed next to take its place: the word that
/// the first was on, though the head shook, and also as that began the typing. Else each only puts the caret there.
#[test]
fn a_word_pressed_twice_is_replaced() {
    let joins = Joins::default();
    let mut steps = Steps::new(joins.clone());
    steps.press(0);
    steps.tap(&["b", "y", " ", "a", " ", "s", "e", "a"]);
    let [[left, top], [_, bottom]] = steps.viewer.shown.as_ref().unwrap().view.caret().unwrap();
    let on = |before: &str| Aim::from([left + panels::measure(before) * scene::BODY, (top + bottom) / 2.0]);
    let (a, sea, now) = (on("by a"), on("by a se"), Instant::now());
    let copied = |steps: &Steps| {
        let layout = &steps.viewer.shown.as_ref().unwrap().layout;
        layout.copied(&steps.viewer.kept).map(str::to_owned)
    };
    let mut from = now;
    for (presses, word) in [
        (&[(a, 0), (a, 500)][..], Some("a")),
        (&[(a, 0), (sea, 500)], Some("a")),
        (&[(sea, 0), (a, 500), (a, 1000)], Some("sea")),
        (&[(sea, 0)], None),
        (&[(a, 0), (a, 700)], None),
        (&[(a, 0), (on("by a sea by the wall"), 500)], None),
    ] {
        from += Duration::from_secs(5);
        for &(aim, after) in presses {
            steps.press_at(aim, from + Duration::from_millis(after));
        }
        assert_eq!(copied(&steps).as_deref(), word, "{presses:?}");
    }
    // Nor with anything else between them: a key, a scroll, a swipe, what a phone's keyboard writes, another field.
    let field = steps.target(0).0;
    let other = gaze_at(steps.target(1).1);
    for nth in 0..5 {
        from += Duration::from_secs(5);
        steps.press_at(a, from);
        let at = from + Duration::from_millis(100);
        match nth {
            0 => steps.tap(&["‹"]),
            1 => steps.viewer.input(&mut steps.client, [Input::Scroll(a.gaze, 1.0)], at).unwrap(),
            2 => {
                let swipe = Input::Swipe { gaze: a.gaze, way: Way::Up, pressed: false };
                steps.viewer.input(&mut steps.client, [swipe], at).unwrap();
            }
            3 => {
                let written = steps.written();
                steps.viewer.shared.edits().push_back((field, Some((written.text.clone(), written))));
                steps.viewer.input(&mut steps.client, [Input::Edit], at).unwrap();
            }
            _ => steps.press_at(other, at),
        }
        steps.press_at(a, from + Duration::from_millis(500));
        assert_eq!((steps.viewer.typed_in(), copied(&steps)), (Some(field), None), "{nth}");
    }
    // The first of two begins the typing.
    steps.tap(&["Done"]);
    from += Duration::from_secs(5);
    steps.press_at(a, from);
    assert_eq!(copied(&steps), None);
    steps.press_at(a, from + Duration::from_millis(500));
    assert_eq!(copied(&steps).as_deref(), Some("a"));
    steps.settle();
    steps.tap(&["t", "h", "e"]);
    assert_eq!(joins.0.lock().unwrap().name, "by the sea");
}

/// With the glasses alone a field listens as it is pressed, and a key shows how loud the user is. It
/// mutes that, for the next field too, and Done ends it; either way the words stay. Another takes them
/// back. A password can't be spoken, nor anything if nothing hears.
#[test]
fn a_name_is_spoken_with_the_glasses() {
    let joins = Joins::default();
    let name = || joins.0.lock().unwrap().name.clone();
    let has = |steps: &Steps, label| pad::tests::shows(steps.viewer.pad.as_ref().unwrap(), label);
    let mut steps = Steps::new(joins.clone());
    steps.press(0);
    assert!(!has(&steps, "EN"));
    steps.tap(&["Done"]);
    let (wakes, woken) = mpsc::channel();
    let mut ear = Ear::new(&steps.viewer.voice, move || wakes.send(()).unwrap_or_default());
    steps.press(1);
    assert!(!has(&steps, "EN") && steps.viewer.speaks.is_none());
    steps.tap(&["Done"]);
    let hears = |steps: &mut Steps, ear: &Ear, heard| {
        ear.hears(heard);
        woken.recv_timeout(Duration::from_secs(10)).unwrap();
        steps.viewer.heard(Instant::now());
        steps.viewer.report(&mut steps.client).unwrap();
        steps.settle();
        steps.lay_out();
    };
    let sentence = |text| Heard::Sentence(Some(Line::new(text).unwrap()));

    steps.press(0);
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: Language::ENGLISH, .. })));
    hears(&mut steps, &ear, Heard::Level(90));
    hears(&mut steps, &ear, Heard::Words(Line::new("Rosalind").unwrap()));
    assert!(shows(&steps, "Rosalind") && name().is_empty() && !has(&steps, "Undo"));
    steps.tap(&["Done"]);
    assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
    hears(&mut steps, &ear, sentence("Rosalind"));
    hears(&mut steps, &ear, Heard::Ended(Ok(())));
    steps.keys(&[]);
    assert_eq!((name().as_str(), steps.viewer.pad.is_some()), ("Rosalind", false));

    steps.press(0);
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
    steps.tap(&["Undo", "g", "r", "e"]);
    assert_eq!(name(), "gre");
    assert!(matches!(ear.asked(), Ok(ToVoice::Next { .. })), "what is said from then on goes after that");
    hears(&mut steps, &ear, Heard::Next);
    assert!(has(&steps, "great") && !has(&steps, "Undo") && !has(&steps, "Speak"));
    // Whether the keys are handed over again.
    let mut moves = |level| {
        let before = lock(&steps.viewer.shared).shown.levels.clone();
        ear.hears(Heard::Level(level));
        woken.recv_timeout(Duration::from_secs(10)).unwrap();
        steps.viewer.heard(Instant::now());
        !Arc::ptr_eq(&before, &lock(&steps.viewer.shared).shown.levels)
    };
    assert!(moves(200) && moves(120));
    // Once all of the last are as loud.
    assert_eq!([120; 20].map(&mut moves)[10..], [false; 10]);
    for (said, all) in [("Rosa", "gre Rosa"), ("Linden", "gre Rosa Linden")] {
        hears(&mut steps, &ear, sentence(said));
        assert_eq!(name(), all);
        assert!(has(&steps, "Undo") && !has(&steps, "Speak"), "it goes on");
    }
    steps.tap(&["Speak"]);
    assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
    hears(&mut steps, &ear, sentence("Moss"));
    hears(&mut steps, &ear, Heard::Ended(Ok(())));
    assert_eq!(name(), "gre Rosa Linden Moss");
    assert!(has(&steps, "Speak") && steps.pad().is_some());
    steps.tap(&["Done"]);
    steps.press(0);
    assert!(has(&steps, "Speak") && steps.viewer.speaks.is_none(), "it is muted");
    steps.tap(&["Speak"]);
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
}

/// A field with this text, which it asks for anew all the time.
struct Asked {
    text: Arc<Mutex<String>>,
    field: fn(Field<Option<String>>) -> Field<Option<String>>,
}

impl App for Asked {
    type Message = Option<String>;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<Option<String>> {
        let field = (self.field)(view::field(self.text.lock().unwrap().clone(), Some));
        s4_rui::View::new(view::column().child(field))
    }

    fn update(&mut self, typed: Option<String>, _cx: &mut Cx<Option<String>>) {
        if let Some(typed) = typed {
            *self.text.lock().unwrap() = typed;
        }
    }

    fn subscriptions(&self) -> Subscriptions<Option<String>> {
        Subscriptions::new().timer("looks", 5, |_| None)
    }
}

/// A textarea in a scroll that cuts it, under so many texts; how high the two are, in units.
struct Cut {
    under: usize,
    lines: usize,
    field: f64,
    scroll: f64,
}

impl App for Cut {
    type Message = Option<String>;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<Option<String>> {
        let text = (0..self.lines).map(|n| format!("line{n}")).collect::<Vec<_>>().join("\n");
        let field = view::field(text, Some).multiline().height_units(self.field);
        let page = (0..self.under).fold(view::column(), |page, n| page.text(format!("text {n}"))).child(field);
        s4_rui::View::new(view::column().child(view::scroll().child(page).build().height_units(self.scroll)))
    }

    fn update(&mut self, _typed: Option<String>, _cx: &mut Cx<Option<String>>) {}
}

/// A long text goes on in steps, each handed over, and the keys on the screen stay where they are. Two presses on a
/// word meanwhile select nothing, and two after that do.
#[test]
fn a_long_text_glides_and_then_has_words() {
    let text = (0..200).map(|n| format!("w{n}")).collect::<Vec<_>>().join(" ");
    let mut steps = Steps::new(Asked { text: Arc::new(Mutex::new(text)), field: Field::multiline });
    let [[left, top], _] = steps.viewer.stands(steps.target(0).0).unwrap();
    let ([word, edge], mut now) = ([60.0, 2.0].map(|by| Aim::from([left + 60.0, top + by])), Instant::now());
    steps.press_at(word, now);
    assert!(!steps.viewer.kept.is_on_way(), "as it opens");
    now += Duration::from_secs(1);
    steps.press_at(edge, now);
    assert!(steps.viewer.kept.is_on_way() && steps.viewer.slides[1] == Duration::from_millis(250));
    let keys = at(steps.viewer.pad.as_ref().unwrap(), "q");
    let shown = |steps: &Steps| lock(&steps.viewer.shared).shown.clone();
    let mut last = shown(&steps);
    for left in [0.6, 0.2] {
        steps.slides(left);
        assert!(shown(&steps).levels[0].ink != last.levels[0].ink && steps.viewer.kept.is_on_way(), "{left}");
        assert_eq!(at(steps.viewer.pad.as_ref().unwrap(), "q").gaze, keys.gaze);
        last = shown(&steps);
    }
    let mut selects = |steps: &mut Steps| {
        now += Duration::from_millis(300);
        steps.press_at(word, now);
        steps.written().selected > 0
    };
    assert!([(); 3].map(|_| selects(&mut steps)) == [false; 3] && steps.viewer.kept.is_on_way());
    steps.slides(0.0);
    assert!(!steps.viewer.kept.is_on_way());
    assert_eq!([(); 2].map(|_| selects(&mut steps)), [false, true]);
}

/// The sign of the edge that they look at is lit until they look elsewhere.
#[test]
fn an_edge_is_lit_under_the_look() {
    let mut steps = Steps::new(Asked { text: Arc::new(Mutex::new("sow ".repeat(400))), field: Field::multiline });
    let [[left, top], _] = steps.viewer.stands(steps.target(0).0).unwrap();
    let ([inside, edge], now) = ([40.0, -10.0].map(|by| Aim::from([left + 30.0, top + by])), Instant::now());
    steps.press_at(Aim::from([left + 30.0, top + 30.0]), now);
    let lit = [inside, edge, inside].map(|aim| {
        steps.viewer.input(&mut steps.client, [Input::Gaze(Some(aim))], now).unwrap();
        let mut ink = steps.viewer.shown.as_ref().unwrap().view.levels().iter().flat_map(|level| &level.ink);
        ink.any(|quad| quad.color == Role::Chosen.color())
    });
    assert_eq!(lit, [false, true, false]);
}

/// The first press opens a text that is longer than its field at its end: another word is there by the second, which
/// only puts the caret there.
#[test]
fn a_long_text_that_opens_has_no_word_selected() {
    let line = (0..60).map(|n| format!("w{n}")).collect::<Vec<_>>();
    for (text, lines, start) in [(line.join(" "), false, 0), (line.join("\n"), true, 0), ("w0 w1".into(), false, 2)] {
        let field = if lines { Field::multiline } else { |field| field };
        let mut steps = Steps::new(Asked { text: Arc::new(Mutex::new(text)), field });
        let [[left, top], _] = steps.viewer.stands(steps.target(0).0).unwrap();
        let (first, now) = (Aim::from([left + 30.0, top + 30.0]), Instant::now());
        steps.press_at(first, now);
        steps.press_at(first, now + Duration::from_millis(300));
        let written = steps.written();
        assert_eq!(written.selected, start, "{lines}");
        assert!(start > 0 || written.caret > 2 && written.caret < written.text.len(), "{lines} {}", written.caret);
        // From then on one press after another does.
        steps.press_at(first, now + Duration::from_secs(5));
        steps.press_at(first, now + Duration::from_millis(5300));
        assert!(steps.written().selected > 0, "{lines}");
    }
}

/// A finger held on a word selects it, also as that has a text that is longer than its field open at its end. Beside
/// the text it only puts the caret there, and so does the next press, however soon.
#[test]
fn a_word_that_a_finger_is_held_on_is_selected() {
    let now = Instant::now();
    let opened = |text: &str, field| Steps::new(Asked { text: Arc::new(Mutex::new(text.into())), field });
    let line = (0..60).map(|n| format!("w{n}")).collect::<Vec<_>>();
    let kinds: [(fn(_) -> _, _, _); 5] = [
        (|field| field, line.join(" "), Some("w1")),
        (Field::multiline, line.join(" "), Some("w1")),
        (Field::multiline, line.join("\n"), Some("w0")),
        (|field| field, "w0 w".into(), Some("w")),
        (|field| field, String::new(), None),
    ];
    for (nth, (field, text, word)) in kinds.into_iter().enumerate() {
        // Where the first character goes.
        let mut empty = opened("", field);
        empty.press(0);
        let [[left, top], _] = empty.viewer.shown.as_ref().unwrap().view.caret().unwrap();
        let aim = Aim::from([left + panels::measure("w0 w") * scene::BODY, top + 10.0]);
        for typing in [false, true] {
            let mut steps = opened(&text, field);
            if typing && word.is_some_and(|word| text.ends_with(word)) {
                steps.press_at(aim, now);
            }
            steps.hold_at(aim, now + Duration::from_millis(400));
            let Written { text, caret, selected } = steps.written();
            let end = word.map_or(0, |word| text.find(word).unwrap() + word.len());
            let end = if nth == 3 { text.len() } else { end };
            assert_eq!((caret, selected), (end, word.filter(|_| nth != 2).map_or(0, str::len)), "{nth} {typing}");
            assert!(steps.viewer.pad.is_some());
            steps.press_at(aim, now + Duration::from_millis(500));
            assert_eq!(steps.written().selected, 0, "{nth}");
        }
    }
    let mut secret = opened("I sow", Field::password);
    secret.hold_at(gaze_at(secret.target(0).1), now);
    assert_eq!(secret.written().selected, 5);
}

/// It is the word under the finger, though the field comes in whole as it opens, or its lines do; and by where that one
/// shows, while the user types in another that is longer.
#[test]
fn a_word_is_selected_where_it_showed() {
    let now = Instant::now();
    for (under, lines, field, scroll, by, down) in [(12, 5, 8.0, 16.0, 0.0, 1), (0, 12, 22.0, 18.0, 40.0, 4)] {
        let cut = |lines| Steps::new(Cut { under, lines, field, scroll });
        let mut steps = cut(lines);
        let [[left, top], _] = steps.viewer.stands(steps.target(0).0).unwrap();
        // The first line is a border and a gap below the field's top.
        let line = |n: usize| top + 8.0 - by + (n as f32 + 0.5) * panels::LINE_HEIGHT * scene::BODY;
        let on = Aim::from([left + 30.0, line(down)]);
        steps.viewer.input(&mut steps.client, [Input::Scroll(on.gaze, by.into())], now).unwrap();
        let was = lock(&steps.viewer.shared).shown.levels.clone();
        steps.hold_at(on, now);
        assert!(!Arc::ptr_eq(&was, &lock(&steps.viewer.shared).shown.levels));
        let written = steps.written();
        let marked = &written.text[written.caret - written.selected..written.caret];
        assert_eq!(marked, format!("line{down}"));
    }
}

/// A long text, a short one beside it and a number under them.
struct Beds;

impl App for Beds {
    type Message = String;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<String> {
        let row = view::row().child(view::field("sow ".repeat(40), |text| text).width_units(12.0));
        let row = row.child(view::field("peas and dill", |text| text).width_units(40.0));
        s4_rui::View::new(view::column().gap(1.0).child(row).child(view::field("12", |text| text).number()))
    }

    fn update(&mut self, _typed: String, _cx: &mut Cx<String>) {}
}

/// A finger is held on a field's text, not on its buttons or where a press has it go on. The word is found there while
/// the user types beside it, where the text is longer.
#[test]
fn a_finger_is_held_on_a_text_alone() {
    let (mut steps, now) = (Steps::new(Beds), Instant::now());
    let is_text = |steps: &Steps, at| lock(&steps.viewer.shared).shown.is_text(at);
    let targets = steps.viewer.shown.as_ref().unwrap().view.targets().to_vec();
    assert_eq!(targets.len(), 5);
    for &(on, shown) in &targets {
        let [from, to] = shown.unwrap();
        let middle = [0, 1].map(|n| (from[n] + to[n]) / 2.0);
        assert_eq!(is_text(&steps, middle), on.part == Part::Whole, "{on:?}");
        assert!(!is_text(&steps, [middle[0], to[1] + 2.0]), "{on:?}");
    }
    let [[left, top], [_, bottom]] = targets[0].1.unwrap();
    let (edge, y) = ([left + 3.0, (top + bottom) / 2.0], (top + bottom) / 2.0);
    assert!(is_text(&steps, edge));
    steps.press(0);
    assert!(!is_text(&steps, edge) && is_text(&steps, [left + 60.0, y]));

    let mut alone = Steps::new(Beds);
    alone.press(1);
    let [[left, _], _] = alone.viewer.shown.as_ref().unwrap().view.caret().unwrap();
    // On the last of its letters.
    steps.hold_at(Aim::from([left + panels::measure("peas") * scene::BODY - 3.0, y]), now);
    assert_eq!((steps.written().caret, steps.written().selected), (4, 4));
}

/// However soon they press past the edge of a long search, they come to its end, and none of the presses clears it; one
/// that they make once they saw that does.
#[test]
fn only_a_press_of_its_own_clears_a_long_search() {
    let text = (0..60).map(|n| format!("w{n}")).collect::<Vec<_>>().join(" ");
    for after in [100, 300] {
        let mut steps = Steps::new(Asked { text: Arc::new(Mutex::new(text.clone())), field: Field::search });
        let clears = steps.viewer.stands(steps.target(1).0).unwrap();
        let clears = Aim::from([0, 1].map(|n| (clears[0][n] + clears[1][n]) / 2.0));
        let mut now = Instant::now();
        steps.press(0);
        steps.keys(&[Key::Home]);
        for _ in 0..40 {
            now += Duration::from_millis(after);
            steps.press_at(clears, now);
            assert_eq!(steps.written().text, text);
        }
        assert!(steps.viewer.kept.is_on_way(), "it goes by where the text glides to");
        // The keys are as ever meanwhile, and push the end out of sight again.
        let pad = steps.viewer.pad.as_ref().unwrap();
        for key in ["q", "w"].map(|key| at(pad, key)) {
            steps.press_at(key, now);
        }
        assert_eq!(steps.written().text.len(), text.len() + 2, "{after}");
        for (wait, is_cleared) in [(DEAF, false), (2 * DEAF, true)] {
            steps.press_at(clears, now + wait);
            assert_eq!(steps.written().text.is_empty(), is_cleared, "{after}");
        }
    }
}

/// A search that the user cleared as they typed there keeps its keys, and Undo is among them; and it is once they come
/// to one that they cleared from outside.
#[test]
fn a_search_that_was_cleared_has_undo() {
    let text = Arc::new(Mutex::new("Peas".into()));
    let mut steps = Steps::new(Asked { text: text.clone(), field: Field::search });
    let has = |steps: &Steps| pad::tests::shows(steps.viewer.pad.as_ref().unwrap(), "Undo");
    steps.press(0);
    assert!(!has(&steps));
    steps.press(1);
    assert!(steps.written().text.is_empty() && has(&steps));
    steps.tap(&["Undo"]);
    assert!(steps.written().text == "Peas" && !has(&steps));
    steps.tap(&["Done"]);
    steps.press(1);
    steps.settle();
    assert!(text.lock().unwrap().is_empty() && steps.viewer.pad.is_none());
    steps.press(0);
    assert!(has(&steps));
}

/// Each press past an edge of a long text has it go on, however soon it comes after the last, to its end, and none
/// selects a word, nor there; but two on the first word that shows, or on the last, do. Of a text that shows whole,
/// two beside a word select it.
#[test]
fn presses_past_an_edge_go_on_and_select_nothing() {
    let words = (0..60).map(|n| format!("w{n}")).collect::<Vec<_>>();
    // Outside the field's border, at it, or hardly past the text.
    let ways = [(false, -12.0), (false, 2.0), (false, 22.0), (true, -12.0), (true, 2.0), (true, 14.0)];
    for ((lines, far), after) in ways.into_iter().flat_map(|way| [100, 300, 500].map(|after| (way, after))) {
        let text = words.join(if lines { "\n" } else { " " });
        let field = if lines { Field::multiline } else { |field| field };
        let mut steps = Steps::new(Asked { text: Arc::new(Mutex::new(text.clone())), field });
        let [[left, top], [right, bottom]] = steps.viewer.stands(steps.target(0).0).unwrap();
        let (y, mut now) = ((top + bottom) / 2.0, Instant::now());
        steps.press_at(Aim::from([left + 30.0, y]), now);
        let edges = if lines { [[left + 30.0, top + far], [left + 30.0, bottom - far]] } else { [[left + far, y], [right - far, y]] };
        for (edge, last) in edges.into_iter().zip([0, text.len()]) {
            now += Duration::from_secs(5);
            let goes_on = |steps: &Steps| steps.viewer.shown.as_ref().unwrap().view.edge(edge).is_some();
            let mut at = steps.written().caret;
            for _ in 0..40 {
                now += Duration::from_millis(after);
                let went_on = goes_on(&steps);
                steps.press_at(Aim::from(edge), now);
                let is = steps.written();
                assert!(is.selected == 0 && (is.caret != at || !went_on), "{lines} {after} {at}");
                at = is.caret;
            }
            // Outside the border the last one is where the text ends, and the next do nothing.
            assert!(!goes_on(&steps) && (far < 0.0 || at.abs_diff(last) <= 3), "{lines} {after} {at}");
        }
        // It is not one of two with a press on a word either, neither the first nor the second.
        let [_, [_, low]] = steps.viewer.shown.as_ref().unwrap().view.caret().unwrap();
        let word = if lines { [left + 30.0, low - 3.0] } else { [right - 40.0, y] };
        for (first, second, selected) in [(word, edges[1], 0), (edges[1], word, 0), (word, word, 3)] {
            now += Duration::from_secs(5);
            steps.slides(0.0);
            steps.press_at(Aim::from(first), now);
            steps.press_at(Aim::from(second), now + Duration::from_millis(after));
            assert_eq!(steps.written().selected, selected, "{lines} {after}");
        }
        now += Duration::from_secs(5);
        for nth in 0..40 {
            steps.press_at(Aim::from(edges[0]), now + nth * Duration::from_millis(after));
        }
        now += Duration::from_secs(60);
        steps.slides(0.0);
        let [[_, high], _] = steps.viewer.shown.as_ref().unwrap().view.caret().unwrap();
        let word = if lines { [left + 30.0, high + 3.0] } else { [left + 30.0, y] };
        steps.press_at(Aim::from(word), now);
        steps.press_at(Aim::from(word), now + Duration::from_millis(after));
        assert_eq!((steps.written().selected, steps.written().caret), (2, 2), "{lines} {after}");
    }
    let fields: [(fn(_) -> _, _, _); 3] = [
        (|field| field, [[22.0, 30.0], [2.0, 30.0]], 1),
        (Field::multiline, [[25.0, 14.0], [25.0, 2.0]], 1),
        (Field::password, [[22.0, 30.0], [2.0, 30.0]], 5),
    ];
    for (nth, (field, beside, selected)) in fields.into_iter().enumerate() {
        for [x, y] in beside {
            let mut steps = Steps::new(Asked { text: Arc::new(Mutex::new("I sow".into())), field });
            let [[left, top], _] = steps.viewer.stands(steps.target(0).0).unwrap();
            let (at, now) = (Aim::from([left + x, top + y]), Instant::now());
            steps.press_at(at, now);
            steps.press_at(at, now + Duration::from_millis(300));
            assert_eq!(steps.written().selected, selected, "{nth} {x} {y}");
        }
    }
}

/// A field that a scroll cuts comes in whole as it is opened, and so has another line there by the second
/// press.
#[test]
fn a_field_that_comes_in_has_no_word_selected() {
    let mut steps = Steps::new(Cut { under: 12, lines: 5, field: 8.0, scroll: 16.0 });
    let field = steps.target(0).0;
    let was = steps.viewer.stands(field).unwrap();
    let (first, now) = (Aim::from([was[0][0] + 30.0, was[0][1] + 30.0]), Instant::now());
    steps.press_at(first, now);
    assert!(steps.viewer.stands(field) != Some(was));
    steps.press_at(first, now + Duration::from_millis(300));
    assert_eq!(steps.written().selected, 0);
}

/// One that is higher than its scroll stays where it is as it opens, but its lines move to what shows of it.
#[test]
fn lines_that_come_in_have_no_word_selected() {
    let mut steps = Steps::new(Cut { under: 0, lines: 12, field: 22.0, scroll: 18.0 });
    let field = steps.target(0).0;
    let [[left, top], _] = steps.viewer.stands(field).unwrap();
    let (middle, now) = (Aim::from([left + 30.0, top + 200.0]), Instant::now());
    steps.viewer.input(&mut steps.client, [Input::Scroll(middle.gaze, 40.0)], now).unwrap();
    let was = steps.viewer.stands(field).unwrap();
    steps.press_at(middle, now);
    assert_eq!(steps.viewer.stands(field), Some(was));
    steps.press_at(middle, now + Duration::from_millis(300));
    assert_eq!(steps.written().selected, 0);
    // There they stay, for the next two.
    steps.press_at(middle, now + Duration::from_secs(5));
    steps.press_at(middle, now + Duration::from_millis(5300));
    assert!(steps.written().selected > 0);
}

/// An app that takes nothing of what is typed answers with the text that it had, and no new document: a word that was
/// pressed in the text typed isn't selected in that one.
#[test]
fn a_text_that_the_app_refuses_has_no_word_selected() {
    for between in [false, true] {
        let name = "Sow peas now".to_owned();
        let mut steps = Steps::new(Names { name, ..Names::new(|_| "Sow peas now".into()) });
        let [[left, top], _] = steps.viewer.stands(steps.target(0).0).unwrap();
        let peas = Aim::from([left + 18.0 + panels::measure("Sow pe") * scene::BODY, top + 30.0]);
        steps.press(0);
        for key in ["x", "y"] {
            steps.press_at(at(steps.viewer.pad.as_ref().unwrap(), key), steps.past_deaf());
        }
        assert_eq!(steps.written().text, "Sow peas nowxy");
        let from = Instant::now() + Duration::from_secs(5);
        steps.press_at(peas, from);
        if between {
            steps.settle();
        }
        steps.press_at(peas, from + Duration::from_millis(300));
        assert_eq!(steps.written().selected, if between { 0 } else { 4 });
        steps.settle();
        let written = steps.written();
        assert_eq!((written.text.as_str(), written.selected), ("Sow peas now", 0), "{between}");
    }
}

/// What the app puts before the word selected leaves it so, and all else that it changes takes the selection away, or
/// parts two presses.
#[test]
fn a_text_that_the_app_changes_keeps_the_word_or_none() {
    for (now_is, stays) in [
        ("Now sow peas now", true),
        ("Sow peas now, please", false),
        ("Sow sweet peas now", true),
        ("Sow pears now", false),
        ("Sow peas peas now", true),
        ("Sow peas now peas now", true),
    ] {
        for between in [false, true] {
            let text = Arc::new(Mutex::new("Sow peas now".to_owned()));
            let mut steps = Steps::new(Asked { text: Arc::clone(&text), field: |field| field });
            let [[left, top], _] = steps.viewer.stands(steps.target(0).0).unwrap();
            let peas = Aim::from([left + 18.0 + panels::measure("Sow pe") * scene::BODY, top + 30.0]);
            let from = Instant::now();
            steps.press_at(peas, from);
            let from = from + Duration::from_secs(5);
            steps.press_at(peas, from);
            if !between {
                steps.press_at(peas, from + Duration::from_millis(100));
                assert_eq!(steps.written().selected, 4);
            }
            now_is.clone_into(&mut text.lock().unwrap());
            let until = Instant::now() + Duration::from_secs(10);
            while steps.written().text != now_is {
                assert!(Instant::now() < until, "the app's text doesn't come");
                thread::sleep(Duration::from_millis(5));
                steps.settle();
                steps.lay_out();
            }
            if between {
                steps.press_at(peas, from + Duration::from_millis(500));
            }
            assert_eq!(steps.written().selected, if stays && !between { 4 } else { 0 }, "{now_is} {between}");
        }
    }
}

/// Two fields one under the other, each pressed once near its edge, have nothing selected.
#[test]
fn two_presses_are_in_one_field() {
    let mut steps = Steps::new(Messages { names: vec!["Ada", "Ben"], got: Arc::default() });
    let [above, under] = [0, 2].map(|nth| steps.viewer.shown.as_ref().unwrap().view.targets()[nth].1.unwrap());
    let [last, first] = [above[1][1] - 1.0, under[0][1] + 1.0].map(|y| Aim::from([under[0][0] + 20.0, y]));
    let now = Instant::now();
    steps.press_at(first, now);
    steps.keys(&[Key::Char('b'), Key::Char('y')]);
    let from = now + Duration::from_secs(5);
    steps.press_at(last, from);
    steps.press_at(first, from + Duration::from_millis(500));
    let written = steps.written();
    assert_eq!((written.text.as_str(), written.selected), ("by", 0));
}

/// A word is selected by two presses also while the rest of the sentence that it is in comes between them, and what is
/// said next takes its place; but not once other words came between them.
#[test]
fn a_word_that_was_said_is_said_anew() {
    let joins = Joins::default();
    let mut steps = Steps::new(joins.clone());
    let (wakes, woken) = mpsc::channel();
    let mut ear = Ear::new(&steps.viewer.voice, move || wakes.send(()).unwrap_or_default());
    let hears = |steps: &mut Steps, ear: &Ear, heard| {
        ear.hears(heard);
        woken.recv_timeout(Duration::from_secs(10)).unwrap();
        steps.viewer.heard(Instant::now());
        steps.viewer.report(&mut steps.client).unwrap();
        steps.settle();
        steps.lay_out();
    };
    let line = |text| Line::new(text).unwrap();
    let copied = |steps: &Steps| {
        let layout = &steps.viewer.shown.as_ref().unwrap().layout;
        layout.copied(&steps.viewer.kept).map(str::to_owned)
    };
    steps.press(0);
    let [[left, top], [_, bottom]] = steps.viewer.shown.as_ref().unwrap().view.caret().unwrap();
    let peas = Aim::from([left + panels::measure("Sow pe") * scene::BODY, (top + bottom) / 2.0]);
    let from = Instant::now() + Duration::from_secs(5);
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
    hears(&mut steps, &ear, Heard::Words(line("sow peas by the")));
    steps.press_at(peas, from);
    hears(&mut steps, &ear, Heard::Sentence(Some(line("Sow peas by the wall."))));
    steps.press_at(peas, from + Duration::from_millis(500));
    assert_eq!(copied(&steps).as_deref(), Some("peas"));
    assert!(matches!(ear.asked(), Ok(ToVoice::Next { .. })));
    hears(&mut steps, &ear, Heard::Next);
    hears(&mut steps, &ear, Heard::Words(line("Beans")));
    assert!(shows(&steps, "Sow beans by the wall."));
    hears(&mut steps, &ear, Heard::Sentence(Some(line("Beans."))));
    assert_eq!(joins.0.lock().unwrap().name, "Sow beans by the wall.");
    // A name in English is none in Spanish.
    let mut from = from;
    for (word, says, text) in [
        ("Sow be", "", "Sow Monday by the wall."),
        ("Sow Monday b", "EN", "Sow Monday monday the wall."),
    ] {
        from += Duration::from_secs(5);
        let at = Aim::from([left + panels::measure(word) * scene::BODY, (top + bottom) / 2.0]);
        steps.press_at(at, from);
        steps.press_at(at, from + Duration::from_millis(500));
        if !says.is_empty() {
            steps.tap(&[says]);
        }
        hears(&mut steps, &ear, Heard::Next);
        hears(&mut steps, &ear, Heard::Sentence(Some(line("Monday."))));
        assert_eq!(joins.0.lock().unwrap().name, text);
    }

    let from = from + Duration::from_secs(5);
    steps.press_at(peas, from);
    hears(&mut steps, &ear, Heard::Next);
    hears(&mut steps, &ear, Heard::Words(line("tall")));
    steps.press_at(peas, from + Duration::from_millis(500));
    assert_eq!(copied(&steps), None);
}

/// While the keys are open none takes the place of another, whether the user can speak by then or not:
/// what was one to speak never types, and says why it can't, and what was Space never listens.
#[test]
fn the_keys_to_speak_keep_their_place() {
    let joins = Joins::default();
    let mut steps = Steps::new(joins.clone());
    let mut ear = Ear::new(&steps.viewer.voice, || ());
    let pressed = |steps: &mut Steps, aim| {
        steps.press_at(aim, steps.past_deaf());
        steps.settle();
        steps.lay_out();
        let listens = steps.viewer.speaks.is_some();
        (joins.0.lock().unwrap().name.clone(), listens, steps.viewer.voice.marker(Instant::now()))
    };
    let typed = |name: &str, says: Option<Why>| (name.to_owned(), false, says.map(Marker::Says));
    steps.press(0);
    let [speak, language, space] = ["Speak", "EN", "Space"].map(|key| at(steps.viewer.pad.as_ref().unwrap(), key));
    drop(ear);
    while steps.viewer.voice.can_hear() {
        thread::yield_now();
    }
    steps.viewer.heard(Instant::now());
    assert_eq!(pressed(&mut steps, speak), typed("", Some(Why::Muted)));
    assert_eq!(pressed(&mut steps, language), typed("", Some(Why::Muted)));
    assert_eq!(pressed(&mut steps, space).0, " ");
    ear = Ear::new(&steps.viewer.voice, || ());
    joins.0.lock().unwrap().secret = true;
    steps.tap(&["a"]);
    assert_eq!(pressed(&mut steps, speak), typed(" a", Some(Why::Password)));
    joins.0.lock().unwrap().secret = false;
    steps.tap(&["b"]);
    assert_eq!(pressed(&mut steps, speak), (" ab".into(), true, Some(Marker::Opens)));
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: Language::ENGLISH, .. })));
    steps.tap(&["Done"]);
    drop(ear);
    while steps.viewer.voice.can_hear() {
        thread::yield_now();
    }
    // Opened without them.
    steps.press(0);
    ear = Ear::new(&steps.viewer.voice, || ());
    assert_eq!(pressed(&mut steps, space), typed(" ab ", None));
    steps.tap(&["Done"]);
    steps.press(0);
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
    pressed(&mut steps, speak);
    assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
}

/// The user is heard in the language they chose last, by its key or a keyboard's, in whatever field, and
/// as they speak too: what they said before stays.
#[test]
fn the_language_is_the_one_chosen_last() {
    let joins = Joins::default();
    let mut steps = Steps::new(joins.clone());
    let (wakes, woken) = mpsc::channel();
    let mut ear = Ear::new(&steps.viewer.voice, move || wakes.send(()).unwrap_or_default());
    let has = |steps: &Steps, label| pad::tests::shows(steps.viewer.pad.as_ref().unwrap(), label);
    let hears = |steps: &mut Steps, ear: &Ear, heard| {
        ear.hears(heard);
        woken.recv_timeout(Duration::from_secs(10)).unwrap();
        steps.viewer.heard(Instant::now());
        steps.viewer.report(&mut steps.client).unwrap();
    };
    let line = |text| Line::new(text).unwrap();
    steps.press(0);
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: Language::ENGLISH, .. })));
    hears(&mut steps, &ear, Heard::Words(line("Rosa")));
    steps.tap(&["EN"]);
    assert!(matches!(ear.asked(), Ok(ToVoice::Next { language: Language::SPANISH, .. })));
    assert!(has(&steps, "ES"));
    hears(&mut steps, &ear, Heard::Sentence(Some(line("Rosa"))));
    hears(&mut steps, &ear, Heard::Next);
    hears(&mut steps, &ear, Heard::Words(line("Lind")));
    assert!(shows(&steps, "Rosa Lind"));
    let speak = |language| Input::Speak { language, faced: true };
    steps.viewer.input(&mut steps.client, [speak(Language::SPANISH)], Instant::now()).unwrap();
    assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
    hears(&mut steps, &ear, Heard::Sentence(Some(line("Linden"))));
    hears(&mut steps, &ear, Heard::Ended(Ok(())));
    steps.settle();
    steps.lay_out();
    assert_eq!(joins.0.lock().unwrap().name, "Rosa Linden");
    steps.press(0);
    assert!(has(&steps, "Hablar") && has(&steps, "ES"));
    steps.tap(&["ES"]);
    assert!(has(&steps, "Speak") && has(&steps, "EN") && steps.viewer.speaks.is_none(), "it is muted");
    steps.tap(&["Done"]);
    steps.viewer.input(&mut steps.client, [speak(Language::SPANISH)], Instant::now()).unwrap();
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: Language::SPANISH, .. })));
    steps.press(0);
    assert!(has(&steps, "ES"));
}

/// A key goes down as it is pressed, and comes up by itself. The next press waits for neither,
/// nor does what the app shows of them.
#[test]
fn a_key_goes_down_and_comes_up() {
    let joins = Joins::default();
    let mut steps = Steps::new(joins.clone());
    steps.press(0);
    let start = steps.past_deaf() + 10 * HELD;
    let rising = |steps: &Steps| {
        let shown = &lock(&steps.viewer.shared).shown;
        let keys = shown.levels.last().unwrap().rising.iter();
        keys.map(|(key, went)| (key.is_down(), went.from > 0.0)).collect::<Vec<_>>()
    };
    let h = at(steps.viewer.pad.as_ref().unwrap(), "h");
    steps.viewer.input(&mut steps.client, [Input::Gaze(Some(h))], start).unwrap();
    // It comes nearer for the ring, and goes down from there.
    assert_eq!(rising(&steps), [(false, false)]);
    steps.press_at(h, start);
    assert_eq!(rising(&steps), [(true, true)]);
    // At once after the first: that comes up as this goes down.
    steps.press_at(at(steps.viewer.pad.as_ref().unwrap(), "a"), start + HELD / 4);
    // How far the first had gone by then, and so which way it goes now, is the clock's to say.
    let down = |steps: &Steps| rising(steps).into_iter().filter(|&(is_down, _)| is_down).collect::<Vec<_>>();
    assert_eq!(down(&steps), [(true, true)]);
    assert!(steps.viewer.lays_out_from <= start);
    steps.settle();
    steps.lay_out();
    assert!(shows(&steps, "ha") && down(&steps) == [(true, true)]);
    steps.viewer.come_up(start + HELD);
    assert_eq!(down(&steps), [(true, true)]);
    steps.viewer.come_up(start + HELD / 4 + HELD);
    assert!(!rising(&steps).is_empty() && down(&steps).is_empty());
    assert_eq!(joins.0.lock().unwrap().name, "ha");
}

/// A word that is pressed completes the one typed, with a space, which goes again at the end;
/// the app hears of it once.
#[test]
fn a_word_completes_what_is_typed() {
    let names = Names::new(|text| text);
    let mut steps = Steps::new(names.clone());
    steps.press(0);
    steps.tap(&["t", "the"]);
    assert_eq!(names.got().0, ["t", "the "]);
    steps.tap(&["Shift", "G", "r", "Group", "Enter"]);
    assert_eq!(names.got().0.last().unwrap(), "the Group");
    assert_eq!(names.got().1, ["the Group"]);
    // Nothing completes what is in the middle of a word, or selected.
    for (key, around) in [(Key::Char('s'), Some(("the Groups", ""))), (Key::Left, None), (Key::All, None)] {
        steps.keys(&[key]);
        let Viewer { kept, shown, .. } = &steps.viewer;
        assert_eq!(kept.around_caret(&shown.as_ref().unwrap().layout), around, "{key:?}");
    }
}

/// One that is completed before more of the text has no space after it, which would be one too many.
#[test]
fn a_word_completed_in_the_middle_has_no_space_after_it() {
    for (typed, texts) in [(&[" "][..], ["the h", "the .h"]), (&["123", ",", "abc"], ["the,h", "the,.h"])] {
        let names = Names::new(|text| text);
        let mut steps = Steps::new(names.clone());
        steps.press(0);
        steps.tap(&["t"]);
        steps.tap(typed);
        steps.tap(&["h", "‹", "‹", "the"]);
        assert_eq!(names.got().0.last().unwrap(), texts[0]);
        // And the next sign takes no space away.
        steps.tap(&["›", "123", "."]);
        assert_eq!(names.got().0.last().unwrap(), texts[1]);
    }
}

/// The shell's own menu is offered no words, but digits, also for what is no password, as one that shows: with the
/// space after a word a hidden network's name is another. And no keyboard of the system's, which is another program,
/// hears of what is typed there.
#[test]
fn what_is_typed_in_the_menu_is_for_it_alone() {
    for in_menu in [false, true] {
        let mut steps = Steps::new(Joins::default());
        steps.viewer.menu = in_menu.then(|| (Menu::begin(Voice::default()).unwrap().0, Spot::of_menu(0, None)));
        steps.press(0);
        steps.tap(&["t"]);
        let has = |label| pad::tests::shows(steps.viewer.pad.as_ref().unwrap(), label);
        assert_eq!([has("the"), has("7")], [!in_menu, in_menu]);
        assert_eq!(steps.viewer.shared.field().is_some(), !in_menu);
    }
}

/// The space after a word that was completed goes at the end, though the field was pressed again
/// meanwhile; and where the app takes no spaces no letter goes for it.
#[test]
fn a_completed_word_keeps_its_letters() {
    let apps: [fn(String) -> String; 2] = [|text| text, |text| text.replace(' ', "")];
    for (takes, again) in apps.into_iter().flat_map(|takes| [(takes, false), (takes, true)]) {
        let names = Names::new(takes);
        let mut steps = Steps::new(names.clone());
        steps.press(0);
        steps.tap(&["t", "the"]);
        if again {
            steps.press(0);
        }
        steps.tap(&["Enter"]);
        assert_eq!(names.got().1, ["the"], "{again}");
    }
}

/// A second press of the glasses' button right after the one that ended the typing presses
/// nothing of what was under the keys; one after that does.
#[test]
fn a_second_press_of_done_does_nothing() {
    let mut steps = Steps::new(Joins::default());
    let (field, at_field) = steps.target(0);
    steps.press(0);
    steps.tap(&["Done"]);
    let ended = steps.viewer.deaf.unwrap() - DEAF;
    for (after, typing) in [(DEAF / 2, false), (DEAF, true)] {
        // However late its thread takes it.
        let aim = gaze_at(at_field);
        let select = Input::Select { aim, keymap: Some(Keymap::default()), at: ended + after, holds: false };
        steps.viewer.input(&mut steps.client, [select], ended + 2 * DEAF).unwrap();
        assert_eq!((steps.viewer.kept.typing(), steps.viewer.kept.focus()), (typing, Some(field)));
    }
}

/// Under the keys nothing stands out of the page; it does again once they are gone, whether the
/// user is done or the field went.
#[test]
fn the_page_is_flat_under_the_keys() {
    let joins = Joins::default();
    let mut steps = Steps::new(joins.clone());
    let flat = |steps: &Steps| steps.viewer.shown.as_ref().unwrap().view.levels()[0].raised.is_empty();
    assert!(!flat(&steps));
    for label in ["Done", "a"] {
        steps.press(0);
        assert!(flat(&steps));
        joins.0.lock().unwrap().full = label == "a";
        steps.tap(&[label]);
        assert!(steps.viewer.pad.is_none() && !flat(&steps), "{label}");
    }
}

/// While a dialog that came is over the field, the keys are in front of it, and type; once
/// they are done it can be pressed.
#[test]
fn the_keys_stay_in_front_of_a_dialog() {
    let joins = Joins::default();
    let mut steps = Steps::new(joins.clone());
    steps.press(1);
    let password = steps.viewer.kept.focus();
    steps.tap(&["b", "e"]);
    let dialog = steps.viewer.shown.as_ref().unwrap().view.levels()[1].height;
    assert!(dialog > 0.0 && steps.pad().unwrap().surfaces[0].1 > dialog);
    steps.tap(&["Shift", "E"]);
    assert_eq!(joins.0.lock().unwrap().password, "beE");
    assert_eq!(steps.viewer.kept.focus(), password);
    steps.tap(&["Delete", "Done"]);
    assert!(steps.viewer.pad.is_none());
    assert!(!steps.viewer.kept.typing());
    steps.press(4);
    steps.settle();
    assert!(joins.0.lock().unwrap().answered);
}

/// They open for no keyboard's user, nor for what is no field, and go once a key is typed
/// on one, a target elsewhere is pressed, the user leaves, or the view ends.
#[test]
fn the_keys_go_with_what_they_are_for() {
    let joins = Joins::default();
    let mut steps = Steps::new(joins.clone());
    steps.select(steps.target(0).1);
    assert!(steps.viewer.kept.typing() && steps.viewer.pad.is_none());
    steps.keys(&[Key::Escape]);
    steps.press(2);
    assert!(steps.viewer.pad.is_none());
    let goes: [fn(&mut Steps); 4] = [
        |steps| steps.keys(&[Key::Char('a')]),
        |steps| {
            steps.tap(&["Shift"]);
            steps.press(0);
        },
        |steps| steps.viewer.input(&mut steps.client, [Input::StopTyping], Instant::now()).unwrap(),
        |steps| steps.viewer.hand_over(true),
    ];
    for (n, goes) in goes.iter().enumerate() {
        steps.press(1);
        assert!(steps.pad().is_some(), "{n}");
        let typed_in = steps.viewer.kept.focus();
        goes(&mut steps);
        // A press of another field opens them anew for that.
        assert_eq!(steps.pad().is_some(), n == 1, "{n}");
        assert_eq!(steps.viewer.kept.focus() != typed_in, n == 1);
        if n == 1 {
            steps.tap(&["b"]);
            assert_eq!(joins.0.lock().unwrap().name, "b");
        }
        steps.keys(&[Key::Escape]);
    }
}

/// Under the keys, and a key's width around them, the page's targets are not looked at and
/// not pressed; a press on nothing leaves the keys as they are, and one beyond is the page's.
#[test]
fn the_page_is_not_pressed_under_the_keys_nor_near_them() {
    let joins = Joins::default();
    let mut steps = Steps::new(joins.clone());
    let join = steps.target(2);
    steps.press(0);
    steps.tap(&["Shift"]);
    // On the button that goes under them, as wide as the panel: their left edge is at 420.
    let on_join = |x| gaze_at([x, join.1[1]]);
    for x in [640, 430, 400, 350] {
        let look = on_join(x);
        assert_eq!(steps.viewer.shown.as_ref().unwrap().view.target(look.gaze), Some(join.0));
        steps.viewer.input(&mut steps.client, [Input::Gaze(Some(look))], Instant::now()).unwrap();
        assert!(steps.viewer.gazed().is_none() && steps.viewer.dwell.is_none(), "{x}");
    }
    let was = steps.pad();
    for x in [390, 350] {
        steps.press_at(on_join(x), steps.past_deaf());
        assert!(was.is_some() && steps.pad() == was);
    }
    // Between the name and the top of the panel nothing is.
    steps.press_at(gaze_at([600, 2]), steps.past_deaf());
    assert!(steps.pad() == was);
    steps.press_at(on_join(330), steps.past_deaf());
    steps.settle();
    assert!(steps.viewer.pad.is_none() && joins.0.lock().unwrap().answered);
}

/// Once the app takes the field away the keys go, and a press on its way to one does nothing.
#[test]
fn the_keys_go_with_their_field() {
    let joins = Joins::default();
    let mut steps = Steps::new(joins.clone());
    steps.press(0);
    joins.0.lock().unwrap().full = true;
    steps.tap(&["a"]);
    assert!(steps.viewer.pad.is_none() && !shows(&steps, "Your name"));
    let ([(_, at_late)], now) = ([steps.target(0)], Instant::now());
    for (at, answered) in [(now, false), (now + DEAF, true)] {
        steps.press_at(gaze_at(at_late), at);
        steps.settle();
        assert_eq!(joins.0.lock().unwrap().answered, answered);
    }
}

/// A note of many lines, under a title and a button.
struct Note(String);

impl App for Note {
    type Message = Option<String>;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<Option<String>> {
        let field = view::field(self.0.clone(), Some).multiline().height_units(24.0);
        s4_rui::View::new(view::column().gap(1.0).child(view::text("Beds")).button("Sow", None).child(field))
    }

    fn update(&mut self, text: Option<String>, _cx: &mut Cx<Option<String>>) {
        self.0 = text.unwrap_or_default();
    }
}

/// Of a field with no room for the keys above it nor under it, the line typed on is in sight,
/// wherever the caret goes.
#[test]
fn the_keys_leave_the_line_typed_on_in_sight() {
    let mut steps = Steps::new(Note(String::new()));
    steps.press(1);
    let mut lines = Vec::new();
    for _ in 0..24 {
        let line = steps.viewer.shown.as_ref().unwrap().view.caret().unwrap();
        let pad = steps.viewer.pad.as_ref().unwrap();
        assert!(!pad.covers(line), "{line:?}");
        lines.push(line[0][1]);
        steps.tap(&["Enter"]);
    }
    assert!(lines[23] - lines[0] > 300.0, "{lines:?}");
}

/// A box of a volume does not show through the keys that cover it.
#[test]
fn the_keys_cover_a_volume() {
    let mut steps = Steps::new(Spinner::default());
    let [(_, volume)] = steps.viewer.shown.as_ref().unwrap().view.volumes()[..] else { panic!("no volume") };
    for (field, boxes) in [([[0.0; 2], volume[0]], 0), (volume, 1)] {
        let pad = Pad::new(Keymap::default(), field, VIEWPORT, None, false);
        assert_eq!(pad.covers(volume), boxes == 0);
        steps.viewer.pad = Some(pad);
        assert_eq!(steps.viewer.volumes_drawn().boxes.len(), boxes);
    }
}

/// The views of two apps, each with a field, shown.
struct Two {
    views: Views,
    servers: [Option<Server>; 2],
    apps: [Names; 2],
    /// Where the first field of each is.
    field: Aim,
}

impl Two {
    fn new() -> Two {
        Two::of(Views::default(), [|field| field; 2])
    }

    /// In `views`, their fields as `kinds` make them.
    fn of(mut views: Views, kinds: [fn(Field<Got>) -> Field<Got>; 2]) -> Two {
        let apps = kinds.map(|kind| Names { kind, ..Names::new(|text| text) });
        let servers = [0, 1].map(|n| Some(connect(&mut views, ["a", "b"][n], apps[n].clone())));
        let field = gaze_at(Steps::new(Names::new(|text| text)).target(0).1);
        let mut two = Two { views, servers, apps, field };
        two.until(|_, shown| says(shown, 0, "a", None) && says(shown, 1, "b", None));
        two
    }

    fn until(&mut self, mut done: impl FnMut(&Two, &Frame) -> bool) {
        let mut servers = mem::take(&mut self.servers);
        until(&self.views, &mut servers.iter_mut().flatten().collect::<Vec<_>>(), |shown| done(self, shown));
        self.servers = servers;
    }

    /// Gives `keys` with the head turned to the panel `ahead`, waiting for no view.
    fn keys(&mut self, ahead: usize, keys: &[Key]) {
        keys.iter().for_each(|&key| self.views.key(ahead, key, false));
    }

    /// Puts the focus of both views on their field.
    fn on_fields(&mut self) {
        for n in [0, 1] {
            self.keys(n, &[Key::Tab]);
            self.taken();
        }
    }

    /// Waits until the views' threads took all they were given, the menu's too.
    fn taken(&mut self) {
        self.until(|two, _| {
            let menu = two.views.menu.iter().map(|own| &own.view);
            let mut views = two.views.views.iter().flatten().chain(menu);
            views.all(|view| view.shared.waiting.load(Ordering::Acquire) == 0)
        });
    }

    /// Waits until the last text the app `n` got is `text`, and it had as many `submitted`.
    /// A key that went elsewhere is missing from it for ever.
    fn gets(&mut self, n: usize, text: &str, submitted: usize) {
        self.until(|two, _| {
            let (typed, all) = two.apps[n].got();
            typed.last().map_or("", String::as_str) == text && all.len() == submitted
        });
    }
}

/// Two apps' views and the menu, whose sign shows, and where that is.
fn with_menu() -> (Two, Aim) {
    let mut views = Views::default();
    views.have_menu();
    let mut two = Two::of(views, [|field| field; 2]);
    two.on_fields();
    let mut sign = None;
    two.until(|two, _| {
        sign = two.views.menu().and_then(|shown| shown.levels[0].surfaces.first().map(|&(sign, _)| sign));
        sign.is_some()
    });
    let [from, to] = sign.unwrap();
    (two, [0, 1].map(|i| (from[i] + to[i]) / 2.0).into())
}

/// What the menu shows, open or not, with a microphone if that listens or not, once `keys` are pressed.
pub(crate) fn menu(open: bool, listens: Option<bool>, keys: &[Key]) -> Shown {
    menu_of(&mut with_menu().0, open, listens, keys, wifi::Failure::NoRadio)
}

/// The same, with a radio that is connected or not, and joins no network, for this reason; and whether it shows
/// alone.
pub(crate) fn wifi_menu(open: bool, connected: bool, keys: &[Key], why: wifi::Failure) -> (Shown, bool) {
    let (mut two, _) = with_menu();
    has_radio(&two.views, connected);
    let shown = menu_of(&mut two, open, Some(true), keys, why);
    (shown, two.views.is_menu_alone())
}

fn menu_of(two: &mut Two, open: bool, listens: Option<bool>, keys: &[Key], why: wifi::Failure) -> Shown {
    let _ear = listens.map(|listens| {
        two.views.voice.mute(!listens);
        Ear::new(&two.views.voice, || ())
    });
    two.views.gaze_menu(0, None);
    if open {
        two.views.typed(0, Typed::Menu);
        shows_menu(two, true);
    }
    settle(two, why);
    for keys in keys.chunk_by(|a, b| matches!((a, b), (Key::Char(_), Key::Char(_)))) {
        two.keys(0, keys);
        settle(two, why);
    }
    risen(two.views.menu().unwrap())
}

/// Waits until nothing new comes of what was pressed, and of what the system replies to that, for its part
/// ([`replies`]), and what is on the page then can be pressed: the menu takes no press so soon after a page came,
/// however late that was. What the menu asked for.
fn settle(two: &mut Two, why: wifi::Failure) -> Vec<wifi::Request> {
    let asked = [(); 2].map(|()| {
        two.taken();
        let (mut shown, mut since) = (two.views.menu(), Instant::now());
        two.until(|two, _| {
            let shows = two.views.menu();
            if shows.is_some() != shown.is_some() || shows.iter().zip(&shown).any(|(shows, shown)| !shows.is(shown)) {
                (shown, since) = (shows, Instant::now());
            }
            since.elapsed() > HELD + TWICE
        });
        replies(&mut two.views, why)
    });
    asked.concat()
}

/// Tells `views` of a radio, connected or not.
fn has_radio(views: &Views, connected: bool) {
    use qdos::network::{Event, InterfaceInfo, InterfaceKind, LinkState};
    let hears = |event: Event| views.hears(Some(event.into()));
    let (name, mac) = ("wlan0".to_string(), "02:00:00:00:00:01".into());
    let (interface, kind, link_state) = (name.clone(), InterfaceKind::Wifi, LinkState::Up);
    hears(Event::InterfaceUp(InterfaceInfo { name, mac, kind, link_state, index: 2, mtu: 1500 }));
    if connected {
        let name = b"Chestnut Lane 12".to_vec().try_into().unwrap();
        views.hears(Some(wifi::Event::Joined { interface: interface.clone(), name }.into()));
        hears(Event::Connected { interface });
    }
}

/// The same, with a radio, a battery, the glasses' sound card and one that can't be set, or all muted and a third
/// there.
pub(crate) fn sound_menu(open: bool, muted: bool, keys: &[Key]) -> Shown {
    use sound::Event::{Muted, Output};
    let (mut two, _) = with_menu();
    has_radio(&two.views, true);
    let glasses = Some("1-1".into());
    let cards =
        [(2, "USB Audio", None, Some(30)), (0, "HDMI", None, None), (4, "Glasses Audio", glasses, Some(45))];
    let cards = cards.map(|(card, name, glasses, percent)| {
        let loudness = percent.map(|percent: u8| percent.try_into().unwrap());
        let can_be_silent = glasses.is_some();
        Output(sound::Output { card, name: name.into(), glasses, loudness, can_be_silent })
    });
    for event in cards.into_iter().skip(usize::from(!muted)).chain([Muted(muted)]) {
        two.views.hears(Some(Event::Sound(event)));
    }
    two.views.hears(Some(qdos::battery::Event::Left { percent: 40, low: false }.into()));
    menu_of(&mut two, open, Some(true), keys, wifi::Failure::NoRadio)
}

/// The same, closed, as the battery is low, or nearly empty.
pub(crate) fn low_menu(is_empty: bool) -> Shown {
    use qdos::battery::Event::{Empty, Left};
    let (mut two, _) = with_menu();
    has_radio(&two.views, true);
    let battery = if is_empty { Empty } else { Left { percent: 10, low: true } };
    two.views.hears(Some(battery.into()));
    menu_of(&mut two, false, Some(true), &[], wifi::Failure::NoRadio)
}

/// Does the system's part for the menu's Wi-Fi: some networks are heard, and none can be joined
/// anew, for the reason `why`; nor does it sleep. What was asked for of the Wi-Fi.
fn replies(views: &mut Views, why: wifi::Failure) -> Vec<wifi::Request> {
    use wifi::Security::{Open, Wpa2, Wpa3};
    let mut asked = Vec::new();
    let ids = |request| {
        asked.push(request);
        Ok::<_, ()>(asked.len() as u32)
    };
    views.asks(ids).unwrap();
    let networks = [
        ("Chestnut Lane 12", Wpa3, 4, true),
        ("Upstairs", Wpa2, 3, false),
        ("Corner Cafe Guests", Open, 3, false),
        ("Workshop", Wpa3, 1, true),
        ("Garden House", Wpa2, 1, false),
    ];
    let heard = networks.map(|(name, security, strength, known)| wifi::Network {
        name: name.as_bytes().to_vec().try_into().unwrap(),
        security,
        strength: Some(strength),
        known,
        joined: false,
    });
    for (id, request) in (1..).zip(&asked) {
        views.replied(
            id,
            match request {
                Request::Wifi(wifi::Request::List) => Reply::Networks(heard.to_vec()),
                Request::Wifi(wifi::Request::Join { .. }) => Reply::Wifi(why),
                Request::Power(_) => Reply::Refused,
                _ => Reply::Ok,
            },
        );
    }
    let wifi = |request| if let Request::Wifi(request) = request { Some(request) } else { None };
    asked.into_iter().filter_map(wifi).collect()
}

/// A network is picked and joined by the keys alone, its password typed where the focus is, and each reply goes to
/// what it is for. Nothing but the menu shows while the password is typed. Escape goes back a page at a time, and
/// closes the menu from its first. Each page has the focus as it comes.
#[test]
fn a_network_is_joined_by_the_keys() {
    let (mut two, _) = with_menu();
    has_radio(&two.views, false);
    two.views.typed(0, Typed::Menu);
    shows_menu(&mut two, true);
    settle(&mut two, wifi::Failure::WrongPassword);
    let mut press = |keys: &[Key]| {
        two.keys(0, keys);
        let asked = settle(&mut two, wifi::Failure::WrongPassword);
        (asked, [two.views.open_menu().is_some(), two.views.is_menu_alone()])
    };
    let [closed, open, alone] = [[false, false], [true, false], [true, true]];
    assert_eq!(press(&[Key::Tab, Key::Enter]), (vec![wifi::Request::List], open));
    // One that is known, and from there back with what has the focus.
    assert_eq!(press(&[Key::Tab, Key::Enter]), (vec![], open));
    assert_eq!(press(&[Key::Enter]), (vec![], open));
    assert_eq!(press(&[Key::Tab, Key::Tab, Key::Enter]), (vec![], alone));
    let name = wifi::Name::try_from(b"Upstairs".to_vec()).unwrap();
    for (typed, all) in [("seven brown", "seven brown"), (" hens", "seven brown hens")] {
        let password = wifi::Password::try_from(all.to_string()).ok();
        let keys: Vec<_> = typing(typed).into_iter().chain([Key::Enter]).collect();
        let joins = wifi::Request::Join { name: name.clone(), password, hidden: false };
        assert_eq!(press(&keys), (vec![joins], alone));
    }
    for shows in [open, open, closed] {
        assert_eq!(press(&[Key::Escape]), (vec![], shows));
    }
}

/// Each press on a card's + goes a step from what the system told last.
#[test]
fn a_card_gets_louder_with_each_press() {
    let (mut two, _) = with_menu();
    let output = |percent: u8| {
        let (name, loudness) = ("USB Audio".into(), percent.try_into().ok());
        Some(Event::Sound(sound::Event::Output(sound::Output {
            card: 2,
            name,
            glasses: None,
            loudness,
            can_be_silent: true,
        })))
    };
    let waits = |two: &mut Two| {
        let since = Instant::now();
        two.until(|_, _| since.elapsed() > 2 * HELD);
    };
    two.views.hears(Some(Event::Sound(sound::Event::Muted(false))));
    two.views.hears(output(45));
    two.views.typed(0, Typed::Menu);
    shows_menu(&mut two, true);
    settle(&mut two, wifi::Failure::NoRadio);
    two.keys(0, &[Key::Tab, Key::Tab, Key::Right]);
    for percent in [50, 55, 60] {
        two.keys(0, &[Key::Enter]);
        let (mut asked, deadline) = (Vec::new(), Instant::now() + Duration::from_secs(10));
        while asked.is_empty() && Instant::now() < deadline {
            waits(&mut two);
            let asks = two.views.asks(|request| {
                asked.push(request);
                Ok::<_, ()>(1)
            });
            asks.unwrap();
        }
        let [Request::Sound(sound::Request::Loudness { card: 2, to })] = asked[..] else { panic!("{asked:?}") };
        assert_eq!(u8::from(to), percent);
        two.views.hears(output(percent));
        waits(&mut two);
    }
}

/// The system is asked to end only once the sound for that is over, or late, and at once if nothing can play it. All
/// else that the menu asks for doesn't wait.
#[test]
fn a_restart_waits_for_its_sound() {
    let (mut views, (mut mouth, socket)) = (Views::default(), Mouth::new());
    views.have_menu();
    let (asks, asked) = channel();
    views.menu.as_mut().unwrap().asks = asked;
    let passes = |views: &mut Views| {
        let mut passed = Vec::new();
        let gives = |request| {
            passed.push(request);
            Ok::<_, ()>(1)
        };
        views.asks(gives).unwrap();
        passed
    };
    for power in [Power::Shutdown, Power::Reboot].map(Request::Power) {
        asks.send(power.clone()).unwrap();
        assert_eq!(passes(&mut views), [power]);
    }
    views.voice.speak_by(socket);
    for (power, hangs) in [(Power::Shutdown, false), (Power::Reboot, true)] {
        let others = [Request::Power(Power::Sleep), Request::Sound(sound::Request::Mute(true))];
        asks.send(Request::Power(power)).unwrap();
        others.iter().for_each(|other| asks.send(other.clone()).unwrap());
        assert_eq!(passes(&mut views), others);
        assert!(matches!(mouth.asked(), ToSpeaker::Sign { sign: speaker::Sign::Off, .. }));
        mouth.tells(mouth.id, Said::Begun);
        assert!(passes(&mut views).is_empty() && views.ends_by().is_some());
        if hangs {
            views.menu.as_mut().unwrap().ends.as_mut().unwrap().1 = Instant::now();
        } else {
            mouth.tells(mouth.id, Said::Spoken);
        }
        assert_eq!(passes(&mut views), [Request::Power(power)]);
        assert!(views.ends_by().is_none());
    }
}

/// A password that the user has shown is not to be heard either: the microphone stays closed as they pick its
/// field, and as the menu closes over it, either way.
#[test]
fn a_password_that_shows_is_not_spoken() {
    for by_key in [true, false] {
        let (mut two, _) = with_menu();
        let _ear = Ear::new(&two.views.voice, || ());
        has_radio(&two.views, false);
        two.views.typed(0, Typed::Menu);
        shows_menu(&mut two, true);
        settle(&mut two, wifi::Failure::NotHeard);
        for keys in [&[Key::Tab, Key::Enter][..], &[Key::Tab, Key::Tab, Key::Enter], &[Key::Tab, Key::Enter]] {
            two.keys(0, keys);
            settle(&mut two, wifi::Failure::NotHeard);
        }
        two.keys(0, &[Key::BackTab, Key::Select]);
        settle(&mut two, wifi::Failure::NotHeard);
        assert!(two.views.is_menu_alone() && two.views.marker(Instant::now()).is_none());
        if by_key {
            two.views.typed(0, Typed::Menu);
        } else {
            assert!(two.views.select_menu(None, None));
        }
        let since = Instant::now();
        two.until(|two, _| {
            assert!(two.views.marker(Instant::now()).is_none());
            since.elapsed() > 2 * HELD
        });
    }
}

/// Waits until the menu shows open, or closed, which is only the sign.
fn shows_menu(two: &mut Two, open: bool) {
    let is_under = |&([[_, top], _], _): &(Rect, f32)| top > CLEAR;
    two.until(|two, _| two.views.menu().unwrap().levels[0].surfaces.iter().any(is_under) == open);
    assert_eq!(two.views.open_menu().is_some(), open);
}

/// While the menu is open the keys are for it alone. Meta+S and Escape close it, and then they are for the panel
/// ahead, whichever the user typed in before, and go on in its field. It opens each time with the focus on its sign,
/// and that is the only one that shows.
#[test]
fn the_keys_are_for_the_menu_while_it_is_open() {
    let (mut two, _) = with_menu();
    two.keys(0, &[Key::Char('a')]);
    two.gets(0, "a", 0);
    let focuses =
        |two: &Two| [two.views.menu(), two.views.shown()[0].clone()].map(|shown| has_focus(&shown.unwrap()));
    let keys = [Key::Escape, Key::Enter].map(|key| Typed::Key { key, repeat: false });
    for close in keys.into_iter().chain([Typed::Menu]) {
        two.views.typed(0, Typed::Menu);
        shows_menu(&mut two, true);
        assert!(two.views.gaze(0, None));
        two.until(|two, _| focuses(two) == [true, false]);
        two.keys(0, &[Key::Char('b')]);
        two.views.typed(0, close);
        shows_menu(&mut two, false);
        assert!(two.views.gaze(0, None));
        two.until(|two, _| focuses(two) == [false, true]);
    }
    two.keys(1, &[Key::Char('c')]);
    two.gets(1, "c", 0);
    two.views.typed(1, Typed::Menu);
    shows_menu(&mut two, true);
    two.views.typed(1, Typed::Menu);
    two.keys(0, &[Key::Char('d')]);
    two.gets(0, "ad", 0);
}

/// Whether the focus shows on what is `shown`.
fn has_focus(shown: &Shown) -> bool {
    shown.levels[0].rising.iter().any(|(raised, _)| raised.most > raised.rest)
}

/// The menu's sign, while it is closed, has the focus only while the user looks at it.
#[test]
fn the_sign_has_the_focus_only_as_it_is_looked_at() {
    let (mut two, sign) = with_menu();
    for aim in [Some(sign), None] {
        two.views.gaze_menu(0, aim);
        two.until(|two, _| has_focus(&two.views.menu().unwrap()) == aim.is_some());
    }
}

/// A select on the sign opens the menu, and closes it; one beside it closes it too, and does nothing else. With it
/// closed one beside it is for what is there.
#[test]
fn a_select_beside_the_menu_closes_it() {
    let (mut two, sign) = with_menu();
    assert!(!two.views.select_menu(None, None));
    for close in [Some(sign), None] {
        assert!(two.views.select_menu(Some(sign), None));
        shows_menu(&mut two, true);
        assert!(two.views.select_menu(close, None));
        shows_menu(&mut two, false);
    }
    assert!(!two.views.select_menu(None, None));
}

/// An app whose main menu, if open, has a place for the shell's own, unless its other button was pressed there; if
/// it `forgets` that, only from the second press on.
#[derive(Default)]
struct Garden {
    presses: u32,
    forgets: bool,
}

impl App for Garden {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
        let page = view::column().child(panel::main_menu(view::button("Menu", ()), ()).unwrap());
        let has_place = if self.forgets { self.presses > 1 } else { self.presses % 3 == 1 };
        let page = if has_place { page.child(panel::system().unwrap()) } else { page };
        s4_rui::View::new(page.child(view::button("Find", ())))
    }

    fn update(&mut self, _menu: (), _cx: &mut Cx<()>) {
        self.presses += 1;
    }
}

/// While an app that may have a world shows the button of its main menu on the panel ahead, the menu's sign is not
/// there; and a press of the place in that opens the menu there, where it stays until it is closed. The sign is
/// back once the app hangs or ends; and another app's button changes nothing.
#[test]
fn the_menu_opens_from_its_place_in_an_app() {
    let has_sign = |views: &Views| views.menu().is_some();
    for have_world in [true, false] {
        let mut views = Views::default();
        views.have_menu();
        until(&views, &mut [], |_| has_sign(&views));
        let (shell, view) = pair(SocketType::SEQPACKET);
        views.connect("garden", shell, May { have_world, ..May::default() });
        let mut server = Server::new(view, Garden::default()).unwrap();
        until(&views, &mut [&mut server], |shown| says(shown, 0, "garden", None));
        assert_eq!(has_sign(&views), !have_world);
        if !have_world {
            continue;
        }
        for ahead in [1, 0] {
            views.gaze_menu(ahead, None);
            assert_eq!(has_sign(&views), ahead == 1, "it is there beside a panel without the button");
        }
        [Key::Tab, Key::Enter].into_iter().for_each(|key| views.key(0, key, false));
        let raised = |shown: &Frame| shown[0].as_ref().unwrap().levels[0].surfaces.len();
        let closed = raised(&views.shown());
        until(&views, &mut [&mut server], |shown| raised(shown) > closed);
        [Key::Tab, Key::Enter].into_iter().for_each(|key| views.key(0, key, false));
        let waits = Instant::now();
        while !has_sign(&views) {
            assert!(waits.elapsed() < Duration::from_secs(5), "it doesn't open");
            views.gaze_menu(0, None);
            thread::sleep(Duration::from_millis(1));
        }
        assert!(views.open_menu().is_some());
        let stand = views.menu.as_ref().unwrap().spot.stand;
        assert!(stand != Stand::of_menu(0, None), "it opens over its place");
        views.typed(0, Typed::Menu);
        let closes = Instant::now();
        loop {
            views.gaze_menu(0, None);
            let Some(shown) = views.menu() else { break };
            assert!(shown.levels[0].panel == stand, "it goes elsewhere as it closes");
            assert!(closes.elapsed() < Duration::from_secs(5), "it doesn't close");
            assert_eq!(server.turn().unwrap(), ControlFlow::Continue(()));
        }
        until(&views, &mut [&mut server], |_| closes.elapsed() > Duration::from_millis(100));
        // The app takes no more: once the user does something there, they have the sign again.
        let hangs = Instant::now();
        views.key(0, Key::BackTab, false);
        until(&views, &mut [], |_| has_sign(&views));
        assert!(hangs.elapsed() >= HANGS);
        until(&views, &mut [&mut server], |_| !has_sign(&views));
        views.app_ended("garden");
        assert!(has_sign(&views));
    }
}

/// An app whose main menu has tabs, the shell's own place among them: which one is open, if it is.
#[derive(Default)]
struct Shed(Option<bool>);

impl App for Shed {
    type Message = Option<bool>;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<Option<bool>> {
        let button = panel::main_menu(view::button("Shed", None), Some(false)).unwrap();
        let over = view::popover(button).on_dismiss(None);
        let over = self.0.into_iter().fold(over, |over, open| {
            let tab = |at: bool, name| panel::tab(view::text(name), name, open == at, Some(at));
            let tabs = [tab(false, "Beds"), tab(true, "Tools"), panel::system().unwrap().into()];
            // No wider than what is in it.
            over.content(panel::tabbed(view::text(if open { "A saw" } else { "Beans" }), tabs).unwrap())
        });
        let page = view::column().justify(MainAlign::End).child(stands(panel::Place::Bottom).unwrap());
        s4_rui::View::new(page.child(over).build())
    }

    fn update(&mut self, open: Option<bool>, _cx: &mut Cx<Option<bool>>) {
        self.0 = open;
    }
}

/// Where an app's main menu has tabs, the shell's own opens inside of it, in place of the page and at the same
/// depth, whatever another app has open. A select on its tab does nothing then. An Escape there leads back to the
/// page, and a select beside it is for the app too. It has a card of its own once the app has no more room for it.
#[test]
fn the_menu_opens_inside_of_an_apps() {
    let mut views = Views::default();
    views.have_menu();
    let [mut other, mut server] = ["barn", "shed"].map(|name| {
        let (shell, view) = pair(SocketType::SEQPACKET);
        views.connect(name, shell, May { have_world: true, ..May::default() });
        Server::new(view, Shed::default()).unwrap()
    });
    let has_menu = |shown: &Option<Shown>| shown.as_ref().is_some_and(|shown| shown.has_main_menu);
    until(&views, &mut [&mut other, &mut server], |shown| shown[..2].iter().all(has_menu));
    let servers = RefCell::new([other, server]);
    let wait = |views: &mut Views, done: &dyn Fn(&Views, &Shown) -> bool| {
        let since = Instant::now();
        loop {
            // As at each frame.
            views.gaze_menu(1, None);
            views.gaze(1, None);
            for server in servers.borrow_mut().iter_mut() {
                assert_eq!(server.turn().unwrap(), ControlFlow::Continue(()));
            }
            let [Some(other), Some(shown), ..] = views.shown() else { panic!("both show") };
            assert!(other.room.is_none(), "it is not for the menu of the other app");
            if done(views, &shown) {
                return shown;
            }
            assert!(since.elapsed() < Duration::from_secs(5), "it took too long");
            thread::sleep(Duration::from_millis(1));
        }
    };
    let is_over = |shown: &Shown| shown.levels.len() > 1;
    // That of the other app is open all the time.
    let gives = |views: &Views, panel: usize, key| {
        assert!(views.views[panel].as_ref().unwrap().inputs.give(Input::Key { key, faced: true, repeat: false }));
    };
    for (panel, key) in [(0, Key::Tab), (0, Key::Enter), (1, Key::Tab), (1, Key::Enter)] {
        gives(&views, panel, key);
    }
    let is_inside = |views: &Views| views.menu().is_some_and(|menu| menu.room.is_some());
    let opens = |views: &mut Views| {
        // Its place is the last tab, in the corner.
        let [right, bottom] = wait(views, &|_, shown| is_over(shown)).levels.last().unwrap().surfaces[0].0[1];
        views.select(1, [right - 40.0, bottom - 40.0].into(), None);
        let shown = wait(views, &|views, _| is_inside(views));
        let menu = views.menu().unwrap();
        assert!(menu.room == shown.room && menu.size() == shown.size());
        assert_eq!(menu.levels[0].panel, shown.levels[0].panel);
        let [(room, height), (over, its_height)] =
            [&menu, &shown].map(|shown| shown.levels.last().unwrap().surfaces[0]);
        assert!(height == its_height && (0..2).all(|n| over[0][n] < room[0][n] && room[1][n] < over[1][n]));
        // A select on its tab is for it, and does nothing; one on the tab above is for the app.
        let [right, bottom] = over[1];
        let [tab, above] = [40.0, 130.0].map(|up| [right - 40.0, bottom - up]);
        assert!(menu.is_on(tab) && !menu.is_on(above));
        assert!(views.select_menu(Some(tab.into()), None));
        wait(views, &|views, _| views.menu.as_ref().unwrap().view.shared.waiting.load(Ordering::Relaxed) == 0);
        assert!(views.open_menu().is_some() && is_inside(views));
        // The app's focus is on it, but doesn't show, as the keys are for the menu.
        wait(views, &|_, shown| shown.levels.last().unwrap().rising.is_empty());
    };
    let closes: [&dyn Fn(&mut Views); 2] =
        [&|views| views.key(1, Key::Escape, false), &|views| assert!(!views.select_menu(None, None))];
    for close in closes {
        opens(&mut views);
        close(&mut views);
        assert!(views.open_menu().is_none());
        let shown = wait(&mut views, &|views, shown| views.menu().is_none() && shown.room.is_none());
        assert!(is_over(&shown), "the page is back");
    }
    opens(&mut views);
    // Beside both, as the shell gives a press there.
    assert!(!views.select_menu(None, None) && views.closes(1));
    wait(&mut views, &|views, shown| views.menu().is_none() && !is_over(shown));
    [Key::Tab, Key::Enter].into_iter().for_each(|key| views.key(1, key, false));
    opens(&mut views);
    // The app closes its own.
    gives(&views, 1, Key::Escape);
    let shown = wait(&mut views, &|views, _| views.menu().is_some_and(|menu| menu.room.is_none()));
    assert!(!is_over(&shown) && views.open_menu().is_some());
}

/// As the battery is nearly empty the menu's sign shows over an app that has a place for it too, until it is on the
/// charger; the menu stays closed, and the keys are for the app.
#[test]
fn the_menus_sign_shows_over_an_app_as_the_battery_is_empty() {
    use qdos::battery::Event;
    let mut views = Views::default();
    views.have_menu();
    let (shell, view) = pair(SocketType::SEQPACKET);
    views.connect("garden", shell, May { have_world: true, ..May::default() });
    let mut server = Server::new(view, Garden::default()).unwrap();
    until(&views, &mut [&mut server], |shown| says(shown, 0, "garden", None));
    views.gaze_menu(0, None);
    let raised = |shown: &Frame| shown[0].as_ref().unwrap().levels[0].surfaces.len();
    let closed = raised(&views.shown());
    views.hears(Some(Event::Left { percent: 10, low: true }.into()));
    until(&views, &mut [&mut server], |_| views.menu.as_ref().unwrap().menu.system().needs_notice);
    assert!(views.menu().is_none(), "it is only low");
    views.hears(Some(Event::Empty.into()));
    until(&views, &mut [&mut server], |_| views.menu().is_some());
    assert!(views.open_menu().is_none());
    [Key::Tab, Key::Enter].into_iter().for_each(|key| views.key(0, key, false));
    until(&views, &mut [&mut server], |shown| raised(shown) > closed);
    assert!(views.menu().is_some_and(|shown| !shown.goes_back && !has_focus(&shown)));
    views.hears(Some(Event::OnCharger.into()));
    until(&views, &mut [&mut server], |_| views.menu().is_none());
}

/// The menu's sign is back once the button of an app's main menu was pressed and there is no place for the menu 2 s
/// later, until there is one.
#[test]
fn the_menus_sign_is_back_if_an_app_has_no_place_for_it() {
    let mut views = Views::default();
    views.have_menu();
    let (shell, view) = pair(SocketType::SEQPACKET);
    views.connect("garden", shell, May { have_world: true, ..May::default() });
    let mut server = Server::new(view, Garden { forgets: true, ..Garden::default() }).unwrap();
    until(&views, &mut [&mut server], |shown| says(shown, 0, "garden", None));
    views.gaze_menu(0, None);
    views.key(0, Key::Tab, false);
    let has_sign = |views: &Views| views.menu().is_some();
    let presses = Instant::now();
    views.key(0, Key::Enter, false);
    until(&views, &mut [&mut server], |_| has_sign(&views));
    assert!(presses.elapsed() >= HANGS);
    views.key(0, Key::Enter, false);
    until(&views, &mut [&mut server], |_| !has_sign(&views));
}

/// What an app shows in its main menu may take the place away again: the press that closes that main menu then
/// doesn't bring the sign back.
#[test]
fn the_menus_sign_stays_away_as_an_app_closes_its_own() {
    let mut views = Views::default();
    views.have_menu();
    let (shell, view) = pair(SocketType::SEQPACKET);
    views.connect("garden", shell, May { have_world: true, ..May::default() });
    let mut server = Server::new(view, Garden::default()).unwrap();
    until(&views, &mut [&mut server], |shown| says(shown, 0, "garden", None));
    views.gaze_menu(0, None);
    let raised = |shown: &Frame| shown[0].as_ref().unwrap().levels[0].surfaces.len();
    let closed = raised(&views.shown());
    let mut press = |to: &[Key], has_place: bool| {
        to.iter().chain([&Key::Enter]).for_each(|&key| views.key(0, key, false));
        until(&views, &mut [&mut server], |shown| (raised(shown) > closed) == has_place);
    };
    press(&[Key::Tab], true);
    press(&[Key::Tab, Key::Tab], false);
    // The keys start afresh, as the button pressed went with the place.
    press(&[Key::Tab], false);
    let closes = Instant::now();
    until(&views, &mut [&mut server], |_| {
        assert!(views.menu().is_none(), "the sign is back");
        closes.elapsed() > HANGS + Duration::from_millis(500)
    });
    // It was closed: the next press opens it.
    views.key(0, Key::Enter, false);
    until(&views, &mut [&mut server], |shown| raised(shown) > closed);
}

/// Only an app that may have a place for the menu has the dot on the button of its main menu.
#[test]
fn only_an_app_that_may_have_a_place_has_the_dot() {
    let [with, without] = [true, false].map(|has_system| {
        let mut steps = Steps::connected(Garden::default());
        steps.viewer.has_system = has_system;
        let system = Input::System(System { needs_notice: true, ..System::default() });
        steps.viewer.input(&mut steps.client, [system], Instant::now()).unwrap();
        steps.lay_out();
        let shown = steps.viewer.shown.unwrap();
        let [panel, ..] = shown.view.levels() else { panic!("it shows nothing") };
        panel.solid.len() + panel.ink.len()
    });
    assert!(with > without);
}

/// The menu goes with the panel ahead, open or not.
#[test]
fn the_menu_goes_with_the_panel_ahead() {
    let (mut two, _) = with_menu();
    let beside = |two: &Two| two.views.menu().unwrap().levels[0].panel;
    assert_eq!(beside(&two), Stand::of_menu(0, None));
    two.views.typed(0, Typed::Menu);
    two.views.gaze_menu(1, None);
    two.until(|two, _| beside(two) == Stand::of_menu(1, None));
    shows_menu(&mut two, true);
}

/// The menu has no part for a microphone that isn't there; and its sign says that it is muted. While it is open
/// Ctrl+Space mutes it, and no more.
#[test]
fn the_menu_says_that_the_microphone_is_muted() {
    let (mut two, _) = with_menu();
    let signs = |two: &Two| two.views.menu().unwrap().levels[0].ink.len();
    let one = signs(&two);
    let _ear = Ear::new(&two.views.voice, || ());
    for (muted, more) in [(true, true), (false, false)] {
        two.views.voice.mute(muted);
        two.views.gaze_menu(0, None);
        two.until(|two, _| (signs(two) > one) == more);
    }
    two.views.typed(0, Typed::Menu);
    for muted in [true, false] {
        two.views.typed(0, Typed::speak(false));
        assert_eq!(two.views.voice.is_muted(), muted);
    }
}

/// Has `views` tell their threads all there is to, and waits until `done` says so.
fn told(views: &mut Views, servers: &mut [&mut Server], done: impl FnMut(&Frame) -> bool) {
    while !views.gaze(0, None) {}
    until(views, servers, done);
}

/// An app has something to settle if its root says so, and a window is closed over any other.
#[test]
fn only_an_app_whose_root_says_so_is_asked_to_close() {
    let draft = Draft::default();
    for (app, waits) in [
        (Draft { inside: true, ..draft.clone() }, vec![]),
        (Draft { disabled: true, ..draft.clone() }, vec![]),
        (draft, vec![0]),
    ] {
        let mut views = Views::default();
        let mut server = connect(&mut views, "notes", app);
        let now = Instant::now();
        assert_eq!(views.close(0, now, |_| true), [], "a view that shows nothing yet asks for nothing");
        until(&views, &mut [&mut server], |shown| says(shown, 0, "notes", None));
        assert_eq!(views.close(0, now, |_| true), waits);
    }
}

/// The first close asks, the next warns, and then one with each warning ahead ends all; but one
/// too soon after another does nothing, and once the user goes on in an app it all begins anew.
#[test]
fn a_close_ends_no_app_before_it_was_warned_of() {
    let apps = [(); 2].map(|()| Draft::default());
    let mut views = Views::default();
    let mut servers = [0, 1].map(|n| connect(&mut views, ["notes", "peas"][n], apps[n].clone()));
    let mut both = |views: &mut Views, status| {
        told(views, &mut servers.each_mut(), |shown| {
            says(shown, 0, "notes", status) && says(shown, 1, "peas", status)
        });
    };
    both(&mut views, None);
    let mut now = Instant::now();
    for goes_on in [true, false] {
        for status in CLOSING {
            for _double_click in 0..2 {
                assert_eq!(views.close(0, now, |_| true), [0, 1]);
            }
            both(&mut views, Some(status));
            now += STANDS;
        }
        if goes_on {
            views.key(0, Key::Tab, false);
            both(&mut views, None);
        }
    }
    assert_eq!(views.close(0, now, |_| true), [1], "the second app's warning was not ahead yet");
    assert_eq!(views.close(1, now, |_| true), [0, 1], "a double click ends nothing");
    both(&mut views, CLOSING.last().copied());
    assert_eq!(views.close(1, now + STANDS, |_| true), []);
    assert_eq!(views.settled(now + STANDS, |_| true), None, "none is asked again as they end");
    // Twice in each of the two rounds.
    let asked = || apps.each_ref().map(|app| app.asked.load(Ordering::Relaxed)) == [4; 2];
    told(&mut views, &mut servers.each_mut(), |_| asked());
}

/// One that has something to settle only since the first close is warned of no sooner.
#[test]
fn a_later_app_is_warned_of_no_sooner() {
    let mut views = Views::default();
    let mut notes = connect(&mut views, "notes", Draft::default());
    told(&mut views, &mut [&mut notes], |shown| says(shown, 0, "notes", None));
    let mut now = Instant::now();
    assert_eq!(views.close(0, now, |_| true), [0]);
    let mut peas = connect(&mut views, "peas", Draft::default());
    told(&mut views, &mut [&mut notes, &mut peas], |shown| says(shown, 1, "peas", None));
    for status in CLOSING {
        now += STANDS;
        assert_eq!(views.close(0, now, |_| true), [0, 1]);
        told(&mut views, &mut [&mut notes, &mut peas], |shown| {
            says(shown, 0, "notes", Some(status)) && says(shown, 1, "peas", Some(status))
        });
    }
}

/// The window closes by itself once the apps that were asked have ended, though the user went on
/// in one; not while one still runs whose view is closed, nor before another is asked that has
/// something to settle since, nor long after.
#[test]
fn a_window_closes_once_the_apps_it_waited_for_have_ended() {
    let mut views = Views::default();
    let mut first = connect(&mut views, "notes", Draft::default());
    let mut peas = connect(&mut views, "peas", Draft { disabled: true, ..Draft::default() });
    told(&mut views, &mut [&mut first, &mut peas], |shown| {
        (0..2).all(|n| says(shown, n, ["notes", "peas"][n], None))
    });
    let now = Instant::now();
    assert_eq!(views.settled(now, |_| true), None, "the user hasn't closed the window");
    assert_eq!(views.close(0, now, |_| true), [0]);
    views.key(0, Key::Enter, false);
    drop(first);
    told(&mut views, &mut [&mut peas], |shown| says(shown, 0, "notes", Some("stopped")));
    assert_eq!(views.settled(now, |_| true), None, "an app whose view is closed may still save");
    let now = now + STANDS;
    assert_eq!(views.close(0, now, |_| true), [0], "its process still runs");
    told(&mut views, &mut [&mut peas], |shown| notes(shown, 0, "notes · closing"));

    let mut peas = connect(&mut views, "peas", Draft::default());
    told(&mut views, &mut [&mut peas], |shown| says(shown, 1, "peas", None));
    assert_eq!(views.settled(now, |app| app != "notes"), Some(vec![1]), "peas has something to settle since");
    told(&mut views, &mut [&mut peas], |shown| {
        notes(shown, 0, "notes · stopped") && says(shown, 1, "peas", Some("closing"))
    });
    assert_eq!(views.settled(now + WISH, |_| false), None, "the user no longer waits for it");
    assert_eq!(views.settled(now, |_| false), Some(vec![]), "all ended in time");
}

/// So it is in a window's views: with the pointer resting on a field, what is typed is in none.
#[test]
fn a_window_s_pointer_focuses_no_field() {
    let mut two = Two::of(Views::for_window(|| (), Board::default()), [|field| field; 2]);
    two.views.gaze(0, Some(two.field));
    let rested = Instant::now() + 3 * DWELL;
    two.until(|_, _| Instant::now() > rested);
    two.keys(0, &typing("a"));
    two.keys(0, &[Key::Tab]);
    two.keys(0, &typing("b"));
    two.gets(0, "b", 0);
}

/// A clipboard with a text in it.
#[derive(Default)]
struct Board(Mutex<String>);

impl Clipboard for Board {
    fn copy(&self, text: String) {
        *self.0.lock().unwrap() = text;
    }

    fn paste(&self) -> Option<String> {
        Some(self.0.lock().unwrap().clone())
    }
}

/// In a window what is typed is cut and copied, and pasted in another view, in order with the
/// keys around it; but not a password, which stays as it is.
#[test]
fn a_window_s_fields_share_a_clipboard() {
    let mut two = Two::of(Views::for_window(|| (), Board::default()), [|field| field, Field::password]);
    two.on_fields();
    two.keys(0, &typing("seed"));
    two.keys(0, &[Key::All, Key::Cut, Key::Char('x'), Key::Paste, Key::Char('y'), Key::Paste]);
    two.gets(0, "xseedyseed", 0);
    two.keys(0, &[Key::Escape]);
    two.keys(1, &[Key::Paste, Key::Char('s'), Key::All, Key::Copy, Key::Cut, Key::Right, Key::Paste]);
    two.gets(1, "seedsseed", 0);
}

/// A window, which looks again only as a view wakes it, sees that the keys are for none, and
/// that they are for a view again.
#[test]
fn a_window_that_waits_sees_that_the_keys_are_for_none() {
    let (wake, woken) = mpsc::channel();
    let wake = move || {
        let _ = wake.send(());
    };
    let mut two = Two::of(Views::for_window(wake, Board::default()), [|field| field; 2]);
    two.on_fields();
    two.keys(0, &typing("al"));
    two.taken();
    for (key, status) in [(Key::Tab, Some(LOST)), (Key::Escape, None)] {
        while woken.try_recv().is_ok() {}
        two.keys(1, &[key]);
        two.views.gaze(1, None);
        while !says(&two.views.shown(), 1, "b", status) {
            woken.recv_timeout(Duration::from_secs(10)).expect("it wakes");
            two.views.gaze(1, None);
        }
    }
}

/// The keys go to the view the user types in, wherever the head turns at once, from one of
/// its fields to another, until they submit it.
#[test]
fn what_is_typed_goes_to_one_view() {
    let mut two = Two::new();
    two.on_fields();
    two.keys(0, &typing("se"));
    two.keys(1, &typing("cret"));
    two.keys(1, &[Key::Enter]);
    two.gets(0, "secret", 1);
    two.keys(1, &[Key::Escape]);
    two.keys(1, &typing("b"));
    two.gets(1, "b", 0);
    // Where no view is.
    two.views.select(2, two.field, None);
    two.keys(0, &typing("s"));
    two.gets(0, "secrets", 1);
    two.keys(1, &[Key::BackTab]);
    two.keys(1, &typing("pass"));
    two.keys(1, &[Key::Enter]);
    two.gets(0, "pass", 2);
    two.gets(1, "b", 0);
}

/// The keys on the screen stay with the view they type in while the head is turned to
/// another, until a select there.
#[test]
fn the_keys_go_as_the_user_goes_to_another_view() {
    let mut two = Two::new();
    let count = |shown: &Frame| [0, 1].map(|panel| levels_on(shown, panel).unwrap().len());
    two.views.select(0, two.field, Some(Keymap::default()));
    two.until(|_, shown| count(shown) == [2, 1]);
    two.views.gaze(1, Some(two.field));
    two.taken();
    assert_eq!(count(&two.views.shown()), [2, 1]);
    two.views.select(1, two.field, Some(Keymap::default()));
    two.until(|_, shown| count(shown) == [1, 2]);
}

/// After Escape the keys go to the view ahead, however soon, and after Enter once its view
/// took that.
#[test]
fn a_key_that_ends_typing_gives_the_keys_back() {
    for (end, submitted) in [(Key::Escape, 0), (Key::Enter, 1)] {
        let mut two = Two::new();
        two.on_fields();
        two.keys(0, &[Key::Char('x'), end]);
        if end == Key::Enter {
            two.taken();
        }
        two.keys(1, &typing("pw"));
        two.gets(1, "pw", 0);
        two.gets(0, "x", submitted);
    }
}

/// In a textarea Enter begins a line, and the keys stay there, however soon and wherever
/// the head is, until Escape.
#[test]
fn a_new_line_ends_no_typing() {
    let mut two = Two::of(Views::default(), [Field::multiline; 2]);
    two.on_fields();
    two.keys(0, &[Key::Char('a')]);
    two.keys(1, &[Key::Enter, Key::Char('b'), Key::Enter, Key::Char('c'), Key::Escape]);
    two.keys(1, &typing("pw"));
    two.gets(1, "pw", 0);
    two.gets(0, "a\nb\nc", 0);
}

/// Two views on their fields, of these `kinds`, and what hears the user once they ask for it in the first.
fn spoken_in(kinds: [fn(Field<Got>) -> Field<Got>; 2]) -> (Two, Ear) {
    let mut two = Two::of(Views::for_window(|| (), Board::default()), kinds);
    two.on_fields();
    let ear = Ear::new(&two.views.voice, || ());
    two.views.speak(0, Language::ENGLISH);
    (two, ear)
}

/// The same, once the user was heard to say `words`, which show in the first.
fn heard_so_far(words: &str) -> (Two, Ear) {
    let (mut two, mut ear) = spoken_in([|field| field; 2]);
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: Language::ENGLISH, .. })));
    ear.hears(Heard::Level(90));
    ear.hears(Heard::Words(Line::new(words).unwrap()));
    // Their first letter, which is nowhere else.
    let [first, _] = panels::quads(words, 1.0, [0.0; 2], [0; 4]).next().unwrap().uv;
    two.until(|_, shown| levels_on(shown, 0).unwrap()[0].ink.iter().any(|vertex| vertex.uv == first));
    (two, ear)
}

/// The view of an app where the user speaks in the first field, and what hears them there.
struct Spoken {
    steps: Steps,
    ear: Ear,
    woken: mpsc::Receiver<()>,
}

impl Spoken {
    /// Once the microphone is open, and they said nothing.
    fn silent(app: impl App + Send) -> Spoken {
        let (steps, (wakes, woken)) = (Steps::new(app), mpsc::channel());
        let ear = Ear::new(&steps.viewer.voice, move || wakes.send(()).unwrap_or_default());
        let mut spoken = Spoken { steps, ear, woken };
        spoken.steps.keys(&[Key::Tab]);
        assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Listen { .. })));
        spoken.hears(Heard::Level(90));
        spoken
    }

    /// Once they were heard to say "Water the".
    fn so_far(app: impl App + Send) -> Spoken {
        let mut spoken = Spoken::silent(app);
        spoken.hears(Heard::Words(Line::new("Water the").unwrap()));
        spoken
    }

    /// Has the view take what was `heard`, and what the app says to that.
    fn hears(&mut self, heard: Heard) {
        self.ear.hears(heard);
        self.woken.recv_timeout(Duration::from_secs(10)).unwrap();
        self.steps.viewer.heard(Instant::now());
        self.steps.keys(&[]);
        self.steps.settle();
        self.steps.lay_out();
    }
}

/// What the user says goes where they began, though they look at another view by then, and mute it there.
/// The app gets each sentence at once, and nothing before; and it can be taken back.
#[test]
fn what_is_said_is_typed_where_it_began() {
    let (mut two, mut ear) = heard_so_far("Water the");
    while !two.views.gaze(1, None) {}
    two.views.speak(1, Language::ENGLISH);
    assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
    ear.hears(Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
    ear.hears(Heard::Ended(Ok(())));
    two.gets(0, "Water the peas.", 0);
    assert_eq!(two.apps[0].got().0.len(), 1);
    two.keys(1, &[Key::Undo]);
    two.gets(0, "", 0);
    two.gets(1, "", 0);
}

/// What the user says gets to an app whose view changes all the time.
#[test]
fn what_is_said_gets_to_an_app_that_changes_by_itself() {
    let app = Names { ticks: Some(0), ..Names::new(|text| text) };
    let mut views = Views::default();
    let mut server = connect(&mut views, "a", app.clone());
    let mut ear = Ear::new(&views.voice, || ());
    until(&views, &mut [&mut server], |shown| says(shown, 0, "a", None));
    views.key(0, Key::Tab, false);
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
    ear.hears(Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
    until(&views, &mut [&mut server], |_| app.got().0 == ["Water the peas."]);
}

/// Whatever else the user does in the field as they speak, what they saw of their words stays, unless that
/// was Escape, and the field listens on.
#[test]
fn what_shows_of_the_words_stays_as_the_user_goes_on() {
    let on = |does: fn(&mut Two), text, stays: bool| {
        let (mut two, mut ear) = heard_so_far("Water the");
        does(&mut two);
        assert_eq!(matches!(ear.asked(), Ok(ToVoice::Next { .. })), stays, "{text}");
        two.gets(0, text, 0);
        (two, ear)
    };
    let (mut two, ear) = on(|two| two.keys(0, &typing("m")), "Water them", true);
    ear.hears(Heard::Next);
    ear.hears(Heard::Sentence(Some(Line::new("now").unwrap())));
    two.gets(0, "Water them now", 0);
    on(|two| two.keys(0, &[Key::All, Key::Copy]), "Water the", true);
    on(|two| two.keys(0, &[Key::Copy]), "Water the", true);
    on(|two| two.keys(0, &[Key::Escape]), "", false);
}

/// A field listens as the user picks it, with a key or a press, and the one they leave no more; but
/// one that the app puts them in does not, nor any while it is muted.
#[test]
fn a_field_listens_as_the_user_picks_it() {
    let mut two = Two::of(Views::for_window(|| (), Board::default()), [|field| field; 2]);
    let mut ear = Ear::new(&two.views.voice, || ());
    two.keys(0, &[Key::Tab]);
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
    two.views.select(1, two.field, None);
    // The one that was left may say so first, or only see that the other took its place.
    while !matches!(ear.asked(), Ok(ToVoice::Listen { .. })) {}
    two.taken();
    two.keys(1, &[Key::Tab]);
    assert!(matches!(ear.asked(), Ok(ToVoice::Cancel { .. })));
    two.views.voice.mute(true);
    two.keys(1, &[Key::Tab]);
    two.taken();
    let mut steps = Steps::new(Names { asks: true, ..Names::new(|text| text) });
    let quiet = Ear::new(&steps.viewer.voice, || ());
    steps.settle();
    steps.lay_out();
    steps.viewer.input(&mut steps.client, [Input::Gaze(None)], Instant::now()).unwrap();
    assert_eq!(steps.viewer.kept.focus(), Some(steps.target(0).0));
    assert!(quiet.is_asked_nothing() && ear.is_asked_nothing());
}

/// A press that takes the user out of the field, or sends it, does so once all that they said by then is
/// in it, and what they type next goes where it leads.
#[test]
fn a_press_waits_for_the_last_words() {
    type Does = fn(&mut Steps);
    let presses: [(Does, &[&str], &[&str]); 4] = [
        (|steps| steps.keys(&[Key::Enter]), &[], &["Water the peas. Now."]),
        (|steps| steps.select(steps.target(1).1), &[], &["Water the peas. Now."]),
        (|steps| steps.keys(&[Key::Tab, Key::Tab, Key::Char('m')]), &["m"], &[]),
        (|steps| steps.viewer.input(&mut steps.client, [Input::StopTyping], Instant::now()).unwrap(), &[], &[]),
    ];
    for (does, then, submitted) in presses {
        let names = Names::new(|text| text);
        let mut spoken = Spoken::so_far(names.clone());
        does(&mut spoken.steps);
        assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Finish { .. })));
        spoken.steps.settle();
        assert_eq!(names.got(), (vec![], vec![]));
        // Two are still to come if the last was being written as the user spoke on.
        for text in ["Water the peas.", "Now."] {
            assert_eq!(names.got().1, [""; 0]);
            spoken.hears(Heard::Sentence(Some(Line::new(text).unwrap())));
        }
        spoken.hears(Heard::Ended(Ok(())));
        let (typed, sent) = names.got();
        assert_eq!(typed, [&["Water the peas.", "Water the peas. Now."], then].concat());
        assert_eq!(sent, submitted);
    }
}

/// Once the user sent the field, with nothing said either, or left it, with Escape or for one on another
/// panel, no microphone opens there.
#[test]
fn a_field_that_was_sent_listens_no_more() {
    let names = Names::new(|text| text);
    let mut spoken = Spoken::silent(names.clone());
    spoken.steps.keys(&[Key::Enter]);
    assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Finish { .. })));
    spoken.hears(Heard::Ended(Ok(())));
    assert_eq!(names.got().1, [""]);
    assert!(spoken.ear.is_asked_nothing());

    type Leaves = fn(&mut Steps);
    let leaves: [(Leaves, bool); 3] =
        [(|_| (), true), (|steps| steps.keys(&[Key::Escape]), false), (|steps| steps.viewer.voice.pick(1), false)];
    for (leaves, listens) in leaves {
        let mut steps = Steps::new(names.clone());
        let ear = Ear::new(&steps.viewer.voice, || ());
        steps.viewer.voice.seen(false);
        steps.keys(&[Key::Tab]);
        leaves(&mut steps);
        steps.viewer.voice.seen(true);
        steps.viewer.input(&mut steps.client, [Input::Seen(true)], Instant::now()).unwrap();
        assert_eq!(!ear.is_asked_nothing(), listens);
    }
}

/// A key that the field took as the user looked elsewhere does what it is for, though they said nothing.
#[test]
fn a_press_that_waits_is_for_the_field_wherever_they_look() {
    let mut spoken = Spoken::silent(Names::new(|text| text));
    let Spoken { steps, ear, .. } = &mut spoken;
    let tab = Input::Key { key: Key::Tab, faced: false, repeat: false };
    steps.viewer.input(&mut steps.client, [tab], Instant::now()).unwrap();
    assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
    spoken.hears(Heard::Ended(Ok(())));
    assert_eq!(spoken.steps.viewer.kept.focus(), Some(spoken.steps.target(1).0));
}

/// As those that waited do what they are for, no microphone opens in a field on their way: one that is sent
/// by them, or that more came after than can wait. Only where they end does the field listen, and what is
/// typed goes there meanwhile, wherever the user looks.
#[test]
fn presses_that_waited_open_no_microphone_on_their_way() {
    let too_many = [&[Key::BackTab][..], &[Key::Char('m'); 2 * HOLDS_MOST]].concat();
    for (keys, listens, typed) in [
        (&[Key::BackTab, Key::Enter][..], false, None),
        (&too_many, false, Some("m".repeat(HOLDS_MOST - 1))),
        (&[Key::BackTab, Key::Char('m')], true, Some("m".into())),
    ] {
        let names = Names::new(|text| text);
        let mut spoken = Spoken::silent(names.clone());
        let Steps { viewer, client, .. } = &mut spoken.steps;
        let keys = keys.iter().map(|&key| Input::Key { key, faced: false, repeat: false });
        viewer.input(client, keys, Instant::now()).unwrap();
        assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Finish { .. })));
        spoken.hears(Heard::Ended(Ok(())));
        assert_eq!(!spoken.ear.is_asked_nothing(), listens);
        for _ in 0..HOLDS_MOST {
            spoken.steps.settle();
            spoken.steps.lay_out();
        }
        assert_eq!(names.got().0.last(), typed.as_ref());
    }
}

/// While a select waits the user looks on, and what they look at then stays so.
#[test]
fn a_select_that_waited_takes_no_gaze_back() {
    let mut spoken = Spoken::so_far(Names::new(|text| text));
    let [last, button] = [2, 1].map(|n| spoken.steps.target(n));
    spoken.steps.select(button.1);
    spoken.steps.gaze(Some(last.1), Instant::now());
    spoken.hears(Heard::Ended(Ok(())));
    let viewer = &spoken.steps.viewer;
    assert_eq!((viewer.kept.focus(), viewer.gazed(), viewer.dwell), (Some(button.0), Some(last.0), None));
}

/// It waits only so long for them, and then takes those that show; and Escape drops both.
#[test]
fn a_press_waits_for_the_last_words_only_so_long() {
    let names = Names::new(|text| text);
    let mut spoken = Spoken::so_far(names.clone());
    let now = Instant::now();
    let enter = |spoken: &mut Spoken, late| {
        let Steps { viewer, client, .. } = &mut spoken.steps;
        viewer
            .input(client, [faced(Key::Enter)].into_iter().filter(|_| late == Duration::ZERO), now + late)
            .unwrap();
        viewer.report(client).unwrap();
        spoken.steps.settle();
    };
    enter(&mut spoken, Duration::ZERO);
    enter(&mut spoken, HOLDS / 2);
    assert_eq!(names.got().1, [""; 0]);
    enter(&mut spoken, HOLDS);
    assert_eq!(names.got().1, ["Water the"]);

    let names = Names::new(|text| text);
    let mut spoken = Spoken::so_far(names.clone());
    spoken.steps.keys(&[Key::Enter, Key::Escape]);
    assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Finish { .. })));
    assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Cancel { .. })));
    spoken.hears(Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
    assert_eq!(names.got(), (vec![], vec![]));
}

/// A press beside everything leaves the field as it is, which listens on.
#[test]
fn a_press_beside_everything_waits_for_nothing() {
    let mut spoken = Spoken::so_far(Names::new(|text| text));
    let below = [1, spoken.steps.viewer.size.pixel_height as u16 - 1];
    assert_eq!(spoken.steps.viewer.aimed(gaze_at(below)), Aimed::View(None));
    spoken.steps.select(below);
    assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Next { .. })));
}

/// Nor does one that clears the search that they speak in, which hears them on. What they had said goes too, though
/// some of it, or all, is still to come. Undo brings back what showed.
#[test]
fn a_search_is_cleared_of_what_was_said() {
    for (begins, showed) in [(Spoken::so_far as fn(Asked) -> Spoken, "Peas Water the"), (Spoken::silent, "Peas")] {
        for (next, then) in [(false, showed), (true, "Beans")] {
            let mut spoken = begins(Asked { text: Arc::new(Mutex::new("Peas".into())), field: Field::search });
            let said = |text| Heard::Sentence(Some(Line::new(text).unwrap()));
            spoken.steps.press(0);
            spoken.steps.press(1);
            assert!(spoken.steps.written().text.is_empty() && spoken.steps.viewer.kept.listens());
            assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Next { .. })));
            spoken.hears(said("Water the peas."));
            assert_eq!(spoken.steps.written().text, "");
            if next {
                // One that they pressed the field, and one that they cleared it.
                spoken.hears(Heard::Next);
                spoken.hears(Heard::Next);
                spoken.hears(said("Beans"));
            } else {
                spoken.steps.tap(&["Undo"]);
            }
            assert_eq!(spoken.steps.written().text, then);
        }
    }
}

/// So it is if they did something else before, and spoke on: each sentence up to the × goes.
#[test]
fn a_search_is_cleared_of_all_that_was_said() {
    let said = |text| Heard::Sentence(Some(Line::new(text).unwrap()));
    for clears in [1, 2] {
        let mut spoken = Spoken::so_far(Asked { text: Arc::new(Mutex::new("Peas".into())), field: Field::search });
        spoken.steps.press(0);
        for _ in 0..clears {
            spoken.hears(Heard::Words(Line::new("and dill").unwrap()));
            spoken.steps.press(1);
        }
        spoken.hears(said("Water the peas."));
        for _ in 0..clears {
            spoken.hears(Heard::Next);
            spoken.hears(said("and dill"));
            assert_eq!(spoken.steps.written().text, "");
        }
        spoken.hears(Heard::Next);
        spoken.hears(said("Beans"));
        assert_eq!(spoken.steps.written().text, "Beans");
    }
}

/// A search that hears the user is heard on once they cleared it, though they had said nothing there yet, and has Undo.
#[test]
fn a_search_that_listens_is_cleared_and_listens() {
    let mut spoken = Spoken::silent(Asked { text: Arc::new(Mutex::new("Peas".into())), field: Field::search });
    assert!(!spoken.steps.viewer.kept.typing());
    spoken.steps.press(1);
    assert!(spoken.steps.written().text.is_empty() && spoken.steps.viewer.speaks.is_some());
    spoken.steps.tap(&["Undo"]);
    assert!(spoken.steps.written().text == "Peas" && spoken.steps.viewer.kept.listens());
}

/// Only so many keys wait behind it: the others do nothing. Nor do those after them until Escape, unless
/// all that was lost was of a key held, or the user went elsewhere since and is back.
#[test]
fn so_many_keys_wait_for_the_last_words() {
    // The app takes nothing in the last field: the next text is in an empty one.
    let gets = |spoken: &mut Spoken, names: &Names, keys: &[Key], text: &str| {
        spoken.steps.keys(keys);
        // The app gets them a few at a time.
        for _ in 0..HOLDS_MOST {
            spoken.steps.settle();
            spoken.steps.lay_out();
        }
        assert_eq!(names.got().0.last().unwrap(), text);
    };
    let all = "m".repeat(HOLDS_MOST - 2);
    for (repeat, leaves, next) in [(false, false, all.as_str()), (true, false, "s"), (false, true, "s")] {
        let names = Names::new(|text| text);
        let mut spoken = Spoken::so_far(names.clone());
        spoken.steps.keys(&[Key::Tab, Key::Tab]);
        let keys = [Input::Key { key: Key::Char('m'), faced: true, repeat }; 2 * HOLDS_MOST];
        let keys = keys.into_iter().chain(leaves.then_some(Input::StopTyping));
        spoken.steps.viewer.input(&mut spoken.steps.client, keys, Instant::now()).unwrap();
        spoken.hears(Heard::Ended(Ok(())));
        gets(&mut spoken, &names, &[], &all);
        gets(&mut spoken, &names, &typing("s"), next);
        gets(&mut spoken, &names, &[Key::Escape, Key::Char('t')], "t");
    }
}

/// If something else is there by the time that the last words are, the press that waited for them does
/// nothing; nor does it if the field asks for something else by then. What the user types or says next is
/// for none then, as it could go in the wrong field, until Escape.
#[test]
fn a_press_that_waited_is_for_nothing_else() {
    /// A form where a button comes in the place of the other once there is a text.
    #[derive(Clone, Default)]
    struct Notes(Arc<Mutex<(String, Vec<&'static str>)>>);

    #[derive(Clone)]
    enum Note {
        Typed(String),
        Pressed(&'static str),
    }

    impl App for Notes {
        type Message = Note;

        fn view(&self, _: &ViewContext) -> s4_rui::View<Note> {
            let note = self.0.lock().unwrap().0.clone();
            let button = |name| view::button(name, Note::Pressed(name)).with_id(Id::root(name));
            let clear = (!note.is_empty()).then(|| button("Clear"));
            let field = view::field(note, Note::Typed).with_id(Id::root("note"));
            let column = clear.into_iter().fold(view::column().child(field), |column, clear| column.child(clear));
            s4_rui::View::new(column.child(button("Send")))
        }

        fn update(&mut self, note: Note, _: &mut Cx<Note>) {
            let (text, pressed) = &mut *self.0.lock().unwrap();
            match note {
                Note::Typed(typed) => *text = typed,
                Note::Pressed(name) => pressed.push(name),
            }
        }
    }

    let notes = Notes::default();
    let mut spoken = Spoken::so_far(notes.clone());
    spoken.steps.select(spoken.steps.target(1).1);
    spoken.hears(Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
    spoken.hears(Heard::Ended(Ok(())));
    let text = || notes.0.lock().unwrap().0.clone();
    spoken.steps.keys(&typing("m"));
    spoken.steps.settle();
    assert_eq!((text().as_str(), notes.0.lock().unwrap().1.len()), ("Water the peas.", 0));
    assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Finish { .. })));
    assert!(spoken.ear.is_asked_nothing());
    spoken.steps.keys(&[Key::Escape, Key::Char('m')]);
    spoken.steps.settle();
    assert_eq!(text(), "Water the peas.m");

    let names = Names { changes: true, ..Names::new(|_| String::new()) };
    let mut spoken = Spoken::so_far(names.clone());
    spoken.steps.select(spoken.steps.target(1).1);
    spoken.hears(Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
    spoken.steps.keys(&typing("m"));
    spoken.steps.settle();
    assert_eq!(names.got(), (vec!["Water the peas.".into()], vec![]));
}

/// A field that asks for something else since the user picked it opens no microphone as the window is
/// back in front.
#[test]
fn a_field_put_in_the_place_of_another_does_not_listen() {
    for changes in [false, true] {
        let names = Names { changes, ..Names::new(|text| text) };
        let mut spoken = Spoken::so_far(names);
        spoken.steps.viewer.voice.seen(false);
        spoken.ear.hears(Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
        spoken.ear.hears(Heard::Ended(Ok(())));
        while spoken.steps.viewer.voice.marker(Instant::now()).is_some() {
            thread::yield_now();
        }
        // Both at once: it listens no more as the app answers.
        spoken.steps.viewer.heard(Instant::now());
        spoken.steps.keys(&[]);
        spoken.steps.settle();
        spoken.steps.lay_out();
        assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Finish { .. })));
        spoken.steps.viewer.voice.seen(true);
        let Steps { viewer, client, .. } = &mut spoken.steps;
        viewer.input(client, [Input::Seen(true)], Instant::now()).unwrap();
        assert_eq!(spoken.ear.is_asked_nothing(), changes);
    }
}

/// The views are told that the user sees the marker, or no more, only once: a shell says it at each turn.
#[test]
fn the_views_are_told_once_that_the_marker_is_seen() {
    let ((giver, inputs), mut views) = (inputs().unwrap(), Views::default());
    views.views[0] = Some(unserved(0, giver));
    for seen in [true, true, false, false, true, true] {
        views.marker_seen(seen);
    }
    assert_eq!(inputs.take().unwrap(), [Input::Seen(false), Input::Seen(true)]);
}

/// The last words go where they were said, though the user picked a field elsewhere by then, which listens
/// after that; or though the window is behind. If they had not muted it, the field listens again as they
/// come back to that.
#[test]
fn a_field_listens_again_as_the_window_is_in_front() {
    let (mut two, mut ear) = heard_so_far("Water the");
    let ends = |two: &mut Two, ear: &mut Ear| {
        assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
        ear.hears(Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
        ear.hears(Heard::Ended(Ok(())));
        two.gets(0, "Water the peas.", 0);
    };
    two.views.select(1, two.field, None);
    ends(&mut two, &mut ear);
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
    let (mut two, mut ear) = heard_so_far("Water the");
    two.views.marker_seen(false);
    ends(&mut two, &mut ear);
    two.views.marker_seen(true);
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
    two.views.speak(0, Language::ENGLISH);
    assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
    ear.hears(Heard::Ended(Ok(())));
    two.until(|two, _| two.views.marker(Instant::now()).is_none());
    two.views.marker_seen(false);
    two.views.marker_seen(true);
    // A key after that is taken after that.
    two.keys(0, &[Key::Copy]);
    two.taken();
    assert!(ear.is_asked_nothing());
}

/// Once the glasses were taken off, or the picture was gone for long, it doesn't, as somebody else may see the next, nor
/// do the keys go there: until a field is picked again. What was said by then is written, also if its text comes only
/// after that.
#[test]
fn a_field_is_forgotten_as_somebody_else_may_see_the_next_picture() {
    for at_once in [true, false] {
        let (mut two, mut ear) = heard_so_far("Water the");
        two.views.marker_seen(false);
        if at_once {
            two.views.forget();
        }
        assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
        ear.hears(Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
        ear.hears(Heard::Ended(Ok(())));
        two.gets(0, "Water the peas.", 0);
        if !at_once {
            two.views.forget();
        }
        // At once, as the view may be busy until the next picture shows.
        assert!(!two.views.voice.picked_on(0));
        two.until(|two, _| !two.views.views[0].as_ref().unwrap().shared.may_hold());
        two.views.marker_seen(true);
        two.keys(1, &typing("ok"));
        two.gets(1, "ok", 0);
        assert!(ear.is_asked_nothing());
        two.views.select(0, two.field, None);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
    }
}

/// So it is as the device goes to sleep, while the picture still shows: the microphone closes, and not only once the
/// picture is gone, and doesn't open again with the next.
#[test]
fn a_field_is_forgotten_as_the_device_goes_to_sleep() {
    let (mut two, mut ear) = heard_so_far("Water the");
    two.views.forget();
    assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
    two.views.marker_seen(false);
    ear.hears(Heard::Ended(Ok(())));
    two.until(|two, _| !two.views.views[0].as_ref().unwrap().shared.may_hold());
    two.views.marker_seen(true);
    two.keys(1, &typing("ok"));
    two.gets(1, "ok", 0);
    assert!(ear.is_asked_nothing());
}

/// If the process that hears ends as the user speaks, what was heard stays, once. Until it is
/// started again a dictation begins nowhere, and then it does.
#[test]
fn the_words_outlast_what_heard_them() {
    let (mut two, ear) = heard_so_far("Water the");
    let says = |two: &Two, why| assert_eq!(two.views.marker(Instant::now()), Some(Marker::Says(why)));
    drop(ear);
    two.gets(0, "Water the", 0);
    says(&two, Why::BrokeOff);
    two.views.speak(0, Language::ENGLISH);
    two.taken();
    says(&two, Why::Muted);
    let mut ear = Ear::new(&two.views.voice, || ());
    two.views.speak(0, Language::ENGLISH);
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
    two.keys(0, &typing("m"));
    two.gets(0, "Water them", 0);
}

/// The process that hears may end and be started again: no microphone opens until the user picks a field
/// anew. Not where they spoke, nor on another panel, where they went before the last text was in, nor where
/// they come back to as the window is in front again.
#[test]
fn no_field_listens_to_the_next_process_by_itself() {
    type Leaves = fn(&mut Two, &mut Ear);
    let leaves: [(Leaves, usize); 3] = [
        (|_, _| (), 0),
        (
            |two, ear| {
                two.views.select(1, two.field, None);
                assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
                two.taken();
            },
            1,
        ),
        (
            |two, ear| {
                two.views.marker_seen(false);
                assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
                ear.hears(Heard::Sentence(Some(Line::new("Water the").unwrap())));
                ear.hears(Heard::Ended(Ok(())));
                two.gets(0, "Water the", 0);
            },
            0,
        ),
    ];
    for (leaves, panel) in leaves {
        let (mut two, mut ear) = heard_so_far("Water the");
        leaves(&mut two, &mut ear);
        drop(ear);
        two.until(|two, _| !two.views.voice.can_hear());
        let mut ear = Ear::new(&two.views.voice, || ());
        two.views.marker_seen(true);
        two.keys(panel, &[Key::Copy]);
        two.taken();
        assert!(ear.is_asked_nothing());
        two.views.select(panel, two.field, None);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
    }
}

/// What the user muted stays so for the next process that hears, also if they did as none was there: no field
/// that they pick listens until they ask for it.
#[test]
fn a_mute_holds_for_the_next_process() {
    for hears in [true, false] {
        let (mut two, mut ear) = heard_so_far("Water the");
        if hears {
            two.views.speak(0, Language::ENGLISH);
            assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
        }
        drop(ear);
        two.until(|two, _| !two.views.voice.can_hear());
        if !hears {
            two.views.speak(0, Language::ENGLISH);
            two.until(|two, _| two.views.marker(Instant::now()) == Some(Marker::Says(Why::Muted)));
        }
        let mut ear = Ear::new(&two.views.voice, || ());
        for panel in [1, 0] {
            two.views.select(panel, two.field, None);
            two.taken();
        }
        assert!(ear.is_asked_nothing());
        two.views.speak(0, Language::ENGLISH);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
    }
}

/// The log says that the microphone opens as the user unmuted it, also if they did as the last text was still written.
#[test]
fn the_log_says_that_it_is_unmuted_as_it_writes() {
    let (mut two, mut ear) = heard_so_far("Water the");
    two.views.speak(0, Language::ENGLISH);
    assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
    ear.hears(Heard::Closed);
    two.until(|two, _| logged(&two.views.voice).len() == 2);
    two.views.speak(0, Language::ENGLISH);
    two.taken();
    ear.hears(Heard::Ended(Ok(())));
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
    two.until(|two, _| logged(&two.views.voice).len() == 3);
    assert_eq!(logged(&two.views.voice)[2], "Microphone: opens for panel 1, in EN: it is unmuted");
}

/// Where there is no model at all the marker says so, and nothing is asked again as the user types on,
/// until they pick a field anew.
#[test]
fn what_is_not_set_up_is_asked_once() {
    let mut spoken = Spoken::silent(Names::new(|text| text));
    spoken.hears(Heard::Ended(Err(Stopped::NotSetUp)));
    assert_eq!(spoken.steps.viewer.voice.marker(Instant::now()), Some(Marker::Says(Why::NoVoice)));
    spoken.steps.keys(&typing("Ada"));
    spoken.steps.settle();
    spoken.steps.lay_out();
    assert!(spoken.ear.is_asked_nothing());
    spoken.steps.viewer.speak(Language::ENGLISH, Instant::now());
    assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Listen { .. })));
    assert!(spoken.ear.is_asked_nothing());
}

/// A press while the last sentence is being written has the field listen again once its text is there, in
/// the language of that press, and the marker says so at once. The next press takes that back. While it has
/// yet to close the microphone, each press asks for that again.
#[test]
fn a_press_as_it_writes_is_for_what_is_said_next() {
    let names = Names::new(|text| text);
    let mut steps = Steps::new(names.clone());
    let (wakes, woken) = mpsc::channel();
    let mut ear = Ear::new(&steps.viewer.voice, move || wakes.send(()).unwrap_or_default());
    let press = |steps: &mut Steps, language| {
        let speak = Input::Speak { language, faced: true };
        steps.viewer.input(&mut steps.client, [speak], Instant::now()).unwrap();
    };
    let hears = |steps: &mut Steps, ear: &Ear, heard| {
        ear.hears(heard);
        woken.recv_timeout(Duration::from_secs(10)).unwrap();
        steps.viewer.heard(Instant::now());
        steps.viewer.report(&mut steps.client).unwrap();
    };
    let marker = |steps: &Steps| steps.viewer.voice.marker(Instant::now());
    steps.keys(&[Key::Tab]);
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: Language::ENGLISH, .. })));
    hears(&mut steps, &ear, Heard::Words(Line::new("Water").unwrap()));
    press(&mut steps, Language::ENGLISH);
    assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
    hears(&mut steps, &ear, Heard::Closed);
    assert_eq!(marker(&steps), Some(Marker::Writes { then: false }));
    press(&mut steps, Language::SPANISH);
    assert_eq!(marker(&steps), Some(Marker::Writes { then: true }));
    hears(&mut steps, &ear, Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
    hears(&mut steps, &ear, Heard::Ended(Ok(())));
    steps.settle();
    steps.lay_out();
    assert_eq!(names.got().0, ["Water the peas."]);
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: Language::SPANISH, .. })));
    assert_eq!(marker(&steps), Some(Marker::Opens));
    for _ in 0..3 {
        press(&mut steps, Language::SPANISH);
        assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
    }
    hears(&mut steps, &ear, Heard::Ended(Ok(())));
    assert_eq!((marker(&steps), steps.viewer.speaks.is_none()), (None, true));
    assert!(ear.is_asked_nothing());
}

/// Ctrl+Space mutes whatever is heard, as the marker says, or is about to be; muted, it has English heard.
/// With Shift it goes on in Spanish, and mutes only that.
#[test]
fn ctrl_space_mutes_any_language() {
    let speak = |two: &mut Two, shift| two.views.typed(0, Typed::speak(shift));
    for (shift, language) in [(false, Language::ENGLISH), (true, Language::SPANISH)] {
        for opens in [true, false] {
            let (mut two, mut ear) = heard_so_far("Water the");
            let shows =
                |two: &mut Two, marker| two.until(|two, _| two.views.marker(Instant::now()) == Some(marker));
            let closes = |ear: &mut Ear| {
                assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
                ear.hears(Heard::Closed);
            };
            speak(&mut two, false);
            closes(&mut ear);
            // Before it listens again, and after it was muted once more.
            for _ in 0..2 {
                shows(&mut two, Marker::Writes { then: false });
                speak(&mut two, shift);
                shows(&mut two, Marker::Writes { then: true });
                speak(&mut two, false);
            }
            shows(&mut two, Marker::Writes { then: false });
            speak(&mut two, shift);
            ear.hears(Heard::Ended(Ok(())));
            assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: heard, .. }) if heard == language));
            shows(&mut two, Marker::Opens);
            if !opens {
                ear.hears(Heard::Level(90));
                shows(&mut two, Marker::Listens { language, level: 80, hint: true });
            }
            speak(&mut two, false);
            closes(&mut ear);
            ear.hears(Heard::Ended(Ok(())));
            two.until(|two, _| two.views.marker(Instant::now()).is_none());
            speak(&mut two, false);
            assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: Language::ENGLISH, .. })));
            speak(&mut two, true);
            assert!(matches!(ear.asked(), Ok(ToVoice::Next { language: Language::SPANISH, .. })));
            speak(&mut two, true);
            closes(&mut ear);
        }
    }
}

/// If the field asks for something else as the user speaks in it, what they say goes nowhere, and the
/// marker says so; even if all of it is there before that field shows.
#[test]
fn nothing_is_said_in_a_field_that_changed() {
    let names = Names { changes: true, ..Names::new(|_| String::new()) };
    let mut steps = Steps::new(names.clone());
    let (wakes, woken) = mpsc::channel();
    let mut ear = Ear::new(&steps.viewer.voice, move || wakes.send(()).unwrap_or_default());
    // The app has yet to answer the letter, which changes the field.
    steps.keys(&[Key::Tab, Key::Char('A')]);
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
    assert!(matches!(ear.asked(), Ok(ToVoice::Next { .. })));
    steps.settle();
    ear.hears(Heard::Sentence(Some(Line::new("Ada").unwrap())));
    woken.recv_timeout(Duration::from_secs(10)).unwrap();
    steps.viewer.heard(Instant::now());
    steps.lay_out();
    assert!(matches!(ear.asked(), Ok(ToVoice::Cancel { .. })));
    ear.hears(Heard::Ended(Err(Stopped::Cancelled)));
    woken.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(steps.viewer.voice.marker(Instant::now()), Some(Marker::Says(Why::FieldChanged)));
    steps.viewer.heard(Instant::now());
    steps.settle();
    assert_eq!(names.got().0, ["A"]);
}

/// The app named `voice` hears, and has no panel.
#[test]
fn what_hears_has_no_panel() {
    let mut views = Views::default();
    let (shell, ear) = ShellEnd::pair().unwrap();
    views.connect("voice", rustix::io::dup(&shell).unwrap(), May::default());
    assert!(views.views.iter().all(Option::is_none));
    let _dictation = views.voice.listen(true, Instant::now()).unwrap();
    assert!(matches!(ear.try_recv(), Ok(Some(ToVoice::Listen { .. }))));
}

/// An app that greets as it starts, and says it again at each press of its button and whenever it was cut;
/// under a field.
#[derive(Clone, Default)]
struct Chatty(Arc<Mutex<Vec<speaker::Said>>>);

#[derive(Clone)]
enum Chat {
    Typed,
    Say,
    Said(speaker::Said),
}

impl App for Chatty {
    type Message = Chat;

    fn view(&self, _: &ViewContext) -> s4_conduit::s4_rui::View<Chat> {
        s4_conduit::s4_rui::View::new(view::column().button("say", Chat::Say).field("", |_| Chat::Typed))
    }

    fn start(&mut self, cx: &mut Cx<Chat>) {
        self.update(Chat::Say, cx);
    }

    fn update(&mut self, chat: Chat, cx: &mut Cx<Chat>) {
        match chat {
            Chat::Typed => return,
            Chat::Say => {}
            Chat::Said(said) => {
                self.0.lock().unwrap().push(said);
                if said != speaker::Said::Cut {
                    return;
                }
            }
        }
        cx.effect(s4_conduit::say("Good morning", speaker::Voice::Calm, Chat::Said).unwrap());
    }
}

/// An app greets once its view is before the user, with no press, and is told what came of it; and as they
/// pick a field, it is cut, and the field listens, though the app wants to go on.
#[test]
fn an_app_speaks_until_the_user_does() {
    use speaker::{
        Said::{Begun, Cut, Refused, Spoken},
        ToSpeaker,
    };
    let (mut views, (mut mouth, socket)) = (Views::for_window(|| (), Board::default()), Mouth::new());
    let mut ear = Ear::new(&views.voice, || ());
    views.connect(SPEAKER, socket, May::default());
    let (chatty, (shell, view)) = (Chatty::default(), pair(SocketType::SEQPACKET));
    views.connect("a", shell, May { speak: true, ..May::default() });
    let mut server = Server::new(view, chatty.clone()).unwrap();
    let app = thread::spawn(move || {
        while server.turn().is_ok() {
            let _ = poll(&mut [PollFd::new(&server, PollFlags::IN)], None);
        }
    });
    let told = |all: &[speaker::Said]| {
        let until = Instant::now() + Duration::from_secs(10);
        while *chatty.0.lock().unwrap() != all {
            assert!(Instant::now() < until, "{:?}", chatty.0.lock().unwrap());
            thread::yield_now();
        }
    };
    until(&views, &mut [], |shown| levels_on(shown, 0).is_some_and(|levels| levels[0].ink.len() > 100));
    views.faces(1);
    thread::sleep(READS * 2);
    assert!(mouth.is_asked_nothing());
    views.faces(0);
    let ToSpeaker::Say { what, .. } = mouth.asked() else { panic!("nothing is said") };
    assert_eq!((what.app.as_str(), what.voice), ("a", speaker::Voice::Calm));
    mouth.tells(mouth.id, Begun);
    told(&[Begun]);
    mouth.tells(mouth.id, Spoken);
    told(&[Begun, Spoken]);
    views.key(0, Key::Tab, false);
    views.key(0, Key::Enter, false);
    assert!(matches!(mouth.asked(), ToSpeaker::Say { .. }));
    // A press past the panel is one, too: this app says it again.
    views.press_behind();
    assert_eq!(mouth.asked(), ToSpeaker::Stop);
    mouth.tells(mouth.id, Cut);
    assert!(matches!(mouth.asked(), ToSpeaker::Say { .. }));
    views.key(0, Key::Tab, false);
    assert_eq!(mouth.asked(), ToSpeaker::Stop);
    // For the field to have tried a few times.
    thread::sleep(READS * 3);
    assert!(ear.is_asked_nothing());
    mouth.tells(mouth.id, Cut);
    assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
    told(&[Begun, Spoken, Cut, Cut, Refused]);
    assert!(mouth.is_asked_nothing());
    drop(views);
    app.join().unwrap();
}

/// Has a text kept as it starts, and then says it; and what it heard of both.
#[derive(Clone, Default)]
struct Greets(Arc<Mutex<Vec<Greeted>>>);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Greeted {
    Kept(speaker::Kept),
    Said(speaker::Said),
}

impl App for Greets {
    type Message = Greeted;

    fn view(&self, _: &ViewContext) -> s4_conduit::s4_rui::View<Greeted> {
        s4_conduit::s4_rui::View::new(view::text("Good morning"))
    }

    fn start(&mut self, cx: &mut Cx<Greeted>) {
        cx.effect(s4_conduit::keep_sound("Good morning", speaker::Voice::Calm, Greeted::Kept).unwrap());
    }

    fn update(&mut self, greeted: Greeted, cx: &mut Cx<Greeted>) {
        self.0.lock().unwrap().push(greeted);
        if greeted == Greeted::Kept(speaker::Kept::Yes) {
            cx.effect(s4_conduit::say("Good morning", speaker::Voice::Calm, Greeted::Said).unwrap());
        }
    }
}

/// An app's text is kept though the user has another before them, once there is what speaks; and none is as
/// that goes, or for an app that may not speak, which what speaks never hears of.
#[test]
fn an_app_has_a_text_kept_and_then_says_it() {
    use {
        Greeted::{Kept, Said},
        speaker::Kept::{No, Yes},
    };
    for (may, kept, heard) in [
        (true, Some(Yes), &[Kept(Yes), Said(speaker::Said::NotKept)][..]),
        (true, None, &[Kept(No)]),
        (false, None, &[Kept(No)]),
    ] {
        let (mut views, (mut mouth, socket)) = (Views::for_window(|| (), Board::default()), Mouth::new());
        let (greets, (shell, view)) = (Greets::default(), pair(SocketType::SEQPACKET));
        views.faces(1);
        views.connect("a", shell, May { speak: may, ..May::default() });
        let mut server = Server::new(view, greets.clone()).unwrap();
        let app = thread::spawn(move || {
            while server.turn().is_ok() {
                let _ = poll(&mut [PollFd::new(&server, PollFlags::IN)], None);
            }
        });
        until(&views, &mut [], |shown| levels_on(shown, 0).is_some());
        views.connect(SPEAKER, socket, May::default());
        if may {
            let asked = mouth.asked();
            let speaker::ToSpeaker::Keep { id, .. } = asked else { panic!("{asked:?}") };
            match kept {
                Some(kept) => mouth.keeps(id, kept),
                None => mouth = Mouth::new().0,
            }
        }
        if kept.is_some() {
            views.faces(0);
            assert!(matches!(mouth.asked(), speaker::ToSpeaker::Say { .. }));
            mouth.tells(mouth.id, speaker::Said::NotKept);
        }
        let until = Instant::now() + Duration::from_secs(5);
        while *greets.0.lock().unwrap() != heard {
            assert!(Instant::now() < until, "{:?}", greets.0.lock().unwrap());
            thread::yield_now();
        }
        assert!(!may || kept.is_none() || mouth.is_asked_nothing());
        drop(views);
        app.join().unwrap();
    }
}

/// The microphone is closed as the view goes that the user speaks in.
#[test]
fn a_view_that_ends_is_not_spoken_in() {
    let (mut two, mut ear) = heard_so_far("Water the");
    two.servers[0] = None;
    assert!(matches!(ear.asked(), Ok(ToVoice::Cancel { .. })));
}

/// Where the user can't speak the marker says so, the microphone stays closed, and the keys go on.
#[test]
fn a_user_who_can_not_speak_there_types_on() {
    let marker = |two: &mut Two, says| {
        two.taken();
        assert_eq!(two.views.marker(Instant::now()), Some(Marker::Says(says)));
    };
    let (mut two, ear) = spoken_in([Field::password, |field| field]);
    marker(&mut two, Why::Password);
    drop(ear);
    // With its end, the process is gone.
    until(&two.views, &mut [], |_| !two.views.voice.can_hear());
    two.keys(0, &[Key::Escape]);
    two.views.speak(1, Language::ENGLISH);
    marker(&mut two, Why::Muted);
    two.keys(1, &typing("peas"));
    two.gets(1, "peas", 0);
}

/// With nothing that hears, one Escape ends the typing, as if the user had not asked to speak.
#[test]
fn an_escape_is_not_for_a_dictation_that_did_not_begin() {
    let mut steps = Steps::new(Names::new(|text| text));
    steps.keys(&[Key::Tab, Key::Char('A')]);
    let speak = Input::Speak { language: Language::ENGLISH, faced: true };
    steps.viewer.input(&mut steps.client, [speak], Instant::now()).unwrap();
    assert!(steps.viewer.kept.typing());
    steps.keys(&[Key::Escape]);
    assert!(!steps.viewer.kept.typing());
}

/// A field takes as many words as it has room for, and listens no more then: the marker says why.
#[test]
fn a_full_field_says_so() {
    let (mut two, mut ear) = heard_so_far("Peas");
    // As long as a line may be, of which a field takes two.
    let peas = Line::new(&"Peas. ".repeat(340)).unwrap();
    for full in [false, false, true] {
        assert!(ear.is_asked_nothing());
        ear.hears(Heard::Sentence(Some(peas.clone())));
        let times = two.apps[0].got().0.len();
        two.until(|two, _| two.apps[0].got().0.len() > times);
        if full {
            assert!(matches!(ear.asked(), Ok(ToVoice::Cancel { .. })));
            ear.hears(Heard::Ended(Err(Stopped::Cancelled)));
            two.until(|two, _| two.views.marker(Instant::now()) == Some(Marker::Says(Why::Full)));
        }
    }
}

/// Whatever the user does, with no wait and the head turning, no key comes to a view that it
/// is not for, and each comes to the one it is, in order; but one typed elsewhere right after
/// an Enter that submits, here in capitals, may come to none, as each after it until Escape.
/// One view has a line, and the other a textarea; a press is at the end of the text in either, and none comes right after
/// another, as two would select a word.
#[test]
fn no_key_comes_to_a_view_it_is_not_for() {
    let kinds: [fn(Field<Got>) -> Field<Got>; 2] = [|field| field, Field::multiline];
    let ends = kinds.map(|kind| {
        let steps = Steps::new(Names { kind, ..Names::new(|text| text) });
        let [_, end] = steps.viewer.shown.as_ref().unwrap().view.targets()[0].1.unwrap();
        Aim::from(end.map(|end| end - 1.0))
    });
    let mut random = 7u32;
    for _ in 0..12 {
        let mut two = Two::of(Views::default(), kinds);
        two.on_fields();
        // Where the user types, and what they typed and submitted in each.
        let (mut on, mut texts, mut submitted) = (None, [const { String::new() }; 2], 0);
        let mut pressed = false;
        for c in ('a'..='z').cycle().take(60) {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let (ahead, does) = ((random >> 16) as usize % 2, (random >> 20) % 10);
            let to = on.unwrap_or(ahead);
            match does {
                0 if pressed => {}
                0 => {
                    two.views.select(ahead, ends[ahead], None);
                    on = Some(ahead);
                }
                1 => {
                    two.keys(ahead, &[Key::Escape]);
                    on = None;
                }
                2 if to == 0 => {
                    two.keys(ahead, &[Key::Enter]);
                    two.keys(1, &[Key::Char('C'), Key::Escape]);
                    submitted += 1;
                    on = None;
                }
                2 => {
                    two.keys(ahead, &[Key::Enter]);
                    texts[1].push('\n');
                    on = Some(1);
                }
                _ => {
                    two.keys(ahead, &[Key::Char(c)]);
                    texts[to].push(c);
                    on = Some(to);
                }
            }
            pressed = does == 0;
        }
        two.taken();
        two.gets(0, &texts[0], submitted);
        let text = |two: &Two| two.apps[1].got().0.last().map_or(String::new(), |text| text.replace('C', ""));
        two.until(|two, _| text(two) == texts[1]);
    }
}

/// After a select in another view the keys go there, however soon, and Enter too; and
/// stay there as the head turns back.
#[test]
fn a_select_takes_the_keys_at_once() {
    for (from, to) in [(0, 1), (1, 0)] {
        for ahead in [from, to] {
            let mut two = Two::new();
            two.on_fields();
            two.keys(from, &typing("x"));
            two.views.select(to, two.field, None);
            two.keys(ahead, &typing("secret"));
            two.keys(ahead, &[Key::Enter]);
            two.gets(to, "secret", 1);
            two.gets(from, "x", 0);
            two.until(|two, _| !two.views.views[from].as_ref().unwrap().shared.may_hold());
        }
    }
}

/// Gives `view` as many inputs as there is room for.
fn fill(view: &AppView) {
    while view.inputs.give(Input::Gaze(None)) {}
}

/// A view whose thread had no room for a select, there or elsewhere, or for a key, is told
/// later that the user stopped typing; but not once they are there again, by a select: where
/// that or a key was lost, another key is for none.
#[test]
fn a_view_left_is_told_once_there_is_room() {
    let at = gaze_at([0; 2]);
    // Where the head is, the key, or none for a select, and whether it is lost.
    let ways = [(1, None, false), (0, Some(Key::Escape), false), (0, None, true), (0, Some(Key::Tab), true)];
    for ((ahead, key, lost), back) in ways.into_iter().flat_map(|way| [(way, false), (way, true)]) {
        let ((giver, inputs), mut views) = (inputs().unwrap(), Views::default());
        let view = views.views[0].insert(unserved(0, giver));
        views.last = Some(view.shared.clone());
        fill(view);
        match key {
            Some(key) => views.key(ahead, key, false),
            None => views.select(ahead, at, None),
        }
        assert_eq!(views.lost, lost);
        while !inputs.take().unwrap().is_empty() {}
        if back {
            views.select(0, at, None);
        } else if views.lost {
            views.key(0, Key::Char('p'), false);
        }
        views.gaze(1, None);
        views.gaze(1, None);
        let given = inputs.take().unwrap();
        assert!(match given[..] {
            [Input::Select { aim, keymap: None, .. }] => back && aim == at,
            [Input::StopTyping] => !back,
            _ => false,
        });
    }
}

/// Two apps, each with a field that has the focus, whose views take what they are given only
/// when they are told to.
struct Stepped {
    views: Views,
    apps: [Names; 2],
    steps: [Steps; 2],
    inputs: [Inputs; 2],
}

impl Stepped {
    fn new() -> Stepped {
        let apps = [(); 2].map(|()| Names::new(|text| text));
        let steps = [0, 1].map(|n| {
            let mut steps = Steps::connected_on(n, apps[n].clone());
            steps.lay_out();
            steps
        });
        let mut views = Views::default();
        let inputs = [0, 1].map(|n| {
            let (giver, inputs) = inputs().unwrap();
            let shared = steps[n].viewer.shared.clone();
            views.views[n] = Some(AppView { shared, ..unserved(n, giver) });
            inputs
        });
        let mut two = Stepped { views, apps, steps, inputs };
        for n in [0, 1] {
            two.keys(n, &[Key::Tab]);
            two.take();
        }
        two
    }

    fn keys(&mut self, ahead: usize, keys: &[Key]) {
        keys.iter().for_each(|&key| self.views.key(ahead, key, false));
    }

    /// Leaves no room for a key to the first view, until it takes what it was given.
    fn fill(&self) {
        fill(self.views.views[0].as_ref().unwrap());
    }

    /// Has the views take all that they were given, and the apps what they send, with the
    /// head on none of them.
    fn take(&mut self) {
        self.face(2);
    }

    /// So with the head on the panel `ahead`.
    fn face(&mut self, ahead: usize) {
        // Told as at each frame, and again once there is room.
        for _ in 0..2 {
            self.views.gaze(ahead, None);
            for (steps, inputs) in self.steps.iter_mut().zip(&self.inputs) {
                while let given @ [_, ..] = &inputs.take().unwrap()[..] {
                    steps.viewer.input(&mut steps.client, given.iter().copied(), Instant::now()).unwrap();
                }
                steps.settle();
                steps.lay_out();
            }
        }
    }
}

/// Once a key is lost, a Tab or a letter, as one typed elsewhere before the view took the
/// Enter that ended typing, or one there was no room for, what follows comes to no view,
/// wherever the head is and whether the view took all by then: until a select, there or
/// anywhere, or an Escape, which does nothing else.
#[test]
fn what_follows_a_lost_key_is_for_none() {
    for way in 0..64 {
        // Whether there was no room for the key, whether the views take all before each of
        // what follows, whether the key is a Tab, whether the head turns back meanwhile, and
        // on which panel the select is, the last with no view, or none for an Escape.
        let [full, late, tab, back] = [0, 1, 2, 3].map(|bit| way >> bit & 1 == 1);
        let select = [None, Some(0), Some(1), Some(2)][way >> 4];
        let last = usize::from(back);
        let mut two = Stepped::new();
        two.keys(0, &[Key::Char('x')]);
        two.take();
        if full {
            two.fill();
        } else {
            two.keys(1, &[Key::Enter]);
        }
        two.keys(1, &[if tab { Key::Tab } else { Key::Char('s') }]);
        for ahead in [1 - last, last] {
            if late {
                two.take();
            }
            two.keys(ahead, &typing("pw"));
            two.views.key(ahead, Key::Down, true);
        }
        if let Some(on) = select {
            if full {
                two.take();
            }
            let at = two.steps[1].target(0).1;
            two.views.select(on, gaze_at(at), None);
        } else {
            two.keys(last, &[Key::Escape]);
            assert_eq!(two.inputs[1].take().unwrap(), []);
        }
        two.keys(1, &typing("ok"));
        two.take();
        two.keys(1, &[Key::Escape]);
        two.keys(0, &[Key::Char('y')]);
        two.take();
        let submitted = if full { vec![] } else { vec!["x"] };
        let texts: [&[&str]; 2] = match select {
            Some(0) => [&["x", "xo", "xok", "xoky"], &[]],
            _ => [&["x", "xy"], &["o", "ok"]],
        };
        let way = format!("full: {full}, late: {late}, tab: {tab}, back: {back}, select: {select:?}");
        assert_eq!(two.apps.each_ref().map(|app| app.got().0), texts, "{way}");
        assert_eq!(two.apps.map(|app| app.got().1), [submitted, vec![]], "{way}");
    }
}

/// So it is with a key typed while no picture shows, as a display is set up afresh: a Tab then doesn't have the rest of a
/// password go in the field before. The typing goes on if there was none, but a repeat or what is for the sound.
#[test]
fn a_key_typed_with_no_picture_is_lost() {
    let key = |key| Typed::Key { key, repeat: false };
    let some = [key(Key::Tab), key(Key::Escape), Typed::Menu, Typed::Speak(Language::ENGLISH)].map(Some);
    for lost in some.into_iter().chain([None]) {
        let mut two = Stepped::new();
        two.keys(0, &[Key::Char('x')]);
        two.take();
        two.views.typed_unseen(Typed::Key { key: Key::Down, repeat: true });
        two.views.typed_unseen(Typed::Sound(super::Turn::Mutes));
        assert!(!two.views.lost);
        lost.iter().for_each(|lost| two.views.typed_unseen(lost.clone()));
        two.keys(1, &typing("pw"));
        two.take();
        two.keys(1, &[Key::Escape]);
        two.keys(1, &typing("ok"));
        two.take();
        let texts: [&[&str]; 2] = [if lost.is_some() { &["x"] } else { &["x", "xp", "xpw"] }, &["o", "ok"]];
        assert_eq!(two.apps.each_ref().map(|app| app.got().0), texts, "{lost:?}");
    }
}

/// Also if the field was forgotten, as the glasses were taken off: who types on in the dark doesn't have the rest of a
/// password go to the view ahead. Without that, the next keys are for it.
#[test]
fn a_key_typed_after_the_field_is_forgotten_is_lost() {
    for types_on in [true, false] {
        let mut two = Stepped::new();
        two.keys(0, &[Key::Char('x')]);
        two.take();
        two.views.forget();
        two.take();
        if types_on {
            two.views.typed_unseen(Typed::Key { key: Key::Char('s'), repeat: false });
        }
        two.keys(1, &typing("pw"));
        two.take();
        let texts: [&[&str]; 2] = [&["x"], if types_on { &[] } else { &["p", "pw"] }];
        assert_eq!(two.apps.each_ref().map(|app| app.got().0), texts, "{types_on}");
    }
}

/// Nor does what the user was typing in the menu, which closes: until an Escape.
#[test]
fn the_keys_are_for_none_once_the_menu_is_forgotten() {
    let (mut two, _) = with_menu();
    two.views.typed(0, Typed::Menu);
    two.until(|two, _| two.views.menu.as_ref().is_some_and(super::Own::is_open));
    two.views.forget();
    two.until(|two, _| !two.views.menu.as_ref().is_some_and(super::Own::is_open));
    two.keys(0, &typing("pw"));
    two.keys(0, &[Key::Escape]);
    two.keys(0, &typing("ok"));
    two.gets(0, "ok", 0);
}

/// Also if they typed nothing yet in the field that they are in, as one that they came to by a Tab.
#[test]
fn a_key_typed_with_no_picture_is_lost_in_an_empty_field() {
    let mut two = Stepped::new();
    two.views.typed_unseen(Typed::Key { key: Key::Tab, repeat: false });
    two.keys(0, &typing("pw"));
    two.take();
    assert_eq!(two.apps.each_ref().map(|app| app.got().0.len()), [0; 2]);
}

/// Nor does that field listen again, which the user pressed a Tab to leave.
#[test]
fn a_field_left_with_no_picture_does_not_listen_again() {
    let (mut two, mut ear) = heard_so_far("Water the");
    two.views.marker_seen(false);
    assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
    ear.hears(Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
    ear.hears(Heard::Ended(Ok(())));
    two.gets(0, "Water the peas.", 0);
    two.views.typed_unseen(Typed::Key { key: Key::Tab, repeat: false });
    assert!(!two.views.voice.picked_on(0));
    two.views.marker_seen(true);
    two.keys(0, &typing("pw"));
    two.taken();
    assert!(ear.is_asked_nothing());
}

/// But who gave no view a key before, as at a start, or none since an Escape, loses nothing by it: the next keys are for
/// the view ahead.
#[test]
fn a_key_typed_with_no_picture_costs_nothing_if_none_came_before() {
    for before in [false, true] {
        let mut two = Stepped::new();
        two.views.last = None;
        if before {
            two.keys(0, &[Key::Char('x'), Key::Escape]);
            two.take();
        }
        two.views.typed_unseen(Typed::Key { key: Key::Enter, repeat: false });
        two.views.typed_unseen(Typed::Menu);
        two.keys(1, &typing("ok"));
        two.take();
        assert_eq!(two.apps[1].got().0, ["o", "ok"], "{before}");
    }
}

/// So it is with a key typed at a panel before its view is there, or once it ended.
#[test]
fn a_key_for_no_view_is_lost() {
    for ended in [false, true] {
        let mut views = Views::default();
        if ended {
            let mut server = connect(&mut views, "a", Names::new(|text| text));
            until(&views, &mut [&mut server], |shown| says(shown, 0, "a", None));
            drop(server);
            until(&views, &mut [], |shown| says(shown, 0, "a", Some("stopped")));
        }
        // Of a key held since before, it does not count.
        views.key(0, Key::Down, true);
        assert!(!views.lost);
        views.key(0, Key::Escape, false);
        assert!(!views.lost);
        views.key(0, Key::Char('x'), false);
        let app = Names::new(|text| text);
        let mut server = connect(&mut views, "a", app.clone());
        until(&views, &mut [&mut server], |shown| says(shown, 0, "a", None));
        for (text, end) in [("pw", Key::Escape), ("ok", Key::Enter)] {
            views.key(0, Key::Tab, false);
            typing(text).into_iter().chain([end]).for_each(|key| views.key(0, key, false));
        }
        until(&views, &mut [&mut server], |_| !app.got().1.is_empty());
        assert_eq!(app.got(), (vec!["o".into(), "ok".into()], vec!["ok".into()]));
    }
}

/// The repeat of a key held may be lost, as when the head turns from the view, and the keys go
/// on.
#[test]
fn the_loss_of_a_repeat_does_not_count() {
    use Key::{BackTab, Backspace, Char, Down, Tab};
    for key in [Down, Backspace, Tab, BackTab, Char(' ')] {
        for full in [false, true] {
            let mut two = Stepped::new();
            if full {
                two.keys(0, &[Char('x')]);
                two.take();
                two.fill();
            } else {
                two.keys(0, &[Down]);
            }
            two.views.key(1, key, true);
            two.take();
            two.keys(1, &typing("pw"));
            two.take();
            let texts: [&[&str]; 2] = if full { [&["x", "xp", "xpw"], &[]] } else { [&[], &["p", "pw"]] };
            assert_eq!(two.apps.map(|app| app.got().0), texts, "{key:?}, full: {full}");
        }
    }
}

/// After a key that ends typing in a view while the head is turned to another, what follows is
/// for neither, however late it is typed, until an Escape; but for the one ahead if that key was
/// Escape.
#[test]
fn a_key_that_ends_typing_elsewhere_gives_the_keys_to_none() {
    use Key::{BackTab, Enter, Escape, Tab};
    // From the last field Shift+Tab goes to a button, and Tab from the first.
    for (before, ends) in [(None, Tab), (Some(BackTab), BackTab), (None, Enter), (None, Escape)] {
        let mut two = Stepped::new();
        two.keys(0, before.as_slice());
        two.keys(0, &typing("al"));
        two.keys(1, &typing("ice"));
        two.keys(1, &[ends]);
        two.take();
        two.keys(1, &typing("secret"));
        two.take();
        let last = |app: &Names| app.got().0.last().cloned().unwrap_or_default();
        let given = if ends == Escape { "secret" } else { "" };
        assert_eq!(two.apps.each_ref().map(last), ["alice", given], "{ends:?}");
        two.keys(1, &[Escape]);
        two.keys(0, &typing("!"));
        two.take();
        // On the button now, or still in the field.
        let on = if matches!(ends, Tab | BackTab) { "alice" } else { "alice!" };
        assert_eq!(two.apps.each_ref().map(last), [on, given], "{ends:?}");
    }
}

/// The keys that come before an app's first layout are for none, and so is what follows,
/// though the app asks for the focus on a field, until Escape.
#[test]
fn keys_before_the_first_layout_are_for_none() {
    for meanwhile in [false, true] {
        let names = Names { asks: true, ..Names::new(|text| text) };
        let mut steps = Steps::connected(names.clone());
        let early = [&typing("al")[..], &[Key::Tab]].concat();
        if meanwhile {
            steps.type_meanwhile(&early);
        } else {
            steps.keys(&early);
        }
        steps.lay_out();
        steps.keys(&typing("secret"));
        steps.keys(&[Key::Escape]);
        steps.keys(&typing("ok"));
        steps.settle();
        assert_eq!(names.got().0, ["o", "ok"], "{meanwhile}");
    }
}

/// How the keys come to be for none: a Tab ends typing elsewhere, there is no room for a key,
/// or the app typed in has gone.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Loss {
    Ended,
    NoRoom,
    Gone,
}

/// While the keys are for none, and as soon as they are, the view the head is on says so,
/// wherever it turns, until Escape or a select. The loss of a repeat does not count.
#[test]
fn the_view_ahead_says_that_the_keys_are_for_none() {
    // With the head on each panel, whether each view says it.
    let says_so = |two: &mut Stepped| {
        [0, 1, 2].map(|ahead| {
            two.face(ahead);
            [0, 1].map(|panel| says(&two.views.shown(), panel, "app", Some(LOST)))
        })
    };
    for (loss, select) in
        [Loss::Ended, Loss::NoRoom, Loss::Gone].into_iter().flat_map(|loss| [(loss, false), (loss, true)])
    {
        let mut two = Stepped::new();
        two.keys(0, &typing("al"));
        two.take();
        if loss == Loss::Gone {
            two.views.views[0] = None;
        }
        for (key, repeat) in [(Key::Down, true), (Key::Tab, false)] {
            assert_eq!(says_so(&mut two), [[false; 2]; 3], "{loss:?}");
            if loss == Loss::NoRoom {
                two.fill();
            }
            two.views.key(1, key, repeat);
        }
        assert_eq!(says_so(&mut two), [[loss != Loss::Gone, false], [false, true], [false; 2]], "{loss:?}");
        if select {
            two.views.select(2, gaze_at([0; 2]), None);
        } else {
            two.keys(0, &[Key::Escape]);
        }
        assert_eq!(says_so(&mut two), [[false; 2]; 3], "{loss:?}");
        // Nor as the next key is given, before its view took it.
        two.keys(0, &[Key::Char('!')]);
        two.views.gaze(0, None);
        assert!(two.views.views[0].as_ref().is_none_or(|view| !view.says_lost), "{loss:?}");
    }
}

/// Once an app stops whose view said that the keys are for none, they are so until Escape: then
/// they are for the view ahead.
#[test]
fn after_an_escape_no_key_is_lost_for_an_app_that_stopped() {
    let mut two = Two::new();
    two.on_fields();
    two.keys(0, &typing("al"));
    two.keys(1, &[Key::Tab]);
    two.taken();
    two.servers[0] = None;
    two.until(|_, shown| says(shown, 0, "a", Some("stopped")));
    for (keys, status) in [(vec![], Some(LOST)), (vec![Key::Escape], None)] {
        two.keys(1, &keys);
        two.views.gaze(1, None);
        two.until(|_, shown| says(shown, 1, "b", status));
    }
    two.keys(1, &typing("ok"));
    two.gets(1, "ok", 0);
}

/// Only a view that shows says it, as only there Escape gives the next key to anything: not
/// one that has yet to show, nor one that stopped.
#[test]
fn a_view_that_does_not_show_says_nothing_of_the_keys() {
    let mut steps = Steps::connected(Demo::default());
    let shown = |steps: &Steps| {
        let mut shown = Frame::default();
        shown[0] = Some(lock(&steps.viewer.shared).shown.clone());
        shown
    };
    steps.viewer.input(&mut steps.client, [Input::SayLost(true)], Instant::now()).unwrap();
    assert!(notes(&shown(&steps), 0, "app is starting…"));
    steps.lay_out();
    assert!(says(&shown(&steps), 0, "app", Some(LOST)));
    steps.viewer.hand_over(true);
    assert!(says(&shown(&steps), 0, "app", Some("stopped")));
}

/// A view with no room to be told that it is to say so is told later, which is due until then.
#[test]
fn a_busy_view_is_told_later_that_the_keys_are_for_none() {
    let ((giver, inputs), mut views) = (inputs().unwrap(), Views::default());
    fill(views.views[0].insert(unserved(0, giver)));
    views.key(2, Key::Char('s'), false);
    assert!(!views.gaze(0, None));
    while !inputs.take().unwrap().is_empty() {}
    assert!(views.gaze(0, None));
    assert_eq!(inputs.take().unwrap(), [Input::SayLost(true)]);
}

/// A field for a PIN, which goes once anything is typed in it, and one for a name: the texts
/// typed in either.
#[derive(Clone, Default)]
struct Goes([Arc<Mutex<Vec<String>>>; 2]);

impl App for Goes {
    type Message = (usize, String);

    fn view(&self, _context: &ViewContext) -> s4_rui::View<(usize, String)> {
        let field = |id, n| view::field("", move |text| (n, text)).with_id(Id::root(id));
        let pin = self.0[0].lock().unwrap().is_empty().then(|| field("pin", 0));
        let page = pin.into_iter().fold(view::column(), |page, pin| page.child(pin));
        s4_rui::View::new(page.child(field("name", 1)))
    }

    fn update(&mut self, (n, text): (usize, String), _cx: &mut Cx<(usize, String)>) {
        self.0[n].lock().unwrap().push(text);
    }
}

/// Once the field typed in has gone, what is typed on is for none, whether it types or is a
/// Tab, and so is what follows, until Escape; which ends the typing at once if nothing was.
#[test]
fn a_key_for_a_field_that_has_gone_is_lost() {
    for on in [&[][..], &[Key::Char('2')], &[Key::Tab], &[Key::Enter]] {
        let app = Goes::default();
        let mut steps = Steps::new(app.clone());
        steps.keys(&[Key::Tab, Key::Char('1')]);
        steps.settle();
        steps.lay_out();
        let held = Input::Key { key: Key::Backspace, faced: true, repeat: true };
        steps.viewer.input(&mut steps.client, [held], Instant::now()).unwrap();
        assert!(!steps.viewer.lost && steps.viewer.kept.typing());
        steps.keys(on);
        assert!(!steps.viewer.kept.changed(), "it is drawn as it is");
        if !on.is_empty() {
            steps.keys(&[Key::Tab, Key::Char('3')]);
            assert!(steps.viewer.shared.lost.load(Ordering::Relaxed), "{on:?}");
        }
        steps.keys(&[Key::Escape, Key::Tab]);
        steps.keys(&typing("ok"));
        steps.settle();
        assert_eq!(app.0.map(|texts| texts.lock().unwrap().clone()), [vec!["1"], vec!["o", "ok"]], "{on:?}");
    }
}

/// A shell that waits is woken once the next keys are for none, and once they are for a view.
#[test]
fn a_view_whose_keys_are_lost_wakes_the_shell() {
    let mut steps = Steps::new(Names::new(|text| text));
    let woken = Arc::new(AtomicU64::new(0));
    let wakes = woken.clone();
    steps.viewer.wake = Some(Arc::new(move || {
        wakes.fetch_add(1, Ordering::Relaxed);
    }));
    for (key, times) in [(Key::Tab, 1), (Key::Char('p'), 1), (Key::Escape, 2)] {
        let lost = Input::Key { key, faced: false, repeat: false };
        steps.viewer.input(&mut steps.client, [lost], Instant::now()).unwrap();
        assert_eq!(woken.load(Ordering::Relaxed), times, "{key:?}");
    }
}

/// The Escape that ends that does only that: it dismisses no dialog, as the next one does.
#[test]
fn an_escape_after_a_lost_key_dismisses_nothing() {
    let mut steps = Steps::new(Asks::default());
    steps.keys(&[Key::Tab, Key::Enter]);
    steps.settle();
    steps.lay_out();
    let lost = Input::Key { key: Key::Tab, faced: false, repeat: false };
    steps.viewer.input(&mut steps.client, [lost], Instant::now()).unwrap();
    for levels in [2, 1] {
        steps.keys(&[Key::Escape]);
        steps.settle();
        steps.lay_out();
        assert_eq!(steps.viewer.shown.as_ref().unwrap().view.levels().len(), levels);
    }
}

/// Once the app typed in closed, or started again, the rest is for no app, what comes after
/// an Enter too, until Escape or a select.
#[test]
fn what_is_typed_for_an_app_that_has_gone_is_for_none() {
    for again in [false, true] {
        for select in [false, true] {
            let mut two = Two::new();
            two.on_fields();
            two.keys(0, &typing("se"));
            two.taken();
            two.servers[0] = None;
            two.until(|_, shown| says(shown, 0, "a", Some("stopped")));
            if again {
                two.servers[0] = Some(connect(&mut two.views, "a", two.apps[0].clone()));
                two.until(|_, shown| says(shown, 0, "a", None));
            }
            two.keys(1, &typing("cret"));
            two.keys(1, &[Key::Tab, Key::Enter, Key::Char('c')]);
            if select {
                two.views.select(1, two.field, None);
            } else {
                two.keys(1, &[Key::Escape]);
            }
            two.keys(1, &typing("b"));
            two.gets(1, "b", 0);
            assert!(!two.apps[0].got().0.concat().contains('c'));
        }
    }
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
    assert_eq!(steps.viewer.kept.focus(), Some(first));
    steps.keys(&[Key::Down; 39]);
    let last = Some(Target { part: Part::Item(39), ..first });
    assert_eq!(steps.viewer.kept.focus(), last);
    assert!(steps.viewer.gazed().is_some_and(|under| under != first), "scrolled under the gaze");
    steps.gaze(Some(at), start + 2 * DWELL);
    steps.dwell(start + 10 * DWELL);
    assert_eq!(steps.viewer.kept.focus(), last);
}

/// A wheel scrolls the list under the pointer, and leaves the focus: neither what the
/// pointer was about to have dwelt on takes it, nor what comes under it.
#[test]
fn a_wheel_scrolls_and_leaves_the_focus() {
    let mut steps = Steps::new(Rows);
    let ((first, at), start) = (steps.target(0), Instant::now());
    steps.gaze(Some(at), start);
    steps.viewer.input(&mut steps.client, [Input::Scroll(gaze_at(at).gaze, 200.0)], start + DWELL / 2).unwrap();
    assert!(steps.viewer.gazed().is_some_and(|under| under != first), "scrolled");
    steps.dwell(start + 10 * DWELL);
    assert_eq!(steps.viewer.kept.focus(), None);
}

/// A key that scrolls a list from under a gaze that is about to have dwelt is not undone
/// by that.
#[test]
fn a_key_that_scrolls_ends_a_dwell() {
    let mut steps = Steps::new(Rows);
    let ((_, at), start) = (steps.target(1), Instant::now());
    steps.gaze(Some(at), start);
    let row = |steps: &Steps| steps.viewer.gazed();
    let first = row(&steps);
    steps.keys(&[Key::PageDown]);
    steps.slides(0.0);
    let paged = row(&steps);
    assert_ne!(paged, first);
    steps.dwell(start + DWELL);
    assert_eq!((row(&steps), steps.viewer.kept.focus()), (paged, None));
}

/// A button that opens a dialog, which its × closes.
#[derive(Default)]
struct Asks(bool);

impl App for Asks {
    type Message = bool;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<bool> {
        let page = view::column().button("Clear", true);
        let ask = || view::dialog().header(view::text("Clear the bench?")).on_dismiss(false).build();
        s4_rui::View::new(if self.0 { page.child(ask()) } else { page })
    }

    fn update(&mut self, open: bool, _cx: &mut Cx<bool>) {
        self.0 = open;
    }
}

/// A dialog rises from the panel to its level as it opens, once, handed over no more for
/// it; Escape has the app close it, and the focus is back on what opened it.
#[test]
fn a_dialog_rises_and_is_dismissed() {
    let mut steps = Steps::new(Asks::default());
    steps.keys(&[Key::Tab, Key::Enter]);
    let clear = steps.viewer.kept.focus();
    steps.settle();
    steps.lay_out();
    let height = steps.viewer.shown.as_ref().unwrap().view.levels()[1].height;
    let rose = |steps: &Steps| lock(&steps.viewer.shared).shown.levels[1].rose;
    let first = rose(&steps);
    assert!(first.from == -height && first.since <= clock(ClockId::Monotonic), "{first:?}");
    // The gaze meets it where it is laid out.
    let (close, at) = steps.target(1);
    steps.viewer.aim = Some(gaze_at(at));
    assert_eq!(steps.viewer.gazed(), Some(close));
    steps.viewer.aim = None;
    steps.keys(&[Key::Tab]);
    steps.viewer.hand_over(false);
    assert!(rose(&steps) == first && steps.viewer.kept.focus() != clear);
    steps.keys(&[Key::Escape]);
    steps.settle();
    steps.lay_out();
    assert_eq!(steps.viewer.shown.as_ref().unwrap().view.levels().len(), 1);
    assert_eq!(steps.viewer.kept.focus(), clear);
}

/// A switch that is turned has its knob go over from where it was, however often the view
/// is handed over meanwhile; and turned back on its way, from where it is then.
#[test]
fn a_knob_goes_over() {
    let laid_out = |child: s4_rui::Node<()>| {
        let mut root = s4_rui::View::new(view::column().child(child)).into_protocol();
        root.children[0].id = 7;
        drawn(root)
    };
    let switch = |on| laid_out(view::switch("Heater", on, |_| ()));
    let (views, mut places) = ([switch(false), switch(true)], Vec::new());
    let left = |on: usize| views[on].levels()[0].moving[0].left;
    let mut went = |on: usize, now| {
        let mut levels = levels(0, "app", &views[on], None);
        places = go(&mut levels, views[on].levels(), &places, Duration::from_millis(now));
        levels[0].moving[0].1
    };
    let far = left(1) - left(0);
    assert!(far > 0.0 && went(0, 1000).from == 0.0);
    let there = went(1, 2000);
    assert_eq!(there, Went { from: -far, since: Duration::from_millis(2000) });
    assert_eq!(went(1, 2050), there);
    let back = went(0, 2050);
    assert!(0.0 < back.from && back.from < far, "{back:?}");
    assert_eq!(went(1, 9000).from, -far);

    // It doesn't come from where a level of the same node was.
    let dialog = laid_out(view::dialog().header(view::text("Heater")).on_dismiss(()).build());
    let places = go(&mut levels(0, "app", &dialog, None), dialog.levels(), &[], Duration::ZERO);
    let mut levels = levels(0, "app", &views[0], None);
    go(&mut levels, views[0].levels(), &places, Duration::from_secs(1));
    assert_eq!(levels[0].moving[0].1.from, 0.0);
}

/// What is chosen goes over within its box, however wide it is by then and whichever row
/// it comes from, and also if the box is narrower in another drawing.
#[test]
fn what_goes_over_stays_in_its_box() {
    let laid_out = |child| drawn(s4_rui::View::<()>::new(view::column().child(child)).into_protocol());
    let tabs = |on, _| {
        let labels = vec!["Conversations and threads", "Files", "Info"];
        let tabs = view::tabs(labels, on, view::text("Seeds"), |_| ()).build();
        laid_out(view::dialog().body(tabs).build())
    };
    let segmented = |on, wide| {
        let options = ["A rather long name"; 5];
        laid_out(view::segmented(options, on, |_| ()).width_units(wide))
    };
    // From the least to the greatest of the pixels across, of what has one of `roles`.
    let across = |levels: &[Level], now, roles: &[Role]| {
        let mut shown: [Option<Shown>; PANELS] = Default::default();
        shown[0] = Some(Shown { levels: levels.into(), ..Shown::default() });
        let scene = Scene::new(now, Quat::IDENTITY, 1.0, None, &shown);
        let colors: Vec<_> = roles.iter().map(|role| role.color()).collect();
        let vertices = scene.runs().into_iter().flat_map(|run| run.parts.concat());
        let at = vertices.filter(|vertex| colors.contains(&vertex.color)).map(|vertex| on(0, vertex.at)[0]);
        at.fold([f32::MAX, f32::MIN], |[least, most], x| [least.min(x), most.max(x)])
    };
    let goes_over = |view: &dyn Fn(u32, f64) -> View, drawn: [(u32, f64); 3]| {
        let (mut places, mut last) = (Vec::new(), Vec::new());
        for (late, (on, wide)) in (0..).zip(drawn) {
            let view = view(on, wide);
            last = levels(0, "app", &view, None);
            places = go(&mut last, view.levels(), &places, late * Duration::from_millis(10));
        }
        let (levels, since) = (last, Duration::from_millis(20));
        let [from, to] = across(&levels, since, &[Role::Surface]);
        // The box is a border wider than its fill, which is what is found here: 2 pixels, and
        // 1 to spare.
        for late in 0..=13 {
            let [left, right] = across(&levels, since + late * Duration::from_millis(10), &[Role::Accent]);
            assert!(from - 3.0 < left && right < to + 3.0, "{drawn:?}, {late}: {left} {right} in {from} {to}");
        }
    };
    goes_over(&tabs, [(2, 0.0), (2, 0.0), (0, 0.0)]);
    goes_over(&tabs, [(0, 0.0), (0, 0.0), (2, 0.0)]);
    goes_over(&segmented, [(3, 82.0), (3, 82.0), (4, 82.0)]);
    goes_over(&segmented, [(4, 82.0), (4, 82.0), (3, 82.0)]);
    goes_over(&segmented, [(1, 82.0), (1, 82.0), (1, 30.0)]);
    // On its way as the box gets narrower, and at the left of both.
    goes_over(&segmented, [(3, 82.0), (0, 82.0), (0, 30.0)]);
}

/// How the knob of the one switch of a view, as last handed over, came where it is, if it
/// moves.
fn knob(steps: &Steps) -> Option<Went> {
    Some(lock(&steps.viewer.shared).shown.levels[0].moving.first()?.1)
}

/// A knob that is turned goes over, but not from where it was in another document, which
/// only looks the same; and nothing moves once the app stopped, as if it still worked.
#[test]
fn nothing_goes_over_from_another_document_or_once_the_app_stopped() {
    let mut steps = Steps::new(Switch(Arc::new(Mutex::new((false, true, Vec::new())))));
    steps.keys(&[Key::Tab]);
    for other in [false, true] {
        steps.keys(&[Key::Enter]);
        steps.settle();
        if other {
            steps.viewer.shown.as_mut().unwrap().drawing.document += 1;
        }
        steps.lay_out();
        assert_eq!(knob(&steps).unwrap().from == 0.0, other);
    }
    steps.viewer.hand_over(true);
    assert_eq!(knob(&steps), None);
}

/// A gaze at `point`, of a head that does not tremble.
fn gaze_at(point: [u16; 2]) -> Aim {
    point.map(f32::from).into()
}

/// A menu beside a button, and how often that was pressed.
struct Tools(Presses);

impl App for Tools {
    type Message = u32;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<u32> {
        let menu = view::menu("Tools", vec![MenuItem::item("Plane")], |_| 0);
        s4_rui::View::new(view::row().gap(20.0).child(menu).button("Sharpen", 1))
    }

    fn update(&mut self, more: u32, _cx: &mut Cx<u32>) {
        *self.0.0.lock().unwrap() += more;
    }
}

/// While a menu is open, the gaze that rests out of it leaves the focus in it, and a press
/// there only closes it: the next one presses what is there.
#[test]
fn a_menu_closes_by_a_press_elsewhere() {
    let presses = Presses::default();
    let mut steps = Steps::new(Tools(presses.clone()));
    let ([(menu, at_menu), (_, at_button)], start) = ([0, 1].map(|n| steps.target(n)), Instant::now());
    let levels = |steps: &Steps| steps.viewer.shown.as_ref().unwrap().view.levels().len();
    steps.select(at_menu);
    assert_eq!(levels(&steps), 2);
    let (item, _) = steps.target(2);
    steps.gaze(Some(at_button), start);
    steps.dwell(start + DWELL);
    assert_eq!((levels(&steps), steps.viewer.kept.focus()), (2, Some(item)));
    for pressed in [0, 1] {
        steps.select(at_button);
        steps.settle();
        assert_eq!((levels(&steps), *presses.0.lock().unwrap()), (1, pressed));
        assert_eq!(steps.viewer.kept.focus() == Some(menu), pressed == 0);
    }
}

/// The pills of a scroll across go once the user has looked elsewhere for a while, and come back as they look
/// at it, with the view as it was drawn; and nothing is handed over while neither is so. The select at
/// one that is gone, or on its way back, presses nothing. Until there was any gaze they show.
#[test]
fn pills_show_while_the_user_is_at_their_scroll() {
    let (mut steps, start) = (Steps::new(Terms), Instant::now());
    let ((_, beside), (_, at_pill)) = (steps.target(0), steps.target(1));
    let after = |seconds| start + Duration::from_secs(seconds);
    assert_eq!([0, 9].map(|seconds| steps.pill(after(seconds))), [(true, false); 2]);
    steps.gaze(Some(beside), after(10));
    assert_eq!(steps.pill(after(10)), (true, false));
    assert!(steps.viewer.pills.goes().is_some_and(|at| at < after(11)));
    assert_eq!([11, 12].map(|seconds| steps.pill(after(seconds))), [(false, true), (false, false)]);
    for (at, scrolls, comes) in [(13, false, true), (13, false, false), (14, true, false)] {
        let select = Input::Select { aim: gaze_at(at_pill), keymap: None, at: after(at), holds: false };
        steps.viewer.input(&mut steps.client, [select], after(at)).unwrap();
        assert_eq!((steps.is_scrolled(), steps.pill(after(at))), (scrolls, (true, comes)), "{at}");
    }
}

/// The select at a pill of an open popover, gone or on its way back, leaves that open, and is taken:
/// the next keys may be for another view.
#[test]
fn a_popover_stays_open_for_a_press_at_its_pill() {
    let (mut steps, start) = (Steps::new(Unfolds), Instant::now());
    let (_, at_button) = steps.target(0);
    let after = |tenths| start + Duration::from_millis(100) * tenths;
    steps.select(at_button);
    let view = &steps.viewer.shown.as_ref().unwrap().view;
    let mut targets = view.targets().iter();
    let n = targets.position(|(at, shown)| matches!(at.part, Part::Scroll(_)) && shown.is_some()).unwrap();
    let (_, at_pill) = steps.target(n);
    steps.gaze(Some(at_button), after(0));
    assert_eq!([0, 9].map(|tenths| steps.pill(after(tenths)).0), [true, false]);
    let mut pills = |tenths| {
        steps.press_at(gaze_at(at_pill), after(tenths));
        steps.viewer.watch(after(tenths));
        lock(&steps.viewer.shared).shown.levels.get(1).map(|popover| popover.pills.len())
    };
    assert_eq!([10, 11, 13].map(&mut pills), [Some(1), Some(1), Some(2)]);
}

/// A select beside an open popover closes it and does nothing else, one on it does nothing, and one on another button
/// is for that.
#[test]
fn a_popover_closes_by_a_press_beside_it() {
    /// Whether it is open, and how often something else was pressed.
    #[derive(Default)]
    struct Basket(bool, usize);

    impl App for Basket {
        type Message = Option<bool>;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<Option<bool>> {
            let basket = view::popover(view::button("Basket", Some(true))).on_dismiss(Some(false));
            let basket = if self.0 { basket.content(view::text("Peas").height_units(5.0)) } else { basket };
            let other = view::button(format!("Weed {}", "I".repeat(self.1)), None);
            s4_rui::View::new(view::row().child(basket).child(other))
        }

        fn update(&mut self, does: Option<bool>, _cx: &mut Cx<Option<bool>>) {
            match does {
                Some(open) => self.0 = open,
                None => self.1 += 1,
            }
        }
    }

    let mut steps = Steps::new(Basket::default());
    let select = |steps: &mut Steps, at: [u16; 2]| {
        steps.select(at);
        steps.goes();
    };
    let (_, basket) = steps.target(0);
    select(&mut steps, basket);
    let is_open = |steps: &Steps| lock(&steps.viewer.shared).shown.levels.len() > 1;
    let [[left, top], _] = lock(&steps.viewer.shared).shown.levels[1].surfaces[0].0;
    select(&mut steps, [left, top].map(|side| side as u16 + 4));
    assert!(is_open(&steps));
    let (_, other) = steps.target(1);
    select(&mut steps, other);
    assert!(is_open(&steps), "that is the app's to say");
    select(&mut steps, [VIEWPORT.pixel_width, VIEWPORT.pixel_height].map(|side| side as u16 - 4));
    assert!(!is_open(&steps));
}

/// A pill that the gaze put the focus on goes too. But Enter and Space press it at once all the same,
/// and it stays, wherever the user looks, as long as they go by the keys.
#[test]
fn a_pill_stays_for_the_keys() {
    for key in [Key::Enter, Key::Space] {
        let (mut steps, start) = (Steps::new(Terms), Instant::now());
        let ((_, beside), (pill, at_pill)) = (steps.target(0), steps.target(1));
        let after = |seconds| start + Duration::from_secs(seconds);
        steps.gaze(Some(at_pill), after(0));
        steps.dwell(after(1));
        assert_eq!(steps.viewer.kept.focus(), Some(pill));
        steps.gaze(None, after(1));
        assert_eq!([1, 2].map(|seconds| steps.pill(after(seconds)).0), [true, false]);
        steps.keys(&[key]);
        assert!(steps.is_scrolled());
        assert_eq!([3, 9].map(|seconds| steps.pill(after(seconds))), [(true, true), (true, false)]);
        // The gaze takes the focus away from there, and then the pill goes.
        steps.gaze(Some(beside), after(10));
        assert_eq!([10, 19].map(|seconds| steps.pill(after(seconds)).0), [true; 2]);
        steps.dwell(after(20));
        assert_eq!([20, 21].map(|seconds| steps.pill(after(seconds)).0), [true, false]);
    }
}

/// A key that scrolls from elsewhere shows the pills of what it scrolls, for as long as a look past
/// them does.
#[test]
fn pills_show_as_a_key_scrolls_from_elsewhere() {
    let (mut steps, start) = (Steps::new(Terms), Instant::now());
    let (_, beside) = steps.target(0);
    let after = |seconds| start + Duration::from_secs(seconds);
    steps.gaze(Some(beside), after(0));
    assert_eq!([0, 1].map(|seconds| steps.pill(after(seconds)).0), [true, false]);
    steps.keys(&[Key::Right]);
    assert!(steps.is_scrolled());
    assert_eq!([2, 3, 4].map(|seconds| steps.pill(after(seconds))), [(true, true), (false, true), (false, false)]);
}

/// More texts side by side than show.
fn terms() -> NodeBuilder<()> {
    let terms = (0..60).fold(view::row().gap(2.0), |terms, n| terms.text(format!("Term {n}")));
    view::scroll().axis(ScrollAxis::Horizontal).child(terms)
}

/// A button, and beside it a scroll across.
struct Terms;

impl App for Terms {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
        let terms = view::column().child(terms()).build().grow(1.0);
        s4_rui::View::new(view::row().child(view::column().button("Agree", ())).child(terms))
    }

    fn update(&mut self, _press: (), _cx: &mut Cx<()>) {}
}

/// A button that opens them.
struct Unfolds;

impl App for Unfolds {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
        s4_rui::View::new(view::popover(view::button("Terms", ())).content(terms()))
    }

    fn update(&mut self, _press: (), _cx: &mut Cx<()>) {}
}

/// A list of 300 rows, of which rui sends as many as it is told show, and some around.
struct Lazy;

impl App for Lazy {
    type Message = ();

    fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
        let rows = VirtualizationSpec { start: 0, total: 300, exact: true, estimated_item_extent: 1.0, epoch: 0 };
        let row = |n: u64| view::button_at(Id::root("row").key(n), format!("row {n}"), ()).into();
        s4_rui::View::new(view::scroll().virtualize(rows, move |range| range.map(row).collect()))
    }

    fn update(&mut self, _press: (), _cx: &mut Cx<()>) {}
}

/// A list goes on past the rows its app sent first, to its last: the app is told what
/// shows, and sends the rows around, each time once; and the focus stays in it.
#[test]
fn a_list_goes_on_to_its_last_row() {
    let mut steps = Steps::new(Lazy);
    // The rows that show, and the first that is here.
    let rows = |steps: &Steps| {
        let root = &steps.client.documents().document().unwrap().root;
        let start = root.virtualization.unwrap().start;
        let shown = steps.viewer.shown.as_ref().unwrap().view.targets().iter().filter(|(_, shown)| shown.is_some());
        let row = |node| root.children.iter().position(|row| row.id == node).map(|at| start + at as u64);
        (shown.filter_map(|(target, _)| row(target.node)).collect::<Vec<_>>(), start)
    };
    let (mut slices, mut ends) = (Vec::new(), Vec::new());
    for key in [Key::Tab].into_iter().chain([Key::PageDown; 40]).chain([Key::Home, Key::End]) {
        steps.keys(&[key]);
        steps.settle();
        steps.lay_out();
        steps.slides(0.0);
        let (rows, start) = rows(&steps);
        assert!(rows.len() > 10 && rows.is_sorted_by(|above, row| above + 1 == *row), "{key:?}: {rows:?}");
        assert!(steps.viewer.kept.focus().is_some(), "{key:?}");
        slices.push(start);
        ends.push([rows[0], rows[rows.len() - 1]]);
    }
    let [.., [_, paged], [home, _], [_, end]] = ends[..] else { panic!("{ends:?}") };
    assert_eq!([paged, home, end], [299, 0, 299]);
    slices.dedup();
    assert!(slices.len() <= 14, "a slice for each two pages or so: {slices:?}");
    let acknowledged = steps.acknowledged();
    for _ in 0..3 {
        steps.settle();
        steps.lay_out();
    }
    assert_eq!(steps.acknowledged(), acknowledged, "nothing more to tell");
}

/// A page of it glides in as its pill is pressed or by a key, each step handed over, though the app sends other rows
/// meanwhile: there is no gap where those were, and what the app is told stays as it is.
#[test]
fn a_page_of_a_list_glides_in() {
    let mut steps = Steps::new(Lazy);
    steps.keys(&[Key::Tab]);
    let tops = |steps: &Steps| {
        let targets = steps.viewer.shown.as_ref().unwrap().view.targets().iter();
        let rows = targets.filter(|(target, _)| !matches!(target.part, Part::Scroll(_)));
        rows.filter_map(|(target, shown)| Some((target.node, shown.as_ref()?[0][1]))).collect::<Vec<_>>()
    };
    for page in 0..12 {
        let was = tops(&steps);
        steps.keys(&[Key::PageDown]);
        assert!(steps.viewer.kept.is_on_way() && steps.viewer.slides[1] > panels::GOES);
        // But for what the pill over them is on now.
        assert!(tops(&steps).iter().all(|row| was.contains(row)), "{page}");
        steps.settle();
        steps.lay_out();
        steps.settle();
        let told = steps.acknowledged();
        for left in [0.8, 0.5, 0.2, 0.0] {
            let last = lock(&steps.viewer.shared).shown.levels[0].ink.clone();
            steps.slides(left);
            assert!(lock(&steps.viewer.shared).shown.levels[0].ink != last, "{page} {left}");
            let tops = tops(&steps);
            let is_whole = tops.len() >= 10 && tops.windows(2).all(|two| two[1].1 - two[0].1 < 80.0);
            assert!(is_whole, "{page} {left} {tops:?}");
            steps.viewer.report(&mut steps.client).unwrap();
            steps.settle();
        }
        assert_eq!((steps.viewer.kept.is_on_way(), steps.acknowledged()), (false, told), "{page}");
    }
}

/// What shows of a list is told once there is room for it, if there was none.
#[test]
fn what_shows_is_told_at_last() {
    let mut steps = Steps::new(Lazy);
    let drawn = steps.viewer.shown.as_ref().unwrap().drawing;
    while steps.client.try_send(UiEvent::Focus { node: None }, drawn).unwrap().is_some() {}
    steps.keys(&[Key::End]);
    assert!(matches!(steps.viewer.kept.report(), Some(UiEvent::Scrolled { last: 299, .. })));
    while steps.viewer.kept.report().is_some() {
        steps.settle();
        steps.viewer.report(&mut steps.client).unwrap();
    }
    while steps.client.documents().document().unwrap().root.virtualization.unwrap().start == 0 {
        steps.settle();
    }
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
    assert_eq!(steps.viewer.kept.focus(), Some(a));
    steps.keys(&[Key::Tab, Key::Enter]);
    steps.settle();
    steps.lay_out();
    assert_eq!(steps.viewer.kept.focus(), Some(b));
    assert!(steps.viewer.gazed().is_some_and(|under| under != a), "another target is under the gaze");
    steps.gaze(Some(at), start + 2 * DWELL);
    steps.dwell(start + 10 * DWELL);
    assert_eq!(steps.viewer.kept.focus(), Some(b));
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
    assert_eq!(steps.viewer.kept.focus(), Some(steps.target(0).0));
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
    assert_eq!(steps.viewer.kept.focus(), Some(minus));
    let mut steps = Steps::new(Moves);
    let ([(a, _), (b, at), (c, _)], start) = ([0, 1, 2].map(|n| steps.target(n)), Instant::now());
    assert_eq!(steps.viewer.kept.focus(), Some(a));
    steps.keys(&[Key::Enter]);
    steps.gaze(Some(at), start);
    steps.settle();
    steps.lay_out();
    assert_eq!((steps.viewer.kept.focus(), steps.viewer.gazed()), (Some(c), Some(b)));
    steps.dwell(start + 10 * DWELL);
    assert_eq!(steps.viewer.kept.focus(), Some(c));
}

/// Through the view's thread: the gaze resting on + focuses it, and Enter
/// presses it.
#[test]
fn the_gaze_focuses_through_the_view_s_thread() {
    let at = Steps::new(Demo::default()).target(1).1;
    let (mut views, demo) = (Views::default(), Demo::default());
    let mut server = shown(&mut views, &demo);
    let drawn = views.shown()[0].clone().unwrap();
    views.gaze(0, Some(gaze_at(at)));
    until(&views, &mut [&mut server], |shown| {
        shown[0].as_ref().is_some_and(|now| !Arc::ptr_eq(&now.levels, &drawn.levels))
    });
    keyed(&mut views, &mut server, &[Key::Enter], &demo, (1, 0));
}

/// The chrome is above its panel, on its plate: the app's name, then its status after it,
/// bright. That of one at the top goes `OVER_EDGE` over its edge, and of one at the bottom under its lower one.
#[test]
fn the_chrome_is_above_the_panel() {
    let [name, both] = [None, Some("stopped")].map(|status| chrome(Some("demo"), status, None));
    let ((_, name), (plate, both)) = (name.split_at(6), both.split_at(6));
    assert!(!name.is_empty() && both.len() > name.len() && both[..name.len()] == *name);
    let ([[from, _], [to, _]], [[_, high], [_, low]]) = (plate[0].rect, plate[1].rect);
    assert!(low < -24.0, "clear of the panel's surface");
    for Quad { rect: [[left, top], [right, bottom]], .. } in both {
        assert!(from <= *left && *right <= to && high <= *top && *bottom <= low, "{both:?}");
    }
    let name_right = name.iter().map(|quad| quad.rect[1][0]).fold(0.0, f32::max);
    let status = &both[name.len()..];
    assert!(status.iter().all(|quad| quad.rect[0][0] > name_right && quad.color == Role::Text.color()));
    let [at_top, at_bottom] =
        [panel::Place::Top, panel::Place::Bottom].map(|place| chrome(Some("demo"), None, Some((place, ONE))));
    let high = at_top.iter().map(|quad| quad.rect[0][1]).fold(0.0, f32::min);
    let low = at_bottom.iter().map(|quad| quad.rect[1][1]).fold(0.0, f32::max) - pixels(ONE)[1];
    assert!((high + OVER_EDGE).abs() < 0.01 && (low - OVER_EDGE).abs() < 0.01, "{high} {low}");
}

/// A demo-like view: a volume of one box, which its pose flow turns a step at
/// each tick, every 4 ms while it spins, as far along x as ‹ and › moved it;
/// under it those buttons, one that starts or stops the spin, and one that
/// grows the volume. What it did, as the tests see it too. A turn of its server
/// runs a timer due before it reads, so the tick is a few of `until`'s turns
/// apart, for the others to read what the view sent.
#[derive(Clone, Default)]
struct Spinner(Arc<Mutex<Spin>>);

#[derive(Default)]
struct Spin {
    spinning: bool,
    steps: u32,
    at: i32,
    grown: bool,
    place: Option<panel::Place>,
}

#[derive(Clone)]
enum Turn {
    Tick,
    Move(i32),
    Spin,
    Grow,
    Answered,
}

impl Spinner {
    fn spinning() -> Spinner {
        Spinner(Arc::new(Mutex::new(Spin { spinning: true, ..Spin::default() })))
    }

    fn spin(&self) -> std::sync::MutexGuard<'_, Spin> {
        self.0.lock().unwrap()
    }
}

fn volume_id() -> Id {
    Id::root("spinner").child("volume")
}

fn cube_id() -> Id {
    volume_id().child("cube")
}

/// The box's colour, and its volume's extent, before it grows.
const BLUE: u32 = 0x4a_90e2;
const EXTENT: [f32; 3] = [6.0, 4.0, 2.0];

/// The box after `steps` steps, `at` steps along x: turned 0.6 radians, and a
/// tenth more each step, about an axis that shows the eye three of its faces.
/// At rest, it is the box after none, in the middle.
fn pose(steps: u32, at: i32) -> Transform {
    let (sin, cos) = ((0.6 + 0.1 * steps as f32) / 2.0).sin_cos();
    let rotation = [0.6 * sin, 0.8 * sin, 0.0, cos];
    Transform { translation: [0.5 * at as f32, 0.0, 0.0], rotation, ..Transform::IDENTITY }
}

impl App for Spinner {
    type Message = Turn;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<Turn> {
        let extent = if self.spin().grown { [8.0, 4.0, 2.0] } else { EXTENT };
        let cube = s4_rui::spatial::cuboid_at(cube_id(), [1.0; 3], BLUE).transform(pose(0, 0));
        let volume = s4_rui::spatial::volume_at(volume_id(), extent).cuboid(cube).fallback(view::text("a box"));
        let buttons = view::row().button("‹", Turn::Move(-1)).button("›", Turn::Move(1));
        let buttons = buttons.button("spin", Turn::Spin).button("grow", Turn::Grow);
        s4_rui::View::new(standing(view::column(), self.spin().place).child(volume).child(buttons))
    }

    fn start(&mut self, cx: &mut Cx<Turn>) {
        cx.effect(Effect::pose_flow("spin", volume_id(), |_| Turn::Answered));
    }

    fn update(&mut self, turn: Turn, cx: &mut Cx<Turn>) {
        let mut spin = self.spin();
        match turn {
            Turn::Tick => {
                spin.steps += 1;
                // 10 ms of the app's time a step, slower than S4's pacing.
                let time = Duration::from_millis(10 * u64::from(spin.steps));
                cx.send_poses(volume_id(), time, [(cube_id(), pose(spin.steps, spin.at))]);
                cx.skip_redraw();
            }
            Turn::Move(by) => {
                spin.at += by;
                cx.skip_redraw();
            }
            Turn::Spin => spin.spinning = !spin.spinning,
            Turn::Grow => spin.grown = true,
            Turn::Answered => cx.skip_redraw(),
        }
    }

    fn subscriptions(&self) -> Subscriptions<Turn> {
        match self.spin().spinning {
            true => Subscriptions::new().timer("tick", 4, |_| Turn::Tick),
            false => Subscriptions::new(),
        }
    }
}

/// The boxes panel `panel` shows of its view.
fn boxes_on(shown: &Frame, panel: usize) -> &[Cuboid] {
    shown[panel].as_ref().map_or(&[], |shown| &shown.boxes[..])
}

/// Whether `cuboid` is turned as `rotation` turns: on the first panel, whose
/// axes are the world's, each of its edges along the rotation's axes.
fn turned_as(cuboid: &Cuboid, [x, y, z, w]: [f32; 4]) -> bool {
    let axes = glasses::Quat { w, x, y, z }.columns();
    cuboid.model[..3].iter().zip(axes).all(|(edge, axis)| {
        let length = edge[..3].iter().map(|t| t * t).sum::<f32>().sqrt();
        edge[..3].iter().zip(axis).all(|(t, a)| (t / length - a).abs() < 1e-3)
    })
}

/// Gives the view on the first panel `keys`, then turns `server` until its
/// app's state is `done`.
fn pressed(views: &mut Views, server: &mut Server, keys: &[Key], spinner: &Spinner, done: impl Fn(&Spin) -> bool) {
    for &key in keys {
        views.key(0, key, false);
    }
    until(views, &mut [server], |_| done(&spinner.spin()));
}

/// Turns `server` until the box on the first panel moved `moves` times; what
/// shows then.
fn spun(views: &Views, server: &mut Server, moves: usize) -> Frame {
    let mut seen = Vec::new();
    until(views, &mut [server], |shown| {
        if let [cuboid] = boxes_on(shown, 0)
            && !seen.contains(&cuboid.model)
        {
            seen.push(cuboid.model);
        }
        seen.len() > moves
    })
}

/// Through the view's thread: as poses come, the box moves on its panel, while
/// the view is neither laid out nor drawn again, its levels as they were.
#[test]
fn a_pose_moves_the_box_and_lays_nothing_out() {
    let mut views = Views::default();
    let mut server = connect(&mut views, "spinner", Spinner::spinning());
    let first = until(&views, &mut [&mut server], |shown| boxes_on(shown, 0).len() == 1);
    let moved = spun(&views, &mut server, 5);
    assert!(Arc::ptr_eq(&first[0].as_ref().unwrap().levels, &moved[0].as_ref().unwrap().levels));
}

/// A view replaced by a new conduit from its app starts with no boxes; one that
/// ended keeps those it showed.
#[test]
fn a_new_view_has_no_boxes_and_an_ended_one_keeps_its_own() {
    let mut views = Views::default();
    let mut server = connect(&mut views, "spinner", Spinner::default());
    until(&views, &mut [&mut server], |shown| boxes_on(shown, 0).len() == 1);
    let mut server = connect(&mut views, "spinner", Spinner::default());
    assert!(boxes_on(&views.shown(), 0).is_empty());
    let shown = until(&views, &mut [&mut server], |shown| boxes_on(shown, 0).len() == 1);
    drop(server);
    let ended = until(&views, &mut [], |shown| says(shown, 0, "spinner", Some("stopped")));
    assert_eq!(boxes_on(&ended, 0), boxes_on(&shown, 0));
}

/// Through the view's thread, while poses flow: Tab focuses ‹ and Enter
/// presses it, and the box moves left.
#[test]
fn a_press_lands_while_poses_flow() {
    let (mut views, spinner) = (Views::default(), Spinner::spinning());
    let mut server = connect(&mut views, "spinner", spinner.clone());
    let middle = boxes_on(&spun(&views, &mut server, 3), 0)[0].model[3];
    pressed(&mut views, &mut server, &[Key::Tab, Key::Enter], &spinner, |spin| spin.at == -1);
    let moved = until(&views, &mut [&mut server], |shown| boxes_on(shown, 0)[0].model[3][0] < middle[0] - 0.01);
    assert!(spinner.spin().spinning && (boxes_on(&moved, 0)[0].model[3][1] - middle[1]).abs() < 1e-4);
}

/// A volume that changes has its flow closed, and its box rests, in the
/// volume as it is now; its flow, offered again, moves the box again.
#[test]
fn a_volume_changed_rests_its_box_until_its_flow_moves_it_again() {
    let (mut views, spinner) = (Views::default(), Spinner::spinning());
    let mut server = connect(&mut views, "spinner", spinner.clone());
    let posed = boxes_on(&spun(&views, &mut server, 3), 0)[0].model;
    let rest = pose(0, 0).rotation;
    let keys = [Key::Tab, Key::Tab, Key::Tab, Key::Enter];
    pressed(&mut views, &mut server, &keys, &spinner, |spin| !spin.spinning);
    pressed(&mut views, &mut server, &[Key::Tab, Key::Enter], &spinner, |spin| spin.grown);
    let at_rest = until(&views, &mut [&mut server], |shown| boxes_on(shown, 0).iter().all(|c| turned_as(c, rest)));
    // Smaller, as the volume grew across.
    let [edge, ..] = boxes_on(&at_rest, 0)[0].model;
    assert!(edge[..3].iter().map(|t| t * t).sum::<f32>() < posed[0][..3].iter().map(|t| t * t).sum::<f32>());
    pressed(&mut views, &mut server, &[Key::BackTab, Key::Enter], &spinner, |spin| spin.spinning);
    until(&views, &mut [&mut server], |shown| boxes_on(shown, 0).iter().all(|c| !turned_as(c, rest)));
}

/// The volumes of a view on any panel of the ring are drawn: there, its box
/// on its rect.
#[test]
fn a_view_s_volumes_are_drawn_on_any_panel() {
    for panel in 0..PANELS {
        let mut steps = Steps::connected_on(panel, Spinner::default());
        steps.lay_out();
        let drawn = steps.viewer.volumes_drawn();
        assert!(drawn.boxes.len() == 1 && !drawn.cut, "{panel}: {drawn:?}");
        assert_eq!(lock(&steps.viewer.shared).shown.boxes[..], drawn.boxes[..]);
    }
}

/// A pose that takes the box out of its volume leaves it out, and the chrome
/// says so, drawn again; one that brings it back draws it, and the chrome as it
/// was.
#[test]
fn a_box_posed_out_of_its_volume_is_left_out_and_the_chrome_says_so() {
    let Steps { viewer, .. } = &mut Steps::new(Spinner::default());
    let handed = |viewer: &Viewer| lock(&viewer.shared).shown.clone();
    let (volume, node) = (volume_id().as_raw(), cube_id().as_raw());
    let at = |at| [Pose { node, transform: pose(1, at) }];
    let before = handed(viewer);
    viewer.volumes.pose(volume, &at(9));
    viewer.draw_volumes();
    let out = handed(viewer);
    assert!(out.boxes.is_empty() && chrome_is(&out, 0, "app", Some("content left out")));
    viewer.volumes.pose(volume, &at(1));
    viewer.draw_volumes();
    let back = handed(viewer);
    assert!(back.boxes.len() == 1 && back.levels == before.levels);
    // Drawn again only as the cut flips.
    viewer.volumes.pose(volume, &at(2));
    viewer.draw_volumes();
    let again = handed(viewer);
    assert!(Arc::ptr_eq(&again.levels, &back.levels) && again.boxes[..] != back.boxes[..]);
}

/// What `root` is laid out as, and as it is drawn at first.
fn laid_out(root: WidgetInstance) -> Layout {
    let (route, root) = (Route::root(), Box::new(root));
    Layout::new(&Document { document: 1, route, revision: 1, input_ack: 0, root, focus: None }, VIEWPORT)
}
fn drawn(root: WidgetInstance) -> View {
    laid_out(root).draw(&mut Kept::default())
}

/// The view `root` on the first panel, as a frame shows it, with the focus on the
/// target `focus`, in their order, if any.
pub(crate) fn drawn_as(root: impl Into<s4_rui::Node<()>>, focus: Option<usize>) -> Shown {
    typed(root, focus, &[])
}

/// The same, once `keys` were typed, all at once as the monotonic clock began.
pub(crate) fn typed(root: impl Into<s4_rui::Node<()>>, focus: Option<usize>, keys: &[Key]) -> Shown {
    used(root, focus, |layout, view, kept| {
        for &key in keys {
            layout.key(view, kept, key);
            *view = layout.draw(kept);
        }
    })
}

/// The same, as the user speaks in that target, a field, once `words` were heard.
pub(crate) fn heard(root: impl Into<s4_rui::Node<()>>, focus: usize, words: &str) -> Shown {
    used(root, Some(focus), |layout, view, kept| {
        layout.listen(view, kept);
        kept.hears(words);
    })
}

/// The same, once the user `does` something.
fn used(
    root: impl Into<s4_rui::Node<()>>,
    focus: Option<usize>,
    does: impl FnOnce(&Layout, &mut View, &mut Kept),
) -> Shown {
    let (layout, mut kept) = (laid_out(s4_rui::View::new(root).into_protocol()), Kept::default());
    let mut view = layout.draw(&mut kept);
    if let Some(focus) = focus {
        kept.focus_on(Some(view.targets()[focus].0));
        view = layout.draw(&mut kept);
    }
    let places = go(&mut levels(0, "app", &view, None), view.levels(), &[], Duration::ZERO);
    does(&layout, &mut view, &mut kept);
    view = layout.draw(&mut kept);
    let mut levels = levels(0, "app", &view, view.cut().then_some("content left out"));
    go(&mut levels, view.levels(), &places, Duration::ZERO);
    Shown { levels: levels.into(), ..Shown::default() }
}

/// The keys on the screen over `Joins`: by its name or its password, once `labels` were
/// pressed, the last still `down` or not, and the user was as loud as these `levels`, or muted it if
/// there are none, as `orientation` turns the head, all risen to where it rests.
pub(crate) fn tapped(
    field: usize,
    labels: &[&str],
    levels: &[u8],
    down: bool,
    orientation: glasses::Quat,
) -> Shown {
    let mut steps = Steps::new(Joins::default());
    let mut ear = Ear::new(&steps.viewer.voice, || ());
    steps.viewer.voice.mute(levels.is_empty());
    steps.press(field);
    for &label in labels {
        steps.tap(&[label]);
        if label == "Speak" && steps.viewer.voice.is_muted() {
            while !matches!(ear.asked(), Ok(ToVoice::Finish { .. })) {}
            ear.hears(Heard::Closed);
            while steps.viewer.voice.marker(Instant::now()) != Some(Marker::Writes { then: false }) {
                thread::yield_now();
            }
        }
    }
    if !levels.is_empty() {
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
        levels.iter().for_each(|&level| ear.hears_level(&steps.viewer.voice, level));
        steps.viewer.heard(Instant::now());
    }
    if !down {
        steps.viewer.come_up(Instant::now() + HELD);
    }
    let gaze = Input::Gaze(scene::gaze(orientation, orientation, 0.into(), VIEWPORT));
    steps.viewer.input(&mut steps.client, [gaze], Instant::now()).unwrap();
    rested(&steps)
}

/// What the view shows, all risen to where it rests.
fn rested(steps: &Steps) -> Shown {
    risen(lock(&steps.viewer.shared).shown.clone())
}

/// What is `shown`, all risen so.
fn risen(mut shown: Shown) -> Shown {
    let at_rest = |level: &Level| {
        let rising = level.rising.iter().map(|(raised, _)| (raised.clone(), Went::default())).collect();
        Level { rose: Went::default(), rising, ..level.clone() }
    };
    shown.levels = shown.levels.iter().map(at_rest).collect();
    shown
}

/// What the focus leaves goes back as what it comes to rises, and no more is on its way.
#[test]
fn the_focus_and_a_press_have_things_rise() {
    let root = view::column::<()>().button("Sow", ()).button("Find", ()).button("Lend", ());
    let (layout, mut kept) = (laid_out(s4_rui::View::new(root).into_protocol()), Kept::default());
    let (mut places, mut view) = (Vec::new(), layout.draw(&mut kept));
    // After a key, or once what one pressed is let go.
    let mut after = |key: Option<Key>, now| {
        match key {
            Some(key) => drop(layout.key(&view, &mut kept, key)),
            None => kept.release(),
        }
        view = layout.draw(&mut kept);
        let (mut levels, now) = (levels(0, "app", &view, None), Duration::from_millis(now));
        places = go(&mut levels, view.levels(), &places, now);
        levels[0].rising.iter().map(|(raised, went)| (raised.out, went.away(now))).collect::<Vec<_>>()
    };
    let [(high, lift)] = after(Some(Key::Tab), 1000)[..] else { panic!() };
    assert!(high > -lift && lift < 0.0, "{high} {lift}");
    assert_eq!(after(Some(Key::Tab), 2000), [(high + lift, -lift), (high, lift)]);
    assert_eq!(after(Some(Key::Enter), 3000), [(-DIP, high + DIP)]);
    assert_eq!(after(Some(Key::Char('x')), 4000), [(-DIP, 0.0)]);
    assert_eq!(after(None, 5000), [(high, -DIP - high)]);
    assert_eq!(after(Some(Key::Char('x')), 6000), []);
}

/// What a key or the glasses press is down for `HELD`, and then comes up, or as soon as
/// something else is asked. The next page waits for that, but no longer for those pressed
/// meanwhile.
#[test]
fn what_is_pressed_comes_up() {
    let mut steps = Steps::new(Counter::default());
    let down = |steps: &Steps| {
        let shown = &lock(&steps.viewer.shared).shown;
        shown.levels[0].rising.iter().any(|(raised, _)| raised.is_down())
    };
    let (start, (_, at)) = (Instant::now(), steps.target(0));
    for (n, inputs) in
        [
            &[Key::Tab, Key::Enter].map(faced)[..],
            &[Input::Select { aim: gaze_at(at), keymap: None, at: start, holds: false }],
        ]
            .iter()
            .enumerate()
    {
        let pressed = start + 10 * HELD * n as u32;
        steps.viewer.input(&mut steps.client, inputs.iter().copied(), pressed).unwrap();
        steps.viewer.come_up(pressed + HELD / 2);
        assert!(down(&steps), "{n}");
        steps.viewer.come_up(pressed + HELD);
        assert!(!down(&steps), "{n}");
    }
    let first = start + 20 * HELD;
    for quick in [first, first + HELD / 3, first + HELD / 2] {
        steps.viewer.input(&mut steps.client, [faced(Key::Enter)], quick).unwrap();
        assert!(down(&steps) && steps.viewer.lays_out_from == first + HELD);
    }
    steps.keys(&[Key::Tab]);
    assert!(!down(&steps));
}

/// The page that a press brings comes once that was down, and what is pressed springs up in it.
#[test]
fn the_page_a_press_brings_comes_as_it_springs_up() {
    let mut steps = Steps::new(Presses::default());
    let (start, (target, _)) = (Instant::now(), steps.target(0));
    steps.viewer.input(&mut steps.client, [Key::Tab, Key::Enter].map(faced), start).unwrap();
    steps.settle();
    assert_eq!(steps.viewer.lays_out_at(), Some(start + HELD));
    steps.viewer.come_up(start + HELD);
    let springs = |steps: &Steps| {
        let place = steps.viewer.places.iter().find(|place| place.of == Of::Press(target)).unwrap();
        (place.at, place.went)
    };
    let up = springs(&steps);
    assert!(up.0 > 0.0 && up.1.from < 0.0);
    steps.lay_out();
    assert!(shows(&steps, "pressed 1") && springs(&steps) == up);

    let (mut views, presses) = (Views::default(), Presses::default());
    let mut server = connect(&mut views, "app", presses.clone());
    let mut page = until(&views, &mut [&mut server], |shown| says(shown, 0, "app", None));
    // The focus, and then what the press brings: other quads, wherever they are.
    for (key, waits) in [(Key::Tab, Duration::ZERO), (Key::Enter, HELD)] {
        let ink = |shown: &Frame| {
            shown[0].as_ref().unwrap().levels[0].ink.iter().map(|vertex| vertex.uv).collect::<Vec<_>>()
        };
        let (was, given) = (ink(&page), Instant::now());
        views.key(0, key, false);
        page = until(&views, &mut [&mut server], |shown| ink(shown) != was);
        assert!(given.elapsed() >= waits, "{key:?}");
    }
    assert_eq!(*presses.0.lock().unwrap(), 1);
}

/// A view on the first panel whose app stopped, as a frame shows it.
pub(crate) fn stopped() -> Shown {
    let mut steps = Steps::new(Demo::default());
    steps.viewer.hand_over(true);
    lock(&steps.viewer.shared).shown.clone()
}

/// A view on the first panel that says that the keys are for none, as a frame shows it.
pub(crate) fn keys_lost() -> Shown {
    let mut steps = Steps::new(Demo::default());
    steps.viewer.input(&mut steps.client, [Input::SayLost(true)], Instant::now()).unwrap();
    lock(&steps.viewer.shared).shown.clone()
}

/// The demo-like view on the first panel, laid out, its box at rest, and the
/// rect of its volume there.
pub(crate) fn at_rest() -> (Shown, panels::Rect) {
    let steps = Steps::new(Spinner::default());
    let [(_, rect)] = steps.viewer.shown.as_ref().unwrap().view.volumes()[..] else { panic!("no volume") };
    (lock(&steps.viewer.shared).shown.clone(), rect)
}

/// Says something as it starts and at each press of its button, whatever comes of it.
struct Talks;

impl App for Talks {
    type Message = bool;

    fn view(&self, _: &ViewContext) -> s4_conduit::s4_rui::View<bool> {
        s4_conduit::s4_rui::View::new(view::column().button("say", true))
    }

    fn start(&mut self, cx: &mut Cx<bool>) {
        self.update(true, cx);
    }

    fn update(&mut self, says: bool, cx: &mut Cx<bool>) {
        if says {
            cx.effect(s4_conduit::say("Good morning", speaker::Voice::Calm, |_| false).unwrap());
        }
    }
}

/// The log has why a text is not said, also as a newer one takes its place before that is known.
#[test]
fn the_log_has_why_a_text_is_not_said() {
    use speaker::Said::{Begun, NotKept};
    let mut steps = Steps::new(Talks);
    steps.viewer.may.speak = true;
    let mut now = Instant::now();
    let mut line = |steps: &mut Steps| {
        steps.viewer.spoke(&mut steps.client).unwrap();
        // Long enough for each to be written.
        now += Duration::from_secs(60);
        steps.viewer.says_log.due(now)
    };
    let unsaid = |why| Some(format!("Speech for panel 1: a text is not said: {why}"));
    let press = |steps: &mut Steps| {
        steps.keys(&[Key::Tab, Key::Enter]);
        steps.settle();
    };
    press(&mut steps);
    assert_eq!(line(&mut steps), unsaid("a newer one came at once"));
    let (mut mouth, socket) = Mouth::new();
    let voice = steps.viewer.voice.clone();
    let turns: [(&dyn Fn(), _); 3] = [
        (&|| (), "its panel didn't show before the user in time"),
        (&|| voice.faces(0, Instant::now()), "nothing was there to speak in time"),
        (&|| voice.speak_by(rustix::io::dup(&socket).unwrap()), "it was cut, or what speaks went away"),
    ];
    for (turn, why) in turns {
        turn();
        assert_eq!(line(&mut steps), None);
        press(&mut steps);
        assert_eq!(line(&mut steps), unsaid(why));
        if why != turns[2].1 {
            // It stays so, however often the app tries.
            press(&mut steps);
            assert_eq!(line(&mut steps), None);
        }
    }
    let begins = Some("Speech for panel 1: it begins".to_owned());
    for (nth, said, written) in [(2, NotKept, unsaid("its sound isn't made yet")), (3, Begun, begins)] {
        while mouth.id < nth {
            mouth.asked();
        }
        mouth.tells(nth, said);
        assert_eq!(line(&mut steps), written);
        press(&mut steps);
        assert_eq!(line(&mut steps), None);
    }
}

/// It has, too, why the sound of a text isn't kept.
#[test]
fn the_log_has_why_a_text_is_not_kept() {
    let mut steps = Steps::new(Greets::default());
    steps.viewer.may.speak = true;
    steps.viewer.keeps.as_mut().unwrap().until = Instant::now();
    steps.viewer.kept(&mut steps.client).unwrap();
    let line = steps.viewer.says_log.due(Instant::now()).unwrap();
    assert_eq!(line, "Speech for panel 1: a sound is not made ahead: nothing was there to speak in time");
}

/// A name, lines and a password, and under them a bar, if it has one.
struct Notes {
    bar: bool,
}

impl App for Notes {
    type Message = String;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<String> {
        let lines = view::field("peas\nand dill\nby the wall", |text| text).multiline();
        let secret = view::field("I sow", |text| text).password();
        let page = view::column().gap(1.0).child(view::field("", |text| text)).child(lines);
        let page = page.child(view::field("peas and dill", |text| text)).child(secret);
        let way = view::row().button("Beds", String::new()).child(panel::bar().unwrap());
        let bar = self.bar.then(|| view::card().body(way).build().padding(0.2));
        s4_rui::View::new(bar.into_iter().fold(page, NodeBuilder::child))
    }

    fn update(&mut self, _typed: String, _cx: &mut Cx<String>) {}
}

impl Steps {
    /// Offers what can be done by the field that the user types in: what shows, from the left.
    fn offer(&mut self, pastes: bool) -> Vec<Clip> {
        let target = self.viewer.typed_in().unwrap();
        self.gives(Input::Offer { target, pastes });
        self.clips()
    }

    fn gives(&mut self, input: Input) {
        // As `AppView::give` does.
        let waits = matches!(input, Input::Key { .. } | Input::Select { .. } | Input::Swiped { .. } | Input::Edit);
        self.viewer.shared.waiting.store(waits.into(), Ordering::Relaxed);
        self.viewer.input(&mut self.client, [input], Instant::now()).unwrap();
        assert_eq!(self.viewer.shared.waiting.load(Ordering::Relaxed), 0);
    }

    /// The keyboard makes this of the field's text.
    fn edits(&mut self, from: String, to: Written) {
        let target = self.viewer.typed_in().unwrap();
        self.viewer.shared.edits().push_back((target, Some((from, to))));
        self.gives(Input::Edit);
    }

    /// The same, if anything is offered. It has all of its place on the panel, and nothing else is pressed there.
    fn clips(&self) -> Vec<Clip> {
        let Some(clips) = &self.viewer.clips else { return Vec::new() };
        assert_eq!(lock(&self.viewer.shared).shown.levels.last().unwrap().surfaces, [(clips.at, 0.0)]);
        assert!(!self.has_bar());
        let [[left, top], [right, bottom]] = clips.at.map(|at| at.map(|at| at as u32));
        let mut all: Vec<_> = (left + 1..right).map(|x| clips.pressed([x as f32, top as f32 + 1.0]).unwrap()).collect();
        assert!(clips.pressed([left as f32, bottom as f32 + 1.0]).is_none());
        all.dedup();
        all
    }

    /// Whether the app's bar is there to press.
    fn has_bar(&self) -> bool {
        let view = &self.viewer.shown.as_ref().unwrap().view;
        view.targets().iter().filter(|(_, shows)| shows.is_some()).count() > 4
    }

    /// A finger presses this: where that is.
    fn press_clip(&mut self, clip: Clip) -> Aim {
        let Clips { all, at: [[left, top], [right, bottom]], .. } = self.viewer.clips.as_ref().unwrap();
        let nth = all.iter().position(|one| *one == clip).unwrap() as f32 + 0.5;
        let at = [left + nth * (right - left) / all.len() as f32, (top + bottom) / 2.0];
        self.press_at(Aim::from(at), self.past_deaf());
        Aim::from(at)
    }

    /// Where a finger is on the first word in that field, or beside its text.
    fn in_field(&self, nth: usize, beside: bool) -> [f32; 2] {
        let [[left, top], [right, _]] = self.viewer.stands(self.target(nth).0).unwrap();
        [if beside { right - 30.0 } else { left + 30.0 }, top + 20.0]
    }

    fn hold(&mut self, nth: usize, beside: bool) {
        self.hold_at(Aim::from(self.in_field(nth, beside)), self.past_deaf());
    }
}

/// By what a finger was held on the app's bar is what can be done with it: cut and copy what is selected, but for a
/// password, paste, if there is anything, and select all. A press on that is told of, and leaves all
/// else as it was. After that the bar is back, but once it was copied that may be pasted.
#[test]
fn what_is_selected_has_clips() {
    use Clip::{All, Copy, Cut, Paste};
    for (nth, beside, pastes, all) in [
        (2, false, true, &[Cut, Copy, Paste, All][..]),
        (2, false, false, &[Cut, Copy, All]),
        (2, true, true, &[Paste, All]),
        (2, true, false, &[All]),
        (1, false, true, &[Cut, Copy, Paste, All]),
        (3, false, true, &[Paste]),
        (3, false, false, &[]),
        (0, false, true, &[Paste]),
        (0, false, false, &[]),
    ] {
        for &clip in all {
            let mut steps = Steps::new(Notes { bar: true });
            let bar = steps.viewer.shown.as_ref().unwrap().view.bar();
            let touched = |steps: &Steps| steps.viewer.shared.touched.swap(false, Ordering::Relaxed);
            steps.hold(nth, beside);
            assert!(touched(&steps) && !touched(&steps) && steps.clips().is_empty() && steps.has_bar());
            let was = steps.written();
            assert_eq!(steps.offer(pastes), all, "{nth} {beside}");
            // As that is low, they stand out over it.
            let [[left, top], to] = bar.unwrap();
            assert!(steps.viewer.clips.as_ref().unwrap().at == [[left, to[1] - BAR], to] && top > to[1] - BAR);
            let at = steps.press_clip(clip);
            assert_eq!((steps.viewer.shared.pressed().pop_front(), steps.written()), (Some(clip), was.clone()));
            assert_eq!((steps.has_bar(), touched(&steps)), (matches!(clip, Cut | Paste), clip == Copy), "{clip:?}");
            // One press too many is for nothing that is there by then, as what all that is selected has, or the bar.
            // But once a word is selected nothing goes elsewhere as all is, which may be copied at once.
            if clip == All {
                let all = Written { selected: was.text.len(), caret: was.text.len(), ..was.clone() };
                steps.edits(was.text, all);
                assert_eq!(steps.clips(), if pastes { &[Cut, Copy, Paste, All][..] } else { &[Cut, Copy, All] });
            }
            let is_more = clip == All && was.selected > 0;
            let soon = steps.viewer.deaf.map(|until| until - DEAF / 2);
            assert_eq!(soon.is_none(), is_more);
            steps.press_at(at, soon.unwrap_or_else(Instant::now));
            assert_eq!(steps.viewer.shared.pressed().pop_front(), is_more.then_some(All));
            assert!(steps.viewer.typed_in().is_some());
        }
        let mut steps = Steps::new(Notes { bar: true });
        steps.hold(nth, beside);
        assert!(steps.offer(pastes) == all && steps.has_bar() == all.is_empty());
    }
}

/// On a phone Undo is offered as a search is cleared, or as the user comes to one that they cleared, until they type or
/// press anything else.
#[test]
fn a_search_that_was_cleared_has_a_clip() {
    use Clip::{Paste, Undo};
    let mut steps = Steps::new(Asked { text: Arc::new(Mutex::new("Peas".into())), field: Field::search });
    let touched = |steps: &Steps| steps.viewer.shared.touched.swap(false, Ordering::Relaxed);
    let undo = |steps: &mut Steps| {
        steps.press_clip(Undo);
        assert!(steps.clips().is_empty());
        assert_eq!(steps.viewer.shared.pressed().drain(..).collect::<Vec<_>>(), [Undo]);
        steps.keys(&[Key::Undo]);
    };
    steps.press(0);
    assert!(!touched(&steps));
    for (pastes, all) in [(false, &[Undo][..]), (true, &[Undo, Paste])] {
        steps.press(1);
        assert!(touched(&steps) && steps.written().text.is_empty());
        assert_eq!(steps.offer(pastes), all);
        undo(&mut steps);
        assert!(steps.written().text == "Peas" && !touched(&steps));
    }
    for types in [true, false] {
        steps.press(1);
        assert!(touched(&steps) && steps.offer(true) == [Undo, Paste]);
        if types { steps.keys(&[Key::Char('b')]) } else { steps.press(0) }
        assert!(steps.clips().is_empty() && !touched(&steps));
        steps.press(1);
        assert!(touched(&steps) && steps.offer(true) == [Undo, Paste]);
        undo(&mut steps);
    }
    steps.keys(&[Key::Escape]);
    steps.press(1);
    assert!(!touched(&steps) && steps.viewer.field().is_none());
    steps.press(0);
    assert!(touched(&steps) && steps.offer(true) == [Undo, Paste]);
}

/// Nor is it for what the phone's keyboard made of a text, which the phone undoes itself; nor in a password, whatever
/// went in there.
#[test]
fn what_the_phone_undoes_has_no_clip() {
    // The password was another by then, as by its app.
    for (field, was) in [(Field::search as fn(Field<_>) -> Field<_>, "Pe"), (Field::password, "P")] {
        let mut steps = Steps::new(Asked { text: Arc::new(Mutex::new("Pe".into())), field });
        let target = steps.target(0).0;
        steps.press(0);
        let written = Written { text: "Peas".into(), caret: 4, selected: 0 };
        steps.viewer.shared.edits().push_back((target, Some((was.into(), written))));
        steps.viewer.input(&mut steps.client, [Input::Edit], Instant::now()).unwrap();
        assert_eq!(steps.viewer.undoes(), was == "P");
        steps.press(0);
        assert!(!steps.viewer.shared.touched.load(Ordering::Relaxed));
        assert!(!steps.offer(true).contains(&Clip::Undo));
    }
}

/// They stay as long as anything is selected, and else go with the next thing that the user does, but not as the finger
/// only points. What is done on them with a finger is for nothing under them.
#[test]
fn clips_stay_with_what_is_selected() {
    let now = Instant::now();
    let select = |gaze: [f32; 2]| Input::Select { aim: Aim::from(gaze), keymap: None, at: now, holds: false };
    let swipe = |gaze| Input::Swipe { gaze, way: Way::Down, pressed: false };
    for beside in [false, true] {
        let steps = || {
            let mut steps = Steps::new(Notes { bar: true });
            steps.hold(2, beside);
            assert_eq!(steps.offer(true).len(), if beside { 2 } else { 4 });
            steps
        };
        let (on, bar) = (steps().in_field(2, true), steps().viewer.clips.unwrap().at[0].map(|at| at + 20.0));
        let does = [
            (Input::Gaze(Some(Aim::from(on))), true),
            (Input::Gaze(None), true),
            (swipe(bar), true),
            (Input::Swiped { gaze: bar, swipe: Swipe::Up }, true),
            (Input::Scroll(bar, 9.0), true),
            (swipe(on), !beside),
            (Input::Scroll(on, 0.0), !beside),
            (select(on), false),
            (faced(Key::Left), false),
            (Input::StopTyping, false),
        ];
        for (nth, (input, stays)) in does.into_iter().enumerate() {
            let mut steps = steps();
            assert_eq!(steps.viewer.aimed(Aim::from(bar)), Aimed::View(None));
            steps.gives(input);
            assert_eq!((!steps.clips().is_empty(), steps.has_bar()), (stays, !stays), "{beside} {nth}");
        }
    }
    // As all is selected by what the keyboard has, and then typed over.
    let mut steps = Steps::new(Notes { bar: true });
    steps.hold(2, false);
    let was = steps.written();
    steps.offer(true);
    let all = Written { selected: was.text.len(), caret: was.text.len(), ..was.clone() };
    let typed = Written { text: "p".into(), caret: 1, selected: 0 };
    for (from, to, clips) in [(was, all.clone(), 4), (all, typed, 0)] {
        steps.edits(from.text, to);
        assert_eq!(steps.clips().len(), clips);
    }
    // Nor are there any for a field that they type in no more.
    steps.gives(Input::Offer { target: steps.target(0).0, pastes: true });
    assert!(steps.clips().is_empty());
}

/// A message to write in the bar itself, over what sends it.
struct Writes;

impl App for Writes {
    type Message = String;

    fn view(&self, _context: &ViewContext) -> s4_rui::View<String> {
        let sends = view::column().child(panel::bar().unwrap()).child(view::field("peas and dill", |text| text));
        let sends = sends.child(view::column().grow(1.0)).button("Send", String::new());
        s4_rui::View::new(view::column().child(view::card().body(sends.grow(1.0)).build().grow(1.0)))
    }

    fn update(&mut self, _typed: String, _cx: &mut Cx<String>) {}
}

/// A bar that the user types in stays, and they are along the panel's edge that it reaches.
#[test]
fn clips_leave_a_bar_that_is_typed_in() {
    let mut steps = Steps::new(Writes);
    steps.hold(0, false);
    let target = steps.viewer.typed_in().unwrap();
    steps.gives(Input::Offer { target, pastes: true });
    let (view, [_, high]) = (&steps.viewer.shown.as_ref().unwrap().view, pixels(VIEWPORT));
    let ([_, [_, low]], [[_, top], [_, bottom]]) = (view.bar().unwrap(), steps.viewer.clips.as_ref().unwrap().at);
    assert_eq!([low, top, bottom], [high, high - BAR, high]);
    assert!(view.targets().iter().all(|(_, shows)| shows.is_some()));
}

/// An app with no bar has them along the lower edge, or the upper one if they type at that.
#[test]
fn clips_are_clear_of_the_field() {
    let mut steps = Steps::new(Notes { bar: false });
    steps.hold(2, false);
    let ([wide, high], [_, [_, below]]) = (pixels(VIEWPORT), steps.viewer.typed_on().unwrap());
    for (high, top) in [(high, high - BAR), (below.ceil(), 0.0)] {
        steps.viewer.size.pixel_height = high as u32;
        steps.offer(true);
        assert_eq!(steps.viewer.clips.as_ref().unwrap().at, [[0.0, top], [wide, top + BAR]]);
    }
}
