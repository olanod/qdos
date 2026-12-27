//! How a window sees the ring of panels: from its middle, as an eye that keeps level, with a
//! view that fits a panel into the window whatever its size. What the pointer is on is what
//! the eye would look at there.
//!
//! A panel at the side stands at the right of a wide window, and below in a high one; and one at the top or the
//! bottom at that edge of any. The eye faces it as any other, but the picture is shifted, as by a lens, and so
//! is that of the world, whose middle is that of what is free, or of the window behind a panel at the top or the
//! bottom.

use std::{
    array,
    f32::consts::{PI, TAU},
};

use glasses::{NECK, Quat};
use panels::MARGIN;
use qdos_shell::{
    scene::{self, PANELS, Sizes, Stand, VIEWPORT, pixels, reaching, sized},
    views::OVER_EDGE,
};
use s4_conduit::{panel::Place, s4_protocol::Viewport};

/// The least there is around a panel in the middle, in its pixels: either side of it; and above
/// it, where the name of its app is, and below.
const AROUND: [f32; 2] = [32.0, 76.0];
/// The size of the panel below in a high window, and the least of one at the top or the bottom.
const BELOW: Viewport = sized([600, 700]);
/// What is free around the surface of a panel at the side, or between one at the top or the bottom of a wide window and
/// that edge, of the window's height, and around one below, of its width; and how much of the height the latter takes
/// at most.
const FREE_SIDE: f32 = 0.03;
const FREE_BELOW: f32 = 0.02;
const MOST: f32 = 0.55;
/// What is free between a panel at the top or the bottom of a high window and that edge, in its pixels: a little more
/// than its app's name takes, which is on the panel's own. And at its other end: for the marker.
const AT_EDGE: f32 = OVER_EDGE + 3.0;
const FOR_MARKER: f32 = AROUND[1] - MARGIN;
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
    /// How much of it is covered from its left, top, right and lower edge, as by a phone's own bars.
    edges: [f32; 4],
    /// How far the eye has turned left, and the panel it faces, or is turning to.
    yaw: f32,
    pub panel: usize,
    /// Where that panel stands, if not as any other, and its size there.
    place: Option<(Place, Viewport)>,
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
        let mut look =
            Look { size: [1.0; 2], high: false, edges: [0.0; 4], yaw: 0.0, panel: 0, place: None, fit: nowhere };
        look.resize(size, [0.0; 4]);
        look
    }

    /// The window is of this `size` now, with so much of it covered from its left, top, right and lower edge.
    pub fn resize(&mut self, size: [u32; 2], edges: [f32; 4]) {
        let size = size.map(|side| side.max(1) as f32);
        if (self.size, self.edges) == (size, edges) {
            return;
        }
        (self.size, self.edges) = (size, edges);
        let [width, height] = self.size;
        self.high = if self.high { width < WIDE * height } else { width < height };
        self.fit = self.fitted();
    }

    /// The sizes that the panels that stand elsewhere are to have in this window.
    pub fn sizes(&self) -> Sizes {
        if !self.high {
            return Sizes::default();
        }
        let [width, height] = self.clear();
        let scale = width / (BELOW.pixel_width as f32 + 2.0 * AROUND[0]);
        let down = height / scale - AT_EDGE - FOR_MARKER;
        let top = reaching(BELOW.pixel_width, down as u32);
        Sizes { side: BELOW, top: if top.rows > BELOW.rows { top } else { BELOW } }
    }

    /// The panel that the eye faces is to stand at `place`, with this size, or as any other. It goes there as
    /// the eye turns, unless it is to be there `at_once`; one that is there has its new size at once.
    pub fn stands(&mut self, place: Option<(Place, Viewport)>, at_once: bool) {
        let at = |place: Option<(Place, Viewport)>| place.map(|(place, _)| place);
        let stays = self.rests() && at(self.place) == at(place);
        self.place = place;
        if at_once || stays {
            self.fit = self.fitted();
        }
    }

    /// Where things are to show with the panel that the eye faces: all of it with what is `AROUND` it,
    /// in the middle, or at the edge if it is at the top or the bottom; or if it is at the side, as large as it may be
    /// there.
    fn fitted(&self) -> Fit {
        let Fit { scale, middle, world } = self.fitted_in(self.clear());
        let [left, top, ..] = self.edges;
        let there = |[x, y]: [f32; 2]| [left + x, top + y];
        Fit { scale, middle: there(middle), world: there(world) }
    }

    /// The size of the window but for what is covered.
    fn clear(&self) -> [f32; 2] {
        let [left, top, right, bottom] = self.edges;
        [self.size[0] - left - right, self.size[1] - top - bottom].map(|side| side.max(1.0))
    }

    /// So, in a window of this size.
    fn fitted_in(&self, [width, height]: [f32; 2]) -> Fit {
        let middle = [width / 2.0, height / 2.0];
        let (place, size) = self.place.unzip();
        let [across, down] = pixels(size.unwrap_or(VIEWPORT));
        if place != Some(Place::Side) {
            let at_edge = self.high && place.is_some();
            let around = if at_edge { AT_EDGE + FOR_MARKER } else { 2.0 * AROUND[1] };
            let scale = (width / (across + 2.0 * AROUND[0])).min(height / (down + around));
            let from_edge = if at_edge { AT_EDGE * scale } else { FREE_SIDE * height } + scale * down / 2.0;
            let up = match place {
                Some(Place::Top) => from_edge,
                Some(Place::Bottom) => height - from_edge,
                _ => middle[1],
            };
            return Fit { scale, middle: [middle[0], up], world: middle };
        }
        let [across, down] = [across, down].map(|side| side + 2.0 * MARGIN);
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
    /// wherever the panels are, in the room that there is above the surface of a panel in the middle; or as
    /// far from the lower edge, if a panel is at the top.
    pub fn marker(&self) -> [f32; 2] {
        let Fit { middle, world, .. } = self.fit;
        let ([_, above, _, below], within) = (self.edges, FOR_MARKER / 2.0);
        let is_at_top = self.place.is_some_and(|(place, _)| place == Place::Top);
        let up = if is_at_top {
            (middle[1] - self.size[1] + below) * self.grain() + within
        } else {
            (middle[1] - above) * self.grain() - within
        };
        [(world[0] - middle[0]) * self.grain(), up]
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
        self.size[1] / 2.0 * self.angle()
    }

    /// How many radians one of the window's pixels is, in the middle of what the eye sees.
    pub fn angle(&self) -> f32 {
        self.grain() * pixel()
    }

    /// How many of a panel's pixels one of the window's is, on the panel faced.
    pub fn grain(&self) -> f32 {
        1.0 / self.fit.scale
    }

    /// Where on `panel`, of this `size`, the point `at` of the window is, from its top left, if it
    /// is on it.
    pub fn gaze(&self, [x, y]: [f32; 2], panel: usize, size: Viewport) -> Option<[f32; 2]> {
        let ([middle_x, middle_y], angle) = (self.fit.middle, self.angle());
        let look = [(x - middle_x) * angle, (middle_y - y) * angle, -1.0];
        scene::gaze_towards(self.orientation(), look, Stand::new(panel, None), size)
    }

    /// How far the point `at` of the window is right of the middle of the world, and up, to half the window's size.
    pub fn leans(&self, at: [f32; 2]) -> [f32; 2] {
        let off = |n: usize| (2.0 * (at[n] - self.fit.world[n]) / self.size[n]).clamp(-1.0, 1.0);
        [off(0), -off(1)]
    }

    /// From where in the world the eye looks, and which way, through the point `at` of the window.
    pub fn past(&self, [x, y]: [f32; 2]) -> [[f32; 3]; 2] {
        let ([middle_x, middle_y], angle) = (self.fit.world, self.angle());
        scene::looks(self.orientation(), [(x - middle_x) * angle, (middle_y - y) * angle, -1.0])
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
    /// ring turns, if the panel faced stands elsewhere.
    pub fn sees(&self, panel: usize) -> bool {
        if self.place.is_some() && self.rests() {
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
    let panel = scene::panel(Stand::default(), VIEWPORT);
    panel.pixel / (NECK.to_eye[2] - panel.top_left[2])
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::time::Duration;

    use panels::{Quad, SOLID};
    use qdos_shell::{
        scene::{SIDE, Scene, placed},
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
        let [x, y, z] = placed(Stand::new(panel, None), size, &[quad])[0].at;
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
            let side = look.sizes().side;
            look.stands(Some((Place::Side, side)), true);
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

    /// Whatever covers the edges of a window, all in it is where it is in a smaller one without them, but for the ring.
    #[test]
    fn the_panels_keep_clear_of_what_covers_the_edges() {
        let edges = [20.0, 40.0, 60.0, 80.0];
        for size in SIZES {
            for place in [None, Some(Place::Side), Some(Place::Top), Some(Place::Bottom)] {
                let clear = [size[0] - 80, size[1] - 120];
                let [there, small] = [(size, edges), (clear, [0.0; 4])].map(|(size, edges)| {
                    let mut look = Look::new(size);
                    look.resize(size, edges);
                    let of = match place {
                        Some(Place::Side) => look.sizes().side,
                        Some(Place::Top | Place::Bottom) => look.sizes().top,
                        None => VIEWPORT,
                    };
                    look.stands(place.map(|place| (place, of)), true);
                    let marker = [pixels(of)[0] / 2.0 + look.marker()[0], pixels(of)[1] / 2.0 - look.marker()[1]];
                    [[0.0; 2], pixels(of), marker].map(|at| seen(&look, size, 0, of, at))
                });
                for (there, small) in there.iter().zip(small) {
                    let off = [there[0] - small[0] - edges[0], there[1] - small[1] - edges[1]];
                    assert!(off.iter().all(|off| off.abs() < 0.5), "{size:?} {place:?}: {off:?}");
                }
            }
        }
    }

    /// The pointer looks into the world where that is drawn under it, though the panels are elsewhere.
    #[test]
    fn the_pointer_looks_past_the_panels() {
        for size in SIZES {
            let mut look = Look::new(size);
            look.stands(Some((Place::Side, look.sizes().side)), true);
            let nothing = [const { None }; PANELS];
            let scene = Scene::new(Duration::ZERO, look.orientation(), look.fov(), None, &nothing);
            let clip = Scene { shift_behind: look.shifts()[1], ..scene }.eyes(size)[0].world_behind;
            for at in [[3.0, 5.0], [200.0, 300.0]] {
                let [from, way] = look.past(at);
                let there: [f32; 3] = array::from_fn(|n| from[n] + 4.0 * way[n]);
                let [x, y, w] =
                    [0, 1, 3].map(|n| (0..3).map(|axis| clip[axis][n] * there[axis]).sum::<f32>() + clip[3][n]);
                let seen = [(1.0 + x / w) / 2.0 * size[0] as f32, (1.0 - y / w) / 2.0 * size[1] as f32];
                assert!((0..2).all(|n| (seen[n] - at[n]).abs() < 0.1), "{size:?} {at:?}: {seen:?}");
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
            look.stands(Some((Place::Side, look.sizes().side)), false);
            look.turn(1.0 / 60.0);
            assert!((seen(&look, (MARGIN - AROUND[1]) / 2.0)[1]).abs() < 0.5);
            come(&mut look);
            let free = (1.0 + look.shifts()[1][0]) / 2.0 * size[0] as f32;
            let [across, down] = seen(&look, (MARGIN - AROUND[1]) / 2.0);
            assert!((across - free).abs() < 0.5 && down.abs() < 0.5, "{size:?}: {across} {down}");
            assert!(MARKER_WIDTH / look.grain() <= 2.0 * free, "{size:?}: {free}");
        }
    }

    /// A panel at the top begins at the upper edge of a window of any shape, with room for its app's name on
    /// that edge, and in a high one for no more. It is all in the window, whose middle is that of the world. The
    /// marker is then at the lower edge, as far in as it is at the upper one else.
    #[test]
    fn a_panel_stands_at_the_top() {
        for size in SIZES {
            let (mut look, [width, height]) = (Look::new(size), size.map(|side| side as f32));
            look.stands(Some((Place::Top, look.sizes().top)), true);
            assert!(look.rests() && !look.sees(1));
            let (top, [across, down]) = (look.sizes().top, pixels(look.sizes().top));
            let [left, above] = seen(&look, size, 0, top, [0.0, -AT_EDGE]);
            let [right, below] = seen(&look, size, 0, top, [across, down]);
            let free = if look.high { -0.5..0.5 } else { 0.0..0.03 * height };
            assert!(left > 0.0 && free.contains(&above), "{size:?}: {left} {above}");
            assert!((left + right - width).abs() < 0.5 && below < height, "{size:?}: {right} {below}");
            assert_eq!(look.shifts()[1], [0.0; 2]);
            let edge = [across / 2.0 + look.marker()[0], down / 2.0 - look.marker()[1] + (AROUND[1] - MARGIN) / 2.0];
            let [x, y] = seen(&look, size, 0, top, edge);
            assert!((x - width / 2.0).abs() < 0.5 && (y - height).abs() < 0.5, "{size:?}: {x} {y}");
        }
    }

    /// One at the bottom ends at the lower edge so, and the marker is at the upper one, as ever.
    #[test]
    fn a_panel_stands_at_the_bottom() {
        for size in SIZES {
            let (mut look, [width, height]) = (Look::new(size), size.map(|side| side as f32));
            let (bottom, [across, down]) = (look.sizes().top, pixels(look.sizes().top));
            look.stands(Some((Place::Bottom, bottom)), true);
            assert!(look.rests() && !look.sees(1) && look.shifts()[1] == [0.0; 2]);
            let [left, above] = seen(&look, size, 0, bottom, [0.0; 2]);
            let [right, below] = seen(&look, size, 0, bottom, [across, down + AT_EDGE]);
            let free = if look.high { -0.5..0.5 } else { 0.0..0.03 * height };
            assert!(left > 0.0 && above > 0.0 && free.contains(&(height - below)), "{size:?}: {left} {above} {below}");
            assert!((left + right - width).abs() < 0.5, "{size:?}: {left} {right}");
            let edge = [across / 2.0 + look.marker()[0], down / 2.0 - look.marker()[1] - (AROUND[1] - MARGIN) / 2.0];
            let [x, y] = seen(&look, size, 0, bottom, edge);
            assert!((x - width / 2.0).abs() < 0.5 && y.abs() < 0.5, "{size:?}: {x} {y}");
        }
    }

    /// In a high window one at the top goes down to where the marker is, in whole lines, as far as it may have text; in
    /// one that is hardly higher than wide it is as large as the one below.
    #[test]
    fn a_panel_at_the_top_reaches_down() {
        for (size, edges, least) in [([1116, 2484], [0.0, 110.0, 0.0, 61.0], 0.9), ([600, 1200], [0.0; 4], 0.88)] {
            let mut look = Look::new(size);
            look.resize(size, edges);
            let top = look.sizes().top;
            look.stands(Some((Place::Top, top)), true);
            let clear = size[1] as f32 - edges[1] - edges[3];
            let [_, below] = seen(&look, size, 0, top, pixels(top));
            let marker = size[1] as f32 - edges[3] - FOR_MARKER / look.grain();
            assert!((edges[1] + least * clear..marker + 0.5).contains(&below), "{size:?}: {top:?} to {below}");
        }
        assert_eq!(Look::new([799, 800]).sizes().top, BELOW);
    }

    /// Turns the eye until it rests.
    fn come(look: &mut Look) {
        assert!((0..200).any(|_| {
            look.turn(1.0 / 60.0);
            look.rests()
        }));
    }

    /// A panel that turns out to be for the side goes there bit by bit, and the world with it, and so
    /// does one that goes on to the top, to the bottom, or back to the middle. One that is there has a new size at
    /// once, as a window does.
    #[test]
    fn a_panel_goes_to_the_side_as_the_eye_turns() {
        let mut look = Look::new([1280, 800]);
        let [top, bottom] = [Place::Top, Place::Bottom].map(|place| Some((place, VIEWPORT)));
        for place in [Some((Place::Side, SIDE)), top, bottom, None] {
            let before = look.shifts();
            look.stands(place, false);
            assert!(look.shifts() == before && !look.rests());
            look.turn(1.0 / 60.0);
            let after = look.shifts();
            come(&mut look);
            let (before, after, there) = (before.concat(), after.concat(), look.shifts().concat());
            for ((before, after), there) in before.iter().zip(after).zip(there).filter(|((was, _), is)| *was != is) {
                let (gone, way) = (after - before, there - before);
                assert!((0.05..0.5).contains(&(gone / way)), "{place:?}: {gone} of {way}");
            }
        }
        look.stands(Some((Place::Side, SIDE)), true);
        look.resize([400, 850], [0.0; 4]);
        look.stands(Some((Place::Side, look.sizes().side)), false);
        assert!(look.rests());
    }

    /// The panel comes down once the window is higher than wide, and goes back to the side only once
    /// that is clearly wider, so that it doesn't go to and fro as an edge is dragged.
    #[test]
    fn the_panel_comes_down_in_a_high_window() {
        let mut look = Look::new([800, 800]);
        for (width, side) in [(800, SIDE), (799, BELOW), (879, BELOW), (881, SIDE), (801, SIDE)] {
            look.resize([width, 800], [0.0; 4]);
            assert_eq!(look.sizes().side, side, "{width}");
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
