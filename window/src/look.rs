//! How a window sees the ring of panels: from its middle, as an eye that keeps level, with a
//! view that fits a panel into the window whatever its size. What the pointer is on is what
//! the eye would look at there.

use std::f32::consts::{PI, TAU};

use glasses::{NECK, Quat};
use qdos_shell::scene::{self, PANELS, VIEWPORT};

/// The least there is around a panel, in its pixels: either side of it; and above it, where
/// the name of its app is, and below.
const AROUND: [f32; 2] = [32.0, 76.0];
/// How fast the eye turns to the panel it faces: how much of the way is left after a second,
/// as a power of e.
const TURNS: f32 = 10.0;
/// How near it is to where it turns once it is there, in radians: a fraction of a pixel.
const THERE: f32 = 1e-4;

#[derive(Clone, Copy, PartialEq)]
pub struct Look {
    /// The window's size, in its pixels.
    size: [f32; 2],
    /// How far the eye has turned left, and the panel it faces, or is turning to.
    yaw: f32,
    pub panel: usize,
}

impl Look {
    pub fn new(size: [u32; 2]) -> Look {
        Look { size: size.map(|side| side.max(1) as f32), yaw: 0.0, panel: 0 }
    }

    pub fn resize(&mut self, size: [u32; 2]) {
        self.size = Look::new(size).size;
    }

    pub fn orientation(&self) -> Quat {
        Quat::from_rotation_vector([0.0, self.yaw, 0.0])
    }

    /// The field of view across the window's diagonal: as much as shows a panel and what is
    /// `AROUND` it, in the window's height or, if that is less, in its width.
    pub fn fov(&self) -> f32 {
        let [width, height] = self.size;
        2.0 * (self.half_height() * width.hypot(height) / height).atan()
    }

    /// How high the upper half of the window is at a distance of 1.
    fn half_height(&self) -> f32 {
        let (panel, [width, height]) = (scene::panel(0, VIEWPORT), self.size);
        let [left, top, _] = panel.top_left;
        let [half_width, half_height] = [AROUND[0] * panel.pixel - left, AROUND[1] * panel.pixel + top];
        half_height.max(half_width * height / width) / distance()
    }

    /// How many of a panel's pixels one of the window's is, in the middle of both.
    pub fn grain(&self) -> f32 {
        2.0 * self.half_height() * distance() / scene::panel(0, VIEWPORT).pixel / self.size[1]
    }

    /// Where on `panel` the point `at` of the window is, from its top left, if it is on it.
    pub fn gaze(&self, [x, y]: [f32; 2], panel: usize) -> Option<[f32; 2]> {
        let [width, height] = self.size;
        // From the middle, in halves of the window's height.
        let [right, up] = [(2.0 * x - width) / height, (height - 2.0 * y) / height];
        scene::gaze_towards(self.orientation(), [right, up, -1.0 / self.half_height()], panel, VIEWPORT)
    }

    /// Turns the eye as if the panels were pulled right by so many of their pixels, to face
    /// the nearest that is `open`.
    pub fn pull(&mut self, right: f32, open: [bool; PANELS]) {
        self.face(self.yaw + right * scene::panel(0, VIEWPORT).pixel / distance());
        let off = |&panel: &usize| self.off(panel).abs();
        self.panel = (0..PANELS).filter(|&panel| open[panel]).min_by(|a, b| off(a).total_cmp(&off(b))).unwrap_or(0);
    }

    /// Turns the eye on to the panel it is to face, `seconds` after it last did.
    pub fn turn(&mut self, seconds: f32) {
        self.face(self.yaw + self.off(self.panel) * (1.0 - (-TURNS * seconds).exp()));
        if self.rests() {
            self.face(self.yaw + self.off(self.panel));
        }
    }

    /// Turns the eye to `yaw`, which is kept within a turn: after many the same way round, the
    /// last steps to a panel would be too small to add.
    fn face(&mut self, yaw: f32) {
        self.yaw = yaw.rem_euclid(TAU);
    }

    /// Whether the eye faces its panel, and need not turn.
    pub fn rests(&self) -> bool {
        self.off(self.panel).abs() < THERE
    }

    /// Whether any of `panel` may show, with all the room that is its own in the ring.
    pub fn sees(&self, panel: usize) -> bool {
        let half_width = self.half_height() * self.size[0] / self.size[1];
        self.off(panel).abs() < half_width.atan() + PI / PANELS as f32
    }

    /// How far left the middle of `panel` is of where the eye looks.
    fn off(&self, panel: usize) -> f32 {
        (panel as f32 * TAU / PANELS as f32 - self.yaw + PI).rem_euclid(TAU) - PI
    }
}

/// How far the eye is from the middle of the panel it faces.
fn distance() -> f32 {
    NECK.to_eye[2] - scene::panel(0, VIEWPORT).top_left[2]
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::time::Duration;

    use panels::{Quad, SOLID};
    use qdos_shell::scene::{Scene, placed};

    const SIZES: [[u32; 2]; 4] = [[1280, 800], [800, 600], [3840, 1080], [600, 1200]];

    /// Where the window of `size` shows the point `at` of `panel`, as it is drawn.
    pub fn seen(look: &Look, size: [u32; 2], panel: usize, at: [f32; 2]) -> [f32; 2] {
        let nothing = [const { None }; PANELS];
        let scene = Scene::new(Duration::ZERO, look.orientation(), look.fov(), None, &nothing);
        let quad = Quad { rect: [at; 2], slant: [0.0; 2], uv: SOLID, color: [0; 4] };
        let [x, y, z] = placed(panel, VIEWPORT, &[quad])[0].at;
        let clip = scene.eyes(size)[0].world;
        let [x, y, _, w] = [0, 1, 2, 3].map(|n| clip[0][n] * x + clip[1][n] * y + clip[2][n] * z + clip[3][n]);
        [(1.0 + x / w) / 2.0 * size[0] as f32, (1.0 - y / w) / 2.0 * size[1] as f32]
    }

    /// The pointer is on what is drawn under it, on a panel aside too, in a window of any shape.
    #[test]
    fn the_pointer_is_on_what_it_covers() {
        for size in SIZES {
            for (pull, panel) in [(0.0, 0), (900.0, 0), (900.0, 1)] {
                let mut look = Look::new(size);
                look.pull(pull, [true; PANELS]);
                for at in [[1.0, 1.0], [700.0, 300.0], [1290.0, 860.0]] {
                    let gaze = look.gaze(seen(&look, size, panel, at), panel).unwrap();
                    assert!(gaze.iter().zip(at).all(|(is, at)| (is - at).abs() < 0.5), "{size:?} {at:?}: {gaze:?}");
                }
            }
        }
    }

    /// The panel faced, and its app's name above it, fit into a window of any shape, and fill
    /// it one way.
    #[test]
    fn a_panel_fits_the_window() {
        let [width, height] = [VIEWPORT.pixel_width, VIEWPORT.pixel_height].map(|side| side as f32);
        for size in SIZES {
            let look = Look::new(size);
            let [left, top] = seen(&look, size, 0, [-AROUND[0], -AROUND[1]]);
            let [right, bottom] = seen(&look, size, 0, [width + AROUND[0], height + AROUND[1]]);
            assert!(left > -0.5 && top > -0.5, "{size:?}: {left} {top}");
            assert!(left.abs() < 0.5 || top.abs() < 0.5, "{size:?}: {left} {top}");
            assert!(right < size[0] as f32 + 0.5 && bottom < size[1] as f32 + 0.5);
            // What the pointer moves by, the panel does.
            let [from, to] = [600.0, 700.0].map(|x| seen(&look, size, 0, [x, height / 2.0])[0]);
            assert!(((to - from) * look.grain() - 100.0).abs() < 0.5, "{size:?}: {}", look.grain());
        }
    }

    /// What the eye sees of the ring is all that shows in the window, and not all of the ring.
    #[test]
    fn the_eye_sees_the_panels_that_show() {
        let [width, height] = [VIEWPORT.pixel_width, VIEWPORT.pixel_height].map(|side| side as f32);
        for size in SIZES {
            for pull in [0.0, 500.0, 900.0] {
                let mut look = Look::new(size);
                look.pull(pull, [true; PANELS]);
                let across = |panel| [0.0, width].map(|x| seen(&look, size, panel, [x, height / 2.0])[0]);
                let shows = |panel| across(panel).iter().any(|x| (0.0..size[0] as f32).contains(x));
                // Those that are not behind the eye.
                for panel in [6, 7, 0, 1, 2] {
                    assert!(look.sees(panel) || !shows(panel), "{size:?} {pull}: {panel}");
                }
                assert!(!look.sees(4), "{size:?} {pull}");
            }
        }
        assert!(!Look::new([1280, 800]).sees(1));
    }

    /// However many times it went round, the eye still comes to rest right ahead of a panel.
    #[test]
    fn the_eye_comes_to_rest_after_many_turns() {
        for pull in [5000.0, -5000.0] {
            let mut look = Look::new([1280, 800]);
            (0..400).for_each(|_| look.pull(pull, [true; PANELS]));
            (0..500).for_each(|_| look.turn(1.0 / 144.0));
            assert!(look.rests(), "{pull}: {}", look.off(look.panel));
        }
    }

    /// Pulled aside, the eye comes back to the panel it left, or goes on to the next that shows
    /// anything once it is nearer.
    #[test]
    fn the_eye_comes_to_rest_on_what_shows() {
        let mut open = [false; PANELS];
        (open[0], open[2]) = (true, true);
        let mut look = Look::new([1280, 800]);
        for (pull, panel) in [(1000.0, 0), (3000.0, 2), (-3000.0, 0), (-5000.0, 0)] {
            look.pull(pull, open);
            assert_eq!(look.panel, panel, "{pull}");
            (0..100).for_each(|_| look.turn(1.0 / 60.0));
            let middle = [VIEWPORT.pixel_width, VIEWPORT.pixel_height].map(|side| side as f32 / 2.0);
            let gaze = look.gaze([640.0, 400.0], panel).unwrap();
            assert!(gaze.iter().zip(middle).all(|(at, middle)| (at - middle).abs() < 1.0), "{gaze:?}");
            assert!(look.rests());
        }
    }
}
