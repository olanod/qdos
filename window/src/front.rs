//! The shell as a window has it: apps' views, seen by the pointer in place of a gaze, whose
//! button is the glasses' select. The pointer beside the panels, or its other button anywhere,
//! pulls the ring of them round, as a swipe sideways does; it comes to rest at the nearest
//! that shows anything, where the keys go.

use std::{
    mem,
    process::Command,
    time::{Duration, Instant},
};

use panels::{Gaze, Key};
use qdos_shell::{
    Result, clock,
    scene::{PANELS, Scene, Shown, VIEWPORT},
    views::Views,
};
use rustix::time::ClockId;

use crate::{host::Host, look::Look};

/// The colour behind the panels: of an overcast sky, dark enough for the shell's lines beside
/// them, which are light.
const SKY: [f32; 4] = [0.30, 0.38, 0.39, 1.0];
/// How long after a swipe's last step the ring is still held where it is.
const HELD: Duration = Duration::from_millis(150);

pub struct Front {
    views: Views,
    _hosts: Vec<Host>,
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
    /// The views of `apps`, started, each named as its program is, in a window of `size`.
    pub fn new(apps: Vec<Command>, size: [u32; 2]) -> Result<Front> {
        let (mut views, mut hosts) = (Views::default(), Vec::new());
        for app in apps {
            let name = app.get_program().to_string_lossy().rsplit('/').next().unwrap_or_default().to_string();
            let (host, view) = Host::start(app)?;
            views.connect(&name, view);
            hosts.push(host);
        }
        let (look, now) = (Look::new(size), Instant::now());
        let (open, pointer) = ([false; PANELS], None);
        Ok(Front { views, _hosts: hosts, look, open, pointer, pulls: false, held: now, turned: 0.0, last: now })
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

    /// The pointer's button went down: its first, or the `other` one.
    pub fn press(&mut self, other: bool) {
        match self.pointed().filter(|_| !other) {
            Some((panel, gaze)) => {
                self.look.panel = panel;
                self.views.select(panel, gaze);
            }
            None => self.pulls = true,
        }
    }

    pub fn release(&mut self) {
        self.pulls = false;
    }

    /// The wheel turned, or fingers swiped, for what is under the pointer to move by so many
    /// of the window's pixels right and down.
    pub fn swipe(&mut self, [right, down]: [f32; 2]) {
        // One way at a time, as fingers never go quite straight.
        if right.abs() <= down.abs() {
            self.turned -= f64::from(down * self.look.grain());
        } else {
            self.look.pull(right * self.look.grain(), self.open);
            self.held = Instant::now() + HELD;
        }
    }

    /// How many of the window's pixels so many lines of a panel's text are.
    pub fn lines(&self, lines: f32) -> f32 {
        lines * VIEWPORT.pixel_height as f32 / VIEWPORT.rows as f32 / self.look.grain()
    }

    pub fn key(&mut self, key: Key) {
        self.views.key(self.look.panel, key);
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
mod tests {
    use super::*;
    use std::{
        env, fs,
        io::{BufRead, BufReader, BufWriter},
        os::fd::{FromRawFd, OwnedFd},
        path::Path,
        process::Stdio,
        ptr,
        sync::mpsc::{Receiver, channel},
        thread,
    };

    use qdos::{CONNECTION_FD, System};
    use qdos_shell::gpu::Gpu;
    use rustix::mm::{MapFlags, ProtFlags, mmap};
    use s4_conduit::s4_rui::{self, App, Cx, ListItem, ViewContext, view};

    use crate::look::tests::seen;

    const SIZE: [u32; 2] = [1280, 800];
    /// The longest an app takes to start, or to answer.
    const SOON: Duration = Duration::from_secs(20);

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

    /// Whether this process is that app, which it is as `rows` starts it.
    const IS_APP: &str = "QDOS_WINDOW_TEST_APP";

    #[test]
    fn an_app() {
        if env::var_os(IS_APP).is_some() {
            // SAFETY: `Host` starts it with its connection there.
            let connection = unsafe { OwnedFd::from_raw_fd(CONNECTION_FD) };
            // Until the window ends its connection.
            let _ = s4_conduit::serve(System::connect(connection).unwrap(), "shell", Rows);
        }
    }

    /// The app in a window, once it shows, and the rows that it says are pressed.
    fn rows() -> (Front, Receiver<u64>) {
        let mut app = Command::new(env::current_exe().unwrap());
        app.args(["--exact", "front::tests::an_app", "--nocapture"]).env(IS_APP, "").stdout(Stdio::piped());
        let mut front = Front::new(vec![app], SIZE).unwrap();
        let said = BufReader::new(front._hosts[0].process.stdout.take().unwrap());
        let (tell, told) = channel();
        thread::spawn(move || {
            for line in said.lines().map_while(std::result::Result::ok) {
                if let Some((_, row)) = line.split_once("pressed ") {
                    let _ = tell.send(row.parse().unwrap());
                }
            }
        });
        wait_for(&mut front);
        (front, told)
    }

    /// Waits until an app's view shows, and not only that it starts.
    fn wait_for(front: &mut Front) {
        let start = Instant::now();
        while !front.frame(|scene| scene.world.iter().any(|levels| levels.iter().any(|level| !level.solid.is_empty())))
        {
            assert!(start.elapsed() < SOON, "it does not show");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Presses what is at `at` on the first panel.
    fn click(front: &mut Front, at: [f32; 2]) {
        front.point(Some(seen(&front.look, SIZE, 0, at)));
        front.frame(|_| ());
        front.press(false);
        front.release();
    }

    /// An app in a process of its own is used by the mouse and the keys: a click presses what
    /// is under the pointer, the wheel scrolls it, and the keys go on from there. The process
    /// ends with the window.
    #[test]
    fn an_app_is_used_by_mouse_and_keys() {
        let (mut front, pressed) = rows();
        let line = VIEWPORT.pixel_height as f32 / VIEWPORT.rows as f32;
        let second = [200.0, 3.0 * line];
        click(&mut front, second);
        assert_eq!(pressed.recv_timeout(SOON), Ok(1));
        // Six rows, of two lines each.
        front.swipe([0.0, -front.lines(12.0)]);
        click(&mut front, second);
        assert_eq!(pressed.recv_timeout(SOON), Ok(7));
        front.key(Key::Down);
        front.key(Key::Enter);
        assert_eq!(pressed.recv_timeout(SOON), Ok(8));
        drop(front);
        assert!(pressed.recv_timeout(SOON).is_err(), "it ended");
    }

    /// The pointer beside the panels pulls the ring round, and on a panel does not. Let go of,
    /// it comes back to the one that shows.
    #[test]
    fn a_drag_pulls_the_ring() {
        let (mut front, _) = rows();
        for (from, pulls) in [([640.0, 400.0], false), ([2.0, 2.0], true)] {
            front.point(Some(from));
            front.press(false);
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

    /// The app whose program is in `QDOS_APP`, in windows of some sizes, for someone to look
    /// at: `pictures/window-<width>.png` in the target folder.
    #[test]
    #[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER, and an app's program in QDOS_APP"]
    fn a_window_is_drawn_as_pictures() {
        let [driver, app] = ["QDOS_VULKAN_DRIVER", "QDOS_APP"].map(|name| env::var_os(name).expect(name));
        let cards = fs::read_dir("/dev/dri").unwrap().flatten().map(|entry| entry.path());
        let card = cards.filter(|path| path.to_string_lossy().starts_with("/dev/dri/card")).min().expect("a card");
        let (card, gpu) = (rusty_drm::open(card).unwrap(), Gpu::open(Path::new(&driver), &panels::ATLAS).unwrap());
        let mut front = Front::new(vec![Command::new(app)], SIZE).unwrap();
        wait_for(&mut front);
        for [width, height] in [SIZE, [800, 600], [1920, 1080]] {
            front.resize([width, height]);
            let dumb = rusty_drm::create_dumb(&card, width, height).unwrap();
            let dmabuf = rusty_drm::export(&card, dumb.handle).unwrap();
            let (size, pitch) = (dumb.size as usize, dumb.pitch);
            // SAFETY: a shared mapping of the buffer, never unmapped.
            let map = unsafe { mmap(ptr::null_mut(), size, ProtFlags::READ, MapFlags::SHARED, &dmabuf, 0) }.unwrap();
            let mut target = gpu.target(dmabuf, dumb.size, width, height, pitch).unwrap();
            front.frame(|scene| gpu.draw(&mut target, scene)).unwrap();
            thread::sleep(Duration::from_millis(200));
            let rows = (0..height).flat_map(|y| (0..width).map(move |x| (y * pitch + x * 4) as usize));
            // SAFETY: within the mapping, the GPU done with it.
            let rgb = rows.flat_map(|at| [2, 1, 0].map(|c| unsafe { map.cast::<u8>().add(at + c).read_volatile() }));
            let pictures = env::current_exe().unwrap().ancestors().nth(3).unwrap().join("pictures");
            fs::create_dir_all(&pictures).unwrap();
            let file = fs::File::create(pictures.join(format!("window-{width}.png"))).unwrap();
            let mut png = png::Encoder::new(BufWriter::new(file), width, height);
            png.set_color(png::ColorType::Rgb);
            png.write_header().unwrap().write_image_data(&rgb.collect::<Vec<_>>()).unwrap();
        }
    }
}
