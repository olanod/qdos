//! How a window sees the ring of panels: from its middle, as an eye that keeps level, with a
//! view that fits a panel into the window whatever its size. What the pointer is on is what
//! the eye would look at there.
//!
//! A panel at the side stands at the right of a wide window, and below in a high one. The eye faces
//! it as any other, but the picture is shifted, as by a lens, and so is that of the world, whose
//! middle is that of what is free.

use std::{
    array,
    f32::consts::{PI, TAU},
};

use glasses::{NECK, Quat};
use panels::MARGIN;
use qdos_shell::scene::{self, PANELS, VIEWPORT, pixels, sized};
use s4_conduit::s4_protocol::Viewport;

/// The least there is around a panel in the middle, in its pixels: either side of it; and above
/// it, where the name of its app is, and below.
const AROUND: [f32; 2] = [32.0, 76.0];
/// The size of the panel at the side of a wide window, and of that below in a high one.
const SIDE: Viewport = sized([600, 960]);
const BELOW: Viewport = sized([600, 700]);
/// What is free around the surface of the first, of the window's height, and of the second, of its
/// width; and how much of the height the second takes at most.
const FREE_SIDE: f32 = 0.03;
const FREE_BELOW: f32 = 0.02;
const MOST: f32 = 0.55;
/// How many times as wide as high a window gets before a panel below goes back to the side. It came
/// down once the window was higher than wide.
const WIDE: f32 = 1.1;
/// How fast the eye turns to the panel it faces, and a panel goes to the side: how much of the way
/// is left after a second, as a power of e.
const TURNS: f32 = 10.0;
/// How near it is to where it turns once it is there, in radians: a fraction of a pixel.
const THERE: f32 = 1e-4;

#[derive(Clone, Copy, PartialEq)]
pub struct Look {
    /// The window's size, in its pixels, and whether it is a high one.
    size: [f32; 2],
    high: bool,
    /// How far the eye has turned left, and the panel it faces, or is turning to.
    yaw: f32,
    pub panel: usize,
    /// The size of that panel, if it is at the side.
    at_side: Option<Viewport>,
    /// Where things show, or are on their way from.
    fit: Fit,
}

/// Where in the window things show.
#[derive(Clone, Copy, PartialEq)]
struct Fit {
    /// How many of the window's pixels one of a panel's is, in the middle of the panel faced.
    scale: f32,
    /// Where that middle is, and where that of the world is, from the window's top left.
    middle: [f32; 2],
    world: [f32; 2],
}

impl Fit {
    /// This, so large a `part` of the way to `there`.
    fn towards(self, there: Fit, part: f32) -> Fit {
        let go = |from: f32, to: f32| from + (to - from) * part;
        Fit {
            scale: go(self.scale, there.scale),
            middle: array::from_fn(|i| go(self.middle[i], there.middle[i])),
            world: array::from_fn(|i| go(self.world[i], there.world[i])),
        }
    }

    /// Whether nothing shows further than a fraction of a pixel from where it does in `other`.
    fn is_near(self, other: Fit) -> bool {
        let near = |a: [f32; 2], b: [f32; 2]| (0..2).all(|i| (a[i] - b[i]).abs() < 0.2);
        near(self.middle, other.middle)
            && near(self.world, other.world)
            && (self.scale - other.scale).abs() * pixels(VIEWPORT)[0] < 0.2
    }
}

impl Look {
    pub fn new(size: [u32; 2]) -> Look {
        let nowhere = Fit { scale: 1.0, middle: [0.0; 2], world: [0.0; 2] };
        let mut look = Look { size: [1.0; 2], high: false, yaw: 0.0, panel: 0, at_side: None, fit: nowhere };
        look.resize(size);
        look
    }

    pub fn resize(&mut self, size: [u32; 2]) {
        self.size = size.map(|side| side.max(1) as f32);
        let [width, height] = self.size;
        self.high = if self.high { width < WIDE * height } else { width < height };
        self.fit = self.fitted();
    }

    /// The size a panel at the side is to have in this window.
    pub fn side(&self) -> Viewport {
        if self.high { BELOW } else { SIDE }
    }

    /// The panel that the eye faces is `at_side`, with this size, or not. It goes there, or back, as
    /// the eye turns, unless it is to be there `at_once`; one that is there has its new size at once.
    pub fn stands(&mut self, at_side: Option<Viewport>, at_once: bool) {
        let stays = self.rests() && self.at_side.is_some() == at_side.is_some();
        self.at_side = at_side;
        if at_once || stays {
            self.fit = self.fitted();
        }
    }

    /// Where things are to show with the panel that the eye faces: all of it with what is `AROUND` it,
    /// in the middle; or if it is at the side, as large as it may be there.
    fn fitted(&self) -> Fit {
        let ([width, height], middle) = (self.size, self.size.map(|side| side / 2.0));
        let Some([across, down]) = self.at_side.map(|size| pixels(size).map(|side| side + 2.0 * MARGIN)) else {
            let [across, down] = pixels(VIEWPORT);
            let scale = (width / (across + 2.0 * AROUND[0])).min(height / (down + 2.0 * AROUND[1]));
            return Fit { scale, middle, world: middle };
        };
        if self.high {
            let free = FREE_BELOW * width;
            let scale = ((width - 2.0 * free) / across).min(MOST * height / down);
            let top = height - free - scale * down;
            Fit { scale, middle: [middle[0], top + scale * down / 2.0], world: [middle[0], top / 2.0] }
        } else {
            let free = FREE_SIDE * height;
            let scale = (height - 2.0 * free) / down;
            let left = width - free - scale * across;
            Fit { scale, middle: [left + scale * across / 2.0, middle[1]], world: [left / 2.0, middle[1]] }
        }
    }

    /// How far the picture of the panels is shifted, and that of the world (`Scene::shift`).
    pub fn shifts(&self) -> [[f32; 2]; 2] {
        let [width, height] = self.size;
        [self.fit.middle, self.fit.world].map(|[x, y]| [2.0 * x / width - 1.0, 1.0 - 2.0 * y / height])
    }

    /// Where the middle of the marker is (`Scene::marker`): at the top, in the middle of what is free,
    /// wherever the panels are, in the room that there is above the surface of a panel in the middle.
    pub fn marker(&self) -> [f32; 2] {
        let Fit { middle, world, .. } = self.fit;
        [(world[0] - middle[0]) * self.grain(), middle[1] * self.grain() - (AROUND[1] - MARGIN) / 2.0]
    }

    pub fn orientation(&self) -> Quat {
        Quat::from_rotation_vector([0.0, self.yaw, 0.0])
    }

    /// The field of view across the window's diagonal, with nothing shifted.
    pub fn fov(&self) -> f32 {
        let [width, height] = self.size;
        2.0 * (self.half_height() * width.hypot(height) / height).atan()
    }

    /// How high the upper half of the window is at a distance of 1.
    fn half_height(&self) -> f32 {
        self.size[1] / 2.0 * self.grain() * pixel()
    }

    /// How many of a panel's pixels one of the window's is, on the panel faced.
    pub fn grain(&self) -> f32 {
        1.0 / self.fit.scale
    }

    /// Where on `panel`, of this `size`, the point `at` of the window is, from its top left, if it
    /// is on it.
    pub fn gaze(&self, [x, y]: [f32; 2], panel: usize, size: Viewport) -> Option<[f32; 2]> {
        let ([middle_x, middle_y], grain) = (self.fit.middle, self.grain() * pixel());
        let look = [(x - middle_x) * grain, (middle_y - y) * grain, -1.0];
        scene::gaze_towards(self.orientation(), look, panel, size)
    }

    /// Turns the eye as if the panels were pulled right by so many of their pixels, to face
    /// the nearest that is `open`.
    pub fn pull(&mut self, right: f32, open: [bool; PANELS]) {
        self.face(self.yaw + right * pixel());
        let off = |&panel: &usize| self.off(panel).abs();
        self.panel = (0..PANELS).filter(|&panel| open[panel]).min_by(|a, b| off(a).total_cmp(&off(b))).unwrap_or(0);
    }

    /// Turns the eye on to the panel it is to face, `seconds` after it last did, which goes to where
    /// it is to show meanwhile.
    pub fn turn(&mut self, seconds: f32) {
        let (part, fitted) = (1.0 - (-TURNS * seconds).exp(), self.fitted());
        self.face(self.yaw + self.off(self.panel) * part);
        self.fit = self.fit.towards(fitted, part);
        if self.faces() && self.fit.is_near(fitted) {
            self.face(self.yaw + self.off(self.panel));
            self.fit = fitted;
        }
    }

    /// Turns the eye to `yaw`, which is kept within a turn: after many the same way round, the
    /// last steps to a panel would be too small to add.
    fn face(&mut self, yaw: f32) {
        self.yaw = yaw.rem_euclid(TAU);
    }

    /// Whether the eye faces its panel, and that is where it is to show.
    pub fn rests(&self) -> bool {
        self.faces() && self.fit == self.fitted()
    }

    fn faces(&self) -> bool {
        self.off(self.panel).abs() < THERE
    }

    /// Whether any of `panel` may show, with all the room that is its own in the ring: only as the
    /// ring turns, if the panel faced is at the side.
    pub fn sees(&self, panel: usize) -> bool {
        if self.at_side.is_some() && self.rests() {
            return panel == self.panel;
        }
        let (off, middle) = (self.off(panel), self.fit.middle[0]);
        let to_edge = if off > 0.0 { middle } else { self.size[0] - middle };
        off.abs() < (to_edge * self.grain() * pixel()).atan() + PI / PANELS as f32
    }

    /// How far left the middle of `panel` is of where the eye looks.
    fn off(&self, panel: usize) -> f32 {
        (panel as f32 * TAU / PANELS as f32 - self.yaw + PI).rem_euclid(TAU) - PI
    }
}

/// How large a panel's pixel is, as large as it looks from the eye that faces it, at a distance of 1.
fn pixel() -> f32 {
    let panel = scene::panel(0, VIEWPORT);
    panel.pixel / (NECK.to_eye[2] - panel.top_left[2])
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::time::Duration;

    use panels::{Quad, SOLID};
    use qdos_shell::{
        scene::{Scene, placed},
        voice::MARKER_WIDTH,
    };

    const SIZES: [[u32; 2]; 4] = [[1280, 800], [800, 600], [3840, 1080], [600, 1200]];

    /// Where a `window` of that size shows the point `at` of `panel`, of this `size`, as it is drawn.
    pub fn seen(look: &Look, window: [u32; 2], panel: usize, size: Viewport, at: [f32; 2]) -> [f32; 2] {
        let nothing = [const { None }; PANELS];
        let [shift, shift_behind] = look.shifts();
        let scene = Scene::new(Duration::ZERO, look.orientation(), look.fov(), None, &nothing);
        let scene = Scene { shift, shift_behind, ..scene };
        let quad = Quad { rect: [at; 2], slant: [0.0; 2], uv: SOLID, color: [0; 4] };
        let [x, y, z] = placed(panel, size, &[quad])[0].at;
        let clip = scene.eyes(window)[0].world;
        let [x, y, _, w] = [0, 1, 2, 3].map(|n| clip[0][n] * x + clip[1][n] * y + clip[2][n] * z + clip[3][n]);
        [(1.0 + x / w) / 2.0 * window[0] as f32, (1.0 - y / w) / 2.0 * window[1] as f32]
    }

    /// The pointer is on what is drawn under it, on a panel aside too, in a window of any shape.
    #[test]
    fn the_pointer_is_on_what_it_covers() {
        for size in SIZES {
            for (pull, panel) in [(0.0, 0), (900.0, 0), (900.0, 1)] {
                let mut look = Look::new(size);
                look.pull(pull, [true; PANELS]);
                for at in [[1.0, 1.0], [700.0, 300.0], [1290.0, 860.0]] {
                    let gaze = look.gaze(seen(&look, size, panel, VIEWPORT, at), panel, VIEWPORT).unwrap();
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
            let [left, top] = seen(&look, size, 0, VIEWPORT, [-AROUND[0], -AROUND[1]]);
            let [right, bottom] = seen(&look, size, 0, VIEWPORT, [width + AROUND[0], height + AROUND[1]]);
            assert!(left > -0.5 && top > -0.5, "{size:?}: {left} {top}");
            assert!(left.abs() < 0.5 || top.abs() < 0.5, "{size:?}: {left} {top}");
            assert!(right < size[0] as f32 + 0.5 && bottom < size[1] as f32 + 0.5);
            // What the pointer moves by, the panel does.
            let [from, to] = [600.0, 700.0].map(|x| seen(&look, size, 0, VIEWPORT, [x, height / 2.0])[0]);
            assert!(((to - from) * look.grain() - 100.0).abs() < 0.5, "{size:?}: {}", look.grain());
        }
    }

    /// The panel at the side stands at the right of a wide window, and below in a high one, clear of
    /// its edges; the middle of what it leaves free is that of the world, and each corner of it is under
    /// the pointer that is drawn over it.
    #[test]
    fn a_panel_stands_at_the_side_or_below() {
        for (size, [left, top, right, bottom]) in [
            ([1280, 800], [772.5, 24.0, 1256.0, 776.0]),
            ([400, 850], [8.0, 398.5, 392.0, 842.0]),
            // Not over all of the width, where that would take more of the height.
            ([720, 1280], [55.0, 561.5, 665.0, 1265.5]),
            ([3840, 1080], [3155.0, 32.5, 3807.5, 1047.5]),
        ] {
            let mut look = Look::new(size);
            let side = look.side();
            look.stands(Some(side), true);
            assert!(look.rests() && !look.sees(1));
            let [across, down] = pixels(side);
            for (at, shows) in [([-MARGIN; 2], [left, top]), ([across + MARGIN, down + MARGIN], [right, bottom])] {
                let is = seen(&look, size, 0, side, at);
                assert!(is.iter().zip(shows).all(|(is, shows)| (is - shows).abs() < 0.5), "{size:?}: {is:?}");
            }
            let free = if look.high { [size[0] as f32, top] } else { [left, size[1] as f32] };
            let world = look.shifts()[1];
            let world = [(1.0 + world[0]) * size[0] as f32, (1.0 - world[1]) * size[1] as f32];
            assert!(world.iter().zip(free).all(|(is, free)| (is - free).abs() < 1.0), "{size:?}: {world:?}");
            for at in [[1.0, 1.0], [across - 1.0, down - 1.0]] {
                let gaze = look.gaze(seen(&look, size, 0, side, at), 0, side).unwrap();
                assert!(gaze.iter().zip(at).all(|(is, at)| (is - at).abs() < 0.1), "{size:?} {at:?}: {gaze:?}");
            }
        }
    }

    /// The marker is as high up in the window wherever the panel is, and on its way too: above a panel in
    /// the middle, clear of it, and in the middle of what one at the side leaves free, which has room
    /// for the longest.
    #[test]
    fn the_marker_stays_at_the_top_of_the_window() {
        for size in SIZES {
            let mut look = Look::new(size);
            // Where the window shows a point so far from the middle of the marker, down.
            let seen = |look: &Look, down: f32| {
                let ([right, up], [width, height]) = (look.marker(), pixels(VIEWPORT));
                seen(look, size, 0, VIEWPORT, [width / 2.0 + right, height / 2.0 - up + down])
            };
            assert!((seen(&look, (MARGIN - AROUND[1]) / 2.0)[1]).abs() < 0.5);
            assert!((seen(&look, 0.0)[0] - size[0] as f32 / 2.0).abs() < 0.5);
            look.stands(Some(look.side()), false);
            look.turn(1.0 / 60.0);
            assert!((seen(&look, (MARGIN - AROUND[1]) / 2.0)[1]).abs() < 0.5);
            come(&mut look);
            let free = (1.0 + look.shifts()[1][0]) / 2.0 * size[0] as f32;
            let [across, down] = seen(&look, (MARGIN - AROUND[1]) / 2.0);
            assert!((across - free).abs() < 0.5 && down.abs() < 0.5, "{size:?}: {across} {down}");
            assert!(MARKER_WIDTH / look.grain() <= 2.0 * free, "{size:?}: {free}");
        }
    }

    /// Turns the eye until it rests.
    fn come(look: &mut Look) {
        assert!((0..200).any(|_| {
            look.turn(1.0 / 60.0);
            look.rests()
        }));
    }

    /// A panel that turns out to be for the side goes there bit by bit, and the world with it, and so
    /// does one that is back in the middle. One that is there has a new size at once, as a window does.
    #[test]
    fn a_panel_goes_to_the_side_as_the_eye_turns() {
        let mut look = Look::new([1280, 800]);
        for at_side in [Some(look.side()), None] {
            let before = look.shifts();
            look.stands(at_side, false);
            assert!(look.shifts() == before && !look.rests());
            look.turn(1.0 / 60.0);
            let after = look.shifts();
            come(&mut look);
            for (nth, (before, after)) in before.iter().zip(after).enumerate() {
                let (gone, way) = (after[0] - before[0], look.shifts()[nth][0] - before[0]);
                assert!((0.05..0.5).contains(&(gone / way)), "{at_side:?}: {gone} of {way}");
            }
        }
        look.stands(Some(SIDE), true);
        look.resize([400, 850]);
        look.stands(Some(look.side()), false);
        assert!(look.rests());
    }

    /// The panel comes down once the window is higher than wide, and goes back to the side only once
    /// that is clearly wider, so that it doesn't go to and fro as an edge is dragged.
    #[test]
    fn the_panel_comes_down_in_a_high_window() {
        let mut look = Look::new([800, 800]);
        for (width, side) in [(800, SIDE), (799, BELOW), (879, BELOW), (881, SIDE), (801, SIDE)] {
            look.resize([width, 800]);
            assert_eq!(look.side(), side, "{width}");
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
                let across = |panel| [0.0, width].map(|x| seen(&look, size, panel, VIEWPORT, [x, height / 2.0])[0]);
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
            let gaze = look.gaze([640.0, 400.0], panel, VIEWPORT).unwrap();
            assert!(gaze.iter().zip(middle).all(|(at, middle)| (at - middle).abs() < 1.0), "{gaze:?}");
            assert!(look.rests());
        }
    }
}
