//! The shell as a window has it: apps' views, seen by the pointer in place of a gaze, whose
//! button is the glasses' select. The pointer beside the panels, or its other button anywhere,
//! pulls the ring of them round, as a swipe sideways does; it comes to rest at the nearest
//! that shows anything, where the keys go.

use std::{
    mem,
    os::fd::OwnedFd,
    time::{Duration, Instant},
};

use panels::{Gaze, Key};
use qdos_shell::{
    clock,
    scene::{PANELS, Scene, Shown, VIEWPORT},
    views::Views,
};
use rustix::time::ClockId;

use crate::look::Look;

/// The colour behind the panels: of an overcast sky, dark enough for the shell's lines beside
/// them, which are light.
const SKY: [f32; 4] = [0.30, 0.38, 0.39, 1.0];
/// How long after a swipe's last step the ring is still held where it is.
const HELD: Duration = Duration::from_millis(150);

pub struct Front {
    views: Views,
    look: Look,
    /// The panels that show anything.
    open: [bool; PANELS],
    /// Where the pointer is in the window, from its top left, if it is; whether it pulls the
    /// ring; and until when a swipe holds it.
    pointer: Option<[f32; 2]>,
    pulls: bool,
    held: Instant,
    /// How far the wheel turned since the last frame, in a panel's pixels.
    turned: f64,
    /// When the last frame was.
    last: Instant,
}

impl Front {
    /// A window of `size`, with no views yet.
    pub fn new(size: [u32; 2]) -> Front {
        let now = Instant::now();
        Front {
            views: Views::for_pointer(),
            look: Look::new(size),
            open: [false; PANELS],
            pointer: None,
            pulls: false,
            held: now,
            turned: 0.0,
            last: now,
        }
    }

    /// Shows the view of the app `name`, over its conduit `view`.
    pub fn connect(&mut self, name: &str, view: OwnedFd) {
        self.views.connect(name, view);
    }

    pub fn resize(&mut self, size: [u32; 2]) {
        self.look.resize(size);
    }

    /// The pointer moved to `at`, or left the window.
    pub fn point(&mut self, at: Option<[f32; 2]>) {
        if let (true, Some([was, _]), Some([is, _])) = (self.pulls, self.pointer, at) {
            self.look.pull((is - was) * self.look.grain(), self.open);
        }
        self.pointer = at;
    }

    /// The pointer's button went down.
    pub fn press(&mut self) {
        match self.pointed() {
            Some((panel, gaze)) => {
                self.look.panel = panel;
                self.views.select(panel, gaze);
            }
            None => self.grab(),
        }
    }

    /// The pointer pulls the ring, wherever it is, until the `release`.
    pub fn grab(&mut self) {
        self.pulls = true;
    }

    pub fn release(&mut self) {
        self.pulls = false;
    }

    /// The wheel turned by so many lines of a panel's text, down or, if negative, up.
    pub fn wheel(&mut self, lines: f32) {
        self.turned += f64::from(lines * VIEWPORT.pixel_height as f32 / VIEWPORT.rows as f32);
    }

    /// Fingers swiped, for what is under the pointer to move by so many of the window's pixels
    /// right and down.
    pub fn swipe(&mut self, [right, down]: [f32; 2]) {
        // One way at a time, as fingers never go quite straight.
        if right.abs() <= down.abs() {
            self.turned -= f64::from(down * self.look.grain());
        } else {
            self.look.pull(right * self.look.grain(), self.open);
            self.held = Instant::now() + HELD;
        }
    }

    /// A press of `key`, or a `repeat` of it.
    pub fn key(&mut self, key: Key, repeat: bool) {
        self.views.key(self.look.panel, key, repeat);
    }

    /// Gives `draw` what the window shows now.
    pub fn frame<T>(&mut self, draw: impl FnOnce(&Scene) -> T) -> T {
        let since = mem::replace(&mut self.last, Instant::now());
        if !self.pulls && self.last >= self.held {
            self.look.turn((self.last - since).as_secs_f32());
        }
        let on = self.pointed().filter(|_| !self.pulls);
        let (panel, gaze) = on.map_or((self.look.panel, None), |(panel, gaze)| (panel, Some(gaze)));
        self.views.gaze(panel, gaze);
        let turned = mem::take(&mut self.turned);
        if let Some(gaze) = gaze.filter(|_| turned != 0.0) {
            self.views.scroll(panel, gaze, turned);
        }
        let shown = self.views.shown();
        self.open = shown.each_ref().map(Option::is_some);
        draw(&self.scene(&shown))
    }

    fn scene<'a>(&self, shown: &'a [Option<Shown>; PANELS]) -> Scene<'a> {
        let now = clock(ClockId::Monotonic);
        let scene = Scene::new(now, self.look.orientation(), self.look.fov(), None, shown);
        Scene { background: SKY, reticle: false, ..scene }
    }

    /// The panel under the pointer, of those that show anything, and where on it.
    fn pointed(&self) -> Option<(usize, Gaze)> {
        let at = self.pointer?;
        (0..PANELS).filter(|&panel| self.open[panel]).find_map(|panel| Some((panel, self.look.gaze(at, panel)?)))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{
        env,
        io::{BufRead, BufReader, pipe},
        os::fd::FromRawFd,
        process::Command,
        sync::mpsc::{Receiver, RecvTimeoutError, channel},
        thread,
    };

    use qdos::{CONNECTION_FD, System};
    use qdos_shell::scene::Level;
    use s4_conduit::s4_rui::{self, App, Cx, ListItem, ViewContext, view};

    use crate::{apps::Apps, look::tests::seen};

    /// The size of a window that shows one panel, and of one that shows those beside it too.
    const SIZE: [u32; 2] = [1280, 800];
    const WIDE: [u32; 2] = [3200, 800];
    /// The longest an app takes to start, or to answer.
    pub const SOON: Duration = Duration::from_secs(20);

    /// A list, which says which row is pressed.
    struct Rows;

    impl App for Rows {
        type Message = u64;

        fn view(&self, _: &ViewContext) -> s4_rui::View<u64> {
            let rows = (0..40).map(|row| ListItem::new(format!("row {row}"))).collect();
            s4_rui::View::new(view::list(rows, std::convert::identity).build())
        }

        fn update(&mut self, row: u64, _: &mut Cx<u64>) {
            println!("pressed {row}");
        }
    }

    /// Set if this process is that app, to what it does as its connection ends.
    const IS_APP: &str = "QDOS_WINDOW_TEST_APP";

    /// This program as the app, which then `ends`, or `stays`.
    pub fn app(then: &str) -> Command {
        let mut app = Command::new(env::current_exe().unwrap());
        app.args(["--exact", "front::tests::an_app", "--nocapture"]).env(IS_APP, then);
        app
    }

    /// No test, but the app, as `app` starts it.
    #[test]
    fn an_app() {
        if let Some(then) = env::var_os(IS_APP) {
            // SAFETY: `Apps` starts it with its connection there.
            let connection = unsafe { OwnedFd::from_raw_fd(CONNECTION_FD) };
            // Until the window ends its connection, which it may have before this.
            if let Ok(system) = System::connect(connection) {
                let _ = s4_conduit::serve(system, "shell", Rows);
            }
            if then == "stays" {
                thread::sleep(Duration::from_secs(3600));
            }
        }
    }

    /// As many of the app as there are `names`, in a window of `size`, once they show; and the
    /// rows that each says are pressed.
    fn rows<const N: usize>(names: [&str; N], size: [u32; 2]) -> (Front, Apps, [Receiver<u64>; N]) {
        let (mut front, mut apps) = (Front::new(size), Apps::default());
        let told = names.map(|name| {
            let (said, stdout) = pipe().unwrap();
            let mut app = app("ends");
            app.stdout(stdout);
            front.connect(name, apps.start(name, app).unwrap());
            let (tell, told) = channel();
            thread::spawn(move || {
                for line in BufReader::new(said).lines().map_while(std::result::Result::ok) {
                    if let Some((_, row)) = line.split_once("pressed ") {
                        let _ = tell.send(row.parse().unwrap());
                    }
                }
            });
            told
        });
        let start = Instant::now();
        // Those that only start have no surface yet.
        let shows = |levels: &&&[Level]| levels.iter().any(|level| !level.solid.is_empty());
        while front.frame(|scene| scene.world.iter().filter(shows).count()) < N {
            assert!(start.elapsed() < SOON, "they do not show");
            thread::sleep(Duration::from_millis(5));
        }
        (front, apps, told)
    }

    /// How far down the panel the middle of the `nth` row that shows is.
    fn row(nth: f32) -> [f32; 2] {
        [200.0, (2.0 * nth + 1.0) * VIEWPORT.pixel_height as f32 / VIEWPORT.rows as f32]
    }

    /// Presses what is at `at` on `panel`, in a window of `size`.
    fn click(front: &mut Front, size: [u32; 2], panel: usize, at: [f32; 2]) {
        front.point(Some(seen(&front.look, size, panel, at)));
        front.frame(|_| ());
        front.press();
        front.release();
    }

    /// An app in a process of its own is used by the mouse and the keys: a click presses what
    /// is under the pointer, the wheel scrolls it, and the keys go on from there. The process
    /// ends with the window.
    #[test]
    fn an_app_is_used_by_mouse_and_keys() {
        let (mut front, apps, [pressed]) = rows(["rows"], SIZE);
        click(&mut front, SIZE, 0, row(1.0));
        assert_eq!(pressed.recv_timeout(SOON), Ok(1));
        // Six rows, of two lines each.
        front.wheel(12.0);
        click(&mut front, SIZE, 0, row(1.0));
        assert_eq!(pressed.recv_timeout(SOON), Ok(7));
        front.key(Key::Down, false);
        front.key(Key::Enter, false);
        assert_eq!(pressed.recv_timeout(SOON), Ok(8));
        drop((front, apps));
        assert_eq!(pressed.recv_timeout(SOON), Err(RecvTimeoutError::Disconnected), "it ended");
    }

    /// Of two apps, a click on either is for that one, which turns to be ahead, and so are the
    /// keys from then on.
    #[test]
    fn the_app_clicked_has_the_keys() {
        let (mut front, _apps, pressed) = rows(["one", "two"], WIDE);
        let beside = (1..PANELS).find(|&panel| front.open[panel]).unwrap();
        for (app, panel) in [(0, 0), (1, beside), (0, 0)] {
            click(&mut front, WIDE, panel, row(1.0));
            assert_eq!(pressed[app].recv_timeout(SOON), Ok(1));
            for (key, row) in [(Key::Down, 2), (Key::Up, 1)] {
                front.key(key, false);
                front.key(Key::Enter, false);
                assert_eq!(pressed[app].recv_timeout(SOON), Ok(row), "{app}");
            }
            front.last -= Duration::from_secs(5);
            front.frame(|_| ());
            let [x, _] = seen(&front.look, WIDE, panel, [VIEWPORT.pixel_width as f32 / 2.0, 0.0]);
            assert!((x - WIDE[0] as f32 / 2.0).abs() < 1.0, "{app}: {x}");
        }
        assert!(pressed.iter().all(|pressed| pressed.try_recv().is_err()));
    }

    /// The pointer beside the panels pulls the ring round, and on a panel does not. Let go of,
    /// it comes back to the one that shows.
    #[test]
    fn a_drag_pulls_the_ring() {
        let (mut front, _apps, _) = rows(["rows"], SIZE);
        for (from, pulls) in [([640.0, 400.0], false), ([2.0, 2.0], true)] {
            front.point(Some(from));
            front.press();
            front.point(Some([from[0] + 300.0, from[1]]));
            front.frame(|_| ());
            let [_, _, z] = front.look.orientation().rotate([0.0, 0.0, -1.0]);
            assert_eq!(z > -0.9999, pulls, "{from:?}: {z}");
            front.release();
        }
        front.last -= Duration::from_secs(5);
        front.frame(|_| ());
        assert!(front.look.orientation().rotate([0.0, 0.0, -1.0])[2] < -0.9999);
    }
}
