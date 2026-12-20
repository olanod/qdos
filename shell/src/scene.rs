//! What a frame shows, and the cameras that show it: the head's eye, looking down
//! its -z with its y up, through a perspective of the glasses' field of view; or,
//! on a screen side by side, each of two eyes, either side of it along the head's
//! x, looking the same way, each through its half of the screen. It shows boxes,
//! drawn lit by `boxes.wgsl`, and quads, built here and drawn by `quads.wgsl` in
//! the shapes of `panels`' atlas: a ring of panels in the world, which stays where
//! it is as the head turns, each showing an app's view, with the boxes of its
//! volumes in front of it, or else a label; and a round reticle on the head, which
//! turns with it and shows over everything. Distances are in metres.
//!
//! The head's eye, between the two, is where the gaze and the panel faced are
//! seen from, and what `spatial` fits the boxes for.

use std::{
    f32::consts::{PI, TAU},
    sync::{Arc, LazyLock},
};

use glasses::Quat;
use panels::{CH, Color, DISC, LINE_HEIGHT, Quad, SOLID, Uv};
use s4_conduit::s4_protocol::Viewport;
use spatial::{Cuboid, Matrix, Panel, VIEW_BOXES};

/// The nearest that is drawn, in metres. Nothing is too far.
const NEAR: f32 = 0.1;
/// The panels in the ring around the viewer, the first ahead of where the head faced
/// at the start and the next ones turning left, each as far, and each as many
/// whole pixels as fit 1.2 m by 0.8 m, so that an app's view covers one exactly.
pub const PANELS: usize = 8;
const RADIUS: f32 = 2.5;
const PANEL_PIXELS: [u32; 2] = [(1.2 / PIXEL) as u32, (0.8 / PIXEL) as u32];
const HALF_WIDTH: f32 = PANEL_PIXELS[0] as f32 * PIXEL / 2.0;
const HALF_HEIGHT: f32 = PANEL_PIXELS[1] as f32 * PIXEL / 2.0;
/// The panels' alpha: a little of what is behind them shows through.
const PANEL_ALPHA: u8 = 204;
/// A panel's pixel, in metres: about one of the Air 2 Pro's at the ring's distance,
/// where they show 47 pixels a degree.
const PIXEL: f32 = RADIUS * PI / 180.0 / 47.0;
/// The labels' margin, the sizes of their title and body, the em in pixels, and
/// their colour.
const MARGIN: f32 = 48.0;
const TITLE: f32 = 48.0;
const BODY: f32 = 24.0;
const TEXT_COLOR: Color = [16, 16, 24, 255];
/// What an app's view has of a panel: its pixels, and as many `ch` across and
/// lines down of body text as fit.
pub const VIEWPORT: Viewport = Viewport {
    columns: (PANEL_PIXELS[0] as f32 / (CH * BODY)) as u32,
    rows: (PANEL_PIXELS[1] as f32 / (LINE_HEIGHT * BODY)) as u32,
    pixel_width: PANEL_PIXELS[0],
    pixel_height: PANEL_PIXELS[1],
};
/// The most quads a panel shows besides its own or an app's view: its label, or
/// the view's chrome.
const EXTRA_QUADS: usize = 512;
/// The most quads a panel shows over itself, of which `placed` makes no more: an
/// app's view, at most `panels`' most for `VIEWPORT`, and the rest.
const PANEL_QUADS: usize = panels::max_quads(VIEWPORT) + EXTRA_QUADS;
/// The most vertices a frame draws for each eye: each panel and as much as it
/// shows, and the reticle. About 250,000, 6 MB of each display buffer's vertex
/// buffer, which the eyes share.
pub const MAX_VERTICES: usize = 6 * (PANELS * (1 + PANEL_QUADS) + 1);
/// How far past a panel's edge the look turns before another panel is ahead, and
/// how steeply pitched a head holds the panel it had ahead.
const PAST: f32 = 5f32.to_radians();
const STEEP: f32 = 60f32.to_radians();
/// How far ahead of the eyes the reticle is, half the side of its quad, and its
/// colour. It is as far as the panels, so that two eyes see it as one where they
/// look at the panel faced: in its middle exactly, and anywhere on it within a
/// pixel or two. Its quad is 3° across, and its disc three quarters as wide: 5 cm
/// in radius.
const RETICLE_AT: f32 = RADIUS;
const RETICLE_HALF_SIDE: f32 = RETICLE_AT / 37.5;
const RETICLE_COLOR: Color = [255, 217, 51, 255];
/// The most boxes a frame draws for each eye, about 25,000 triangles: each view's
/// share, as `spatial` places at most, for each panel.
pub const MAX_BOXES: usize = PANELS * VIEW_BOXES;

/// A box as `boxes.wgsl` reads it, an instance of the unit cube: what takes the
/// cube into the world, and its colour, opaque.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Instance {
    pub model: Matrix,
    pub color: Color,
}

/// A corner of a face of the unit cube, as `boxes.wgsl` reads it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub at: [f32; 3],
    /// The face's, outwards.
    pub normal: [f32; 3],
}

/// The unit cube: the four corners of each face, with its normal, and its two
/// triangles, each counter-clockwise seen from outside.
pub const CUBE_POINTS: usize = 24;
pub const CUBE_INDICES: usize = 36;
pub static CUBE: LazyLock<([Point; CUBE_POINTS], [u16; CUBE_INDICES])> = LazyLock::new(|| {
    let points = std::array::from_fn(|i| {
        let (axis, sign) = (i / 8, if i % 8 < 4 { 1.0 } else { -1.0 });
        let unit = |axis: usize| -> [f32; 3] { std::array::from_fn(|c| if c == axis % 3 { 1.0 } else { 0.0 }) };
        let normal = unit(axis).map(|c| c * sign);
        // Across and up the face: their cross product is its normal, so its corners
        // go counter-clockwise round it.
        let (across, up) = if sign > 0.0 { (unit(axis + 1), unit(axis + 2)) } else { (unit(axis + 2), unit(axis + 1)) };
        let [a, b] = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]][i % 4];
        Point { at: std::array::from_fn(|c| 0.5 * (normal[c] + a * across[c] + b * up[c])), normal }
    });
    (points, std::array::from_fn(|i| (i / 6 * 4 + [0, 1, 2, 0, 2, 3][i % 6]) as u16))
});

/// A quad's corner, as `quads.wgsl` reads it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    /// Where, in its draw's space.
    pub at: [f32; 3],
    /// Where in the texture.
    pub uv: [f32; 2],
    pub color: Color,
}

/// What a panel shows of an app's view, placed in the world: its quads' vertices,
/// and the boxes of its volumes.
#[derive(Clone, Debug)]
pub struct Shown {
    pub vertices: Arc<[Vertex]>,
    pub boxes: Arc<[Cuboid]>,
}

/// An eye a frame is drawn for: its part of the screen, the whole height of it,
/// from `left` and `width` across, in pixels; and what takes the world, and the
/// head's frame, to its clip space.
#[derive(Debug, PartialEq)]
pub struct Eye {
    pub left: u32,
    pub width: u32,
    pub world: Matrix,
    pub on_head: Matrix,
}

/// What a frame shows.
pub struct Scene<'a> {
    /// What turns the head's frame into the world's.
    pub orientation: Quat,
    /// The field of view across the diagonal of each eye's part of the screen, in
    /// radians.
    pub fov: f32,
    /// How far apart the eyes are, in metres, on a screen side by side, a half to
    /// each; none on one picture to both.
    pub ipd: Option<f32>,
    /// The world, in parts, as `Ring::world` gives it.
    pub world: Vec<&'a [Vertex]>,
    /// The boxes in it, in parts: each view's.
    pub boxes: Vec<&'a [Cuboid]>,
}

/// The reticle, the atlas's disc, ahead of the eyes.
static RETICLE: LazyLock<[Vertex; 6]> = LazyLock::new(|| {
    let (across, down) = ([2.0 * RETICLE_HALF_SIDE, 0.0, 0.0], [0.0, -2.0 * RETICLE_HALF_SIDE, 0.0]);
    quad([-RETICLE_HALF_SIDE, RETICLE_HALF_SIDE, -RETICLE_AT], across, down, [RETICLE_COLOR; 2], DISC)
});

impl<'a> Scene<'a> {
    /// The scene of `ring`, each panel as `shown` has it, and the boxes of its
    /// view, seen as `orientation` turns the head, through `fov`, by eyes `ipd`
    /// apart side by side, if they are.
    pub fn new(
        orientation: Quat,
        fov: f32,
        ipd: Option<f32>,
        ring: &'a Ring,
        shown: &'a [Option<Shown>; PANELS],
    ) -> Scene<'a> {
        let boxes = shown.iter().flatten().map(|shown| &shown.boxes[..]).collect();
        Scene { orientation, fov, ipd, world: ring.world(shown), boxes }
    }
}

impl Scene<'_> {
    /// The boxes a frame draws, in the world, of at most `MAX_BOXES`: a bound of
    /// the frame's own, on top of the share `spatial` gives each view.
    pub fn instances(&self) -> impl Iterator<Item = Instance> {
        let boxes = self.boxes.iter().copied().flatten().take(MAX_BOXES);
        boxes.map(|&Cuboid { model, rgb: [r, g, b] }| Instance { model, color: [r, g, b, 255] })
    }

    /// The quads a frame draws over the boxes, in parts, in order: the world's,
    /// drawn through each eye's `world` as the boxes are, then the reticle's on the
    /// head, through its `on_head`.
    pub fn layers(&self) -> [Vec<&[Vertex]>; 2] {
        [self.world.clone(), vec![&RETICLE[..]]]
    }

    /// The eyes a screen `width` by `height` pixels shows: the head's, on all of
    /// it; or, side by side, the left eye's on its left half and the right eye's
    /// on its right, each half the eyes' distance from the head's eye along its x.
    pub fn eyes(&self, [width, height]: [u32; 2]) -> Vec<Eye> {
        let offsets = self.ipd.map_or(vec![0.0], |ipd| vec![-ipd / 2.0, ipd / 2.0]);
        let width = width / offsets.len() as u32;
        let eyes = (0..).zip(offsets).map(|(n, offset)| {
            let [world, on_head] = self.clips(offset, width as f32 / height as f32);
            Eye { left: n * width, width, world, on_head }
        });
        eyes.collect()
    }

    /// What takes the world, and what takes the head's frame, to the clip space of
    /// an eye `offset` along the head's x from its middle, on a part of the screen
    /// `aspect` wide for 1 high: the head's at the nearest depth, 1, its depth its
    /// w, so that the reticle shows over all the world.
    fn clips(&self, offset: f32, aspect: f32) -> [Matrix; 2] {
        let projection = projection(self.fov, aspect);
        // The world turned into the head's frame: by the orientation's inverse,
        // whose columns are its rows; then the head's frame moved to the eye's.
        let [x, y, z] = self.orientation.columns();
        let turned = [[x[0], y[0], z[0], 0.0], [x[1], y[1], z[1], 0.0], [x[2], y[2], z[2], 0.0], [0.0, 0.0, 0.0, 1.0]];
        let to_eye = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [-offset, 0.0, 0.0, 1.0]];
        let nearest = projection.map(|[x, y, _, w]| [x, y, w, w]);
        [multiply(&projection, &multiply(&to_eye, &turned)), multiply(&nearest, &to_eye)]
    }
}

/// The ring's panels, each with its label, for when no app's view shows on it.
pub struct Ring {
    panels: [Vec<Vertex>; PANELS],
}

impl Ring {
    /// The panels, slightly see-through: the first white, the others round the
    /// hues, each lighter at its top; over each, its label, of the GPU named `gpu`
    /// on the first.
    pub fn new(gpu: &str) -> Ring {
        let panels = std::array::from_fn(|panel| {
            let hue = panel as f32 / PANELS as f32;
            let color = |shift: f32| if panel == 0 { 0.9 } else { 0.5 + 0.5 * (TAU * (hue + shift)).cos() };
            let color = [color(0.0), color(0.333), color(0.667)];
            let lit = |light: f32| {
                let [r, g, b] = color.map(|c| unorm(c * light));
                [r, g, b, PANEL_ALPHA]
            };
            let (top_left, across) = frame(panel);
            let (across, down) = (across.map(|a| a * 2.0 * HALF_WIDTH), [0.0, -2.0 * HALF_HEIGHT, 0.0]);
            let mut vertices = quad(top_left, across, down, [lit(1.0), lit(0.6)], SOLID).to_vec();
            vertices.extend(placed(panel, label(panel, gpu)));
            vertices
        });
        Ring { panels }
    }

    /// The world, in parts: each panel's, as `shown` has it, such as an app's view
    /// that covers it, or else its own, labelled.
    pub fn world<'a>(&'a self, shown: &'a [Option<Shown>; PANELS]) -> Vec<&'a [Vertex]> {
        let own = self.panels.iter().map(Vec::as_slice);
        shown.iter().zip(own).map(|(shown, own)| shown.as_ref().map_or(own, |shown| &shown.vertices)).collect()
    }
}

/// Where `panel` is in the world, for `spatial` to fit its view's volumes to it.
pub fn panel(panel: usize) -> Panel {
    let (top_left, across) = frame(panel);
    Panel { top_left, across, down: [0.0, -1.0, 0.0], pixel: PIXEL }
}

/// `quads`, in the pixels of `panel`, from its top left, placed on it in the world,
/// at most `PANEL_QUADS` of them.
pub fn placed(panel: usize, quads: impl IntoIterator<Item = Quad>) -> Vec<Vertex> {
    let ([x, y, z], across) = frame(panel);
    let placed = quads.into_iter().take(PANEL_QUADS).map(|Quad { rect: [[left, top], [right, bottom]], uv, color }| {
        let top_left = [x + left * PIXEL * across[0], y - top * PIXEL, z + left * PIXEL * across[2]];
        let (across, down) = (across.map(|a| a * (right - left) * PIXEL), [0.0, (top - bottom) * PIXEL, 0.0]);
        quad(top_left, across, down, [color; 2], uv)
    });
    placed.flatten().collect()
}

/// The panel the head faces, as `orientation` turns it, after `was`: the one
/// whose middle is nearest in yaw to where the eyes look, but `was` until the
/// look is `PAST` beyond its edge, or while the head is pitched more than
/// `STEEP` up or down, as when looking at a keyboard, where yaw means little.
pub fn ahead(orientation: Quat, was: usize) -> usize {
    let [x, _, z] = orientation.rotate([0.0, 0.0, -1.0]);
    if x.hypot(z) < STEEP.cos() {
        return was;
    }
    // The middle of panel n is towards (-sin, 0, -cos) of n turns of a panel's.
    let turns = (-x).atan2(-z) / (TAU / PANELS as f32);
    let from_was = (turns - was as f32 + PANELS as f32 / 2.0).rem_euclid(PANELS as f32) - PANELS as f32 / 2.0;
    if from_was.abs() <= 0.5 + PAST / (TAU / PANELS as f32) {
        return was;
    }
    (turns.round() as i32).rem_euclid(PANELS as i32) as usize
}

/// Where the eyes look on `panel`, as `orientation` turns the head, in its pixels
/// from its top left: the gaze; none if the look misses the panel.
pub fn gaze(orientation: Quat, panel: usize) -> Option<[f32; 2]> {
    let look = orientation.rotate([0.0, 0.0, -1.0]);
    let (top_left, across) = frame(panel);
    // How far the look goes the way to the panel's middle, whose plane is
    // `RADIUS` that way: none if it goes away.
    let towards = look[0] * across[2] - look[2] * across[0];
    if towards <= 0.0 {
        return None;
    }
    let off: [f32; 3] = std::array::from_fn(|i| look[i] * RADIUS / towards - top_left[i]);
    let point = [(off[0] * across[0] + off[2] * across[2]) / PIXEL, -off[1] / PIXEL];
    let within = point.iter().zip(PANEL_PIXELS).all(|(&at, side)| (0.0..side as f32).contains(&at));
    within.then_some(point)
}

/// The top left of `panel`, and the way across it to its right, a unit.
fn frame(panel: usize) -> ([f32; 3], [f32; 3]) {
    let (sin, cos) = (panel as f32 * TAU / PANELS as f32).sin_cos();
    ([-sin * RADIUS - cos * HALF_WIDTH, HALF_HEIGHT, -cos * RADIUS + sin * HALF_WIDTH], [cos, 0.0, -sin])
}

/// What `panel` says, in its pixels: the system's name and the GPU's on the first;
/// on the others their number, and that no app shows there.
fn label(panel: usize, gpu: &str) -> Vec<panels::Quad> {
    let (title, body) = match panel {
        0 => ("qdos".to_string(), format!("{gpu}\nAtkinson Hyperlegible, {BODY} px: 0O 1lI … • ×")),
        _ => (format!("Slot {}", panel + 1), "no view".to_string()),
    };
    let width = (PANEL_PIXELS[0] as f32 - 2.0 * MARGIN) / BODY;
    let title = panels::quads(&title, TITLE, [MARGIN, MARGIN], TEXT_COLOR);
    let lines = panels::wrap(&body, width).enumerate().flat_map(|(line, panels::Line { text, .. })| {
        let top = MARGIN + LINE_HEIGHT * (TITLE + line as f32 * BODY);
        panels::quads(text, BODY, [MARGIN, top], TEXT_COLOR)
    });
    title.chain(lines).collect()
}

/// A rectangle from `top_left`, `across` to its right and `down` to its bottom, as
/// two triangles: coloured `top` at its top and `bottom` at its bottom, in the shape
/// the atlas's distance field has in `uv`.
fn quad(top_left: [f32; 3], across: [f32; 3], down: [f32; 3], [top, bottom]: [Color; 2], uv: Uv) -> [Vertex; 6] {
    let corner = |x: f32, y: f32| Vertex {
        at: std::array::from_fn(|i| top_left[i] + x * across[i] + y * down[i]),
        uv: std::array::from_fn(|i| uv[0][i] + [x, y][i] * (uv[1][i] - uv[0][i])),
        color: if y > 0.0 { bottom } else { top },
    };
    let [bottom_left, bottom_right, top_right, top_left] =
        [corner(0.0, 1.0), corner(1.0, 1.0), corner(1.0, 0.0), corner(0.0, 0.0)];
    [bottom_left, bottom_right, top_right, bottom_left, top_right, top_left]
}

/// `value`, from 0 to 1, in a byte.
fn unorm(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// The perspective of `fov` across the diagonal of a screen `aspect` wide for 1
/// high, into WGSL's clip space, whose y is up (naga's SPIR-V turns it into
/// Vulkan's): depth is `NEAR` over the distance, 1 at `NEAR` and towards 0 far away.
fn projection(fov: f32, aspect: f32) -> Matrix {
    let half_height = (fov / 2.0).tan() / (1.0 + aspect * aspect).sqrt();
    let (fy, fx) = (1.0 / half_height, 1.0 / (half_height * aspect));
    [[fx, 0.0, 0.0, 0.0], [0.0, fy, 0.0, 0.0], [0.0, 0.0, 0.0, -1.0], [0.0, 0.0, NEAR, 0.0]]
}

fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    b.map(|column| std::array::from_fn(|row| (0..4).map(|k| a[k][row] * column[k]).sum()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_4;

    /// A box in the world: the unit cube scaled by `size`, turned by `rotation`, and
    /// moved to `at`.
    pub(crate) fn cuboid(at: [f32; 3], rotation: Quat, size: [f32; 3], rgb: [u8; 3]) -> Cuboid {
        let [x, y, z] = rotation.columns();
        let column = |[a, b, c]: [f32; 3], scale: f32| [a * scale, b * scale, c * scale, 0.0];
        let model = [column(x, size[0]), column(y, size[1]), column(z, size[2]), [at[0], at[1], at[2], 1.0]];
        Cuboid { model, rgb }
    }

    /// Where `clip` puts `point`: its x and y on the screen, from -1 to 1 with y
    /// up, its depth, and whether it is in front.
    fn shown(clip: &Matrix, [x, y, z]: [f32; 3]) -> ([f32; 3], bool) {
        let [cx, cy, cz, w] =
            std::array::from_fn(|row| clip[0][row] * x + clip[1][row] * y + clip[2][row] * z + clip[3][row]);
        ([cx / w, cy / w, cz / w], w > 0.0)
    }

    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4)
    }

    fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
        a.iter().zip(b).map(|(a, b)| a * b).sum()
    }

    fn minus(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|i| a[i] - b[i])
    }

    fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
        [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
    }

    /// `v` turned by the 3×3 of `columns`, which the 4th row of each pads.
    fn turned(columns: &[[f32; 4]], v: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|row| columns.iter().zip(v).map(|(column, v)| column[row] * v).sum())
    }

    /// Where `model` puts `point`.
    fn moved(model: &Matrix, point: [f32; 3]) -> [f32; 3] {
        let turned = turned(&model[..3], point);
        std::array::from_fn(|row| turned[row] + model[3][row])
    }

    const FOV: f32 = glasses::MODELS[0].fov;
    const ASPECT: f32 = 16.0 / 9.0;
    /// The Air 2 Pro's screen, of one picture and side by side, and its eyes'
    /// distance apart.
    const MONO: [u32; 2] = [1920, 1080];
    const STEREO: [u32; 2] = [3840, 1080];
    const IPD: f32 = 0.063;

    /// A scene of nothing, seen as `orientation` turns the head, by eyes `ipd`
    /// apart side by side, if they are.
    fn looking(orientation: Quat, ipd: Option<f32>) -> Scene<'static> {
        Scene { orientation, fov: FOV, ipd, world: Vec::new(), boxes: Vec::new() }
    }

    /// The one eye of a screen of one picture, seen from as `orientation` turns
    /// the head.
    fn one(orientation: Quat) -> Eye {
        let mut eyes = looking(orientation, None).eyes(MONO);
        assert_eq!(eyes.len(), 1);
        eyes.remove(0)
    }

    /// Facing ahead, the first panel is in the middle, and the screen's corner is
    /// half the field of view from it.
    #[test]
    fn ahead_is_the_middle_and_the_corner_half_the_fov_off() {
        let Eye { left, width, world, .. } = one(Quat::IDENTITY);
        assert_eq!([left, width], [0, 1920]);
        assert!(near(shown(&world, [0.0, 0.0, -2.5]).0, [0.0, 0.0, NEAR / 2.5]));
        let corner = (FOV / 2.0).tan() / (1.0 + ASPECT * ASPECT).sqrt();
        let top_right = shown(&world, [corner * ASPECT, corner, -1.0]).0;
        assert!(near(top_right, [1.0, 1.0, NEAR]), "{top_right:?}");
        assert!(!shown(&world, [0.0, 0.0, 2.5]).1);
    }

    /// Turned 45° to the left, the second panel is in the middle, and the first to
    /// the right; the reticle stays in the middle, at the nearest depth, as it is
    /// off the middle.
    #[test]
    fn the_world_turns_against_the_head_and_the_reticle_with_it() {
        let Eye { world, on_head, .. } = one(Quat::from_rotation_vector([0.0, FRAC_PI_4, 0.0]));
        let second = [-FRAC_PI_4.sin() * 2.5, 0.0, -FRAC_PI_4.cos() * 2.5];
        assert!(near(shown(&world, second).0, [0.0, 0.0, NEAR / 2.5]));
        let ([x, y, _], front) = shown(&world, [0.0, 0.0, -2.5]);
        assert!(x > 1.0 && y.abs() < 1e-4 && front, "{x}");
        assert!(near(shown(&on_head, [0.0, 0.0, -RETICLE_AT]).0, [0.0, 0.0, 1.0]));
        assert_eq!(shown(&on_head, [0.2, -0.1, -RETICLE_AT]).0[2], 1.0);
    }

    /// Side by side, each eye has its half of the screen, of the aspect one picture
    /// has, and is half the eyes' distance from the head's eye towards its side,
    /// along the head's x however it turns, looking the same way. So a point
    /// straight ahead shows right of the middle of the left eye's half and left of
    /// the right's, more the nearer it is: crossed. Nothing is drawn nearer than
    /// `NEAR`, from either eye.
    #[test]
    fn side_by_side_each_eye_sees_from_its_side() {
        for orientation in [Quat::IDENTITY, Quat::from_rotation_vector([0.3, -1.1, 0.2])] {
            let eyes = looking(orientation, Some(IPD)).eyes(STEREO);
            let [left_eye, right_eye] = &eyes[..] else { panic!("{eyes:?}") };
            assert_eq!([left_eye.left, left_eye.width, right_eye.left, right_eye.width], [0, 1920, 1920, 1920]);
            // Each eye, in the world, is where its clip puts the eye's own point.
            for (eye, side) in [(left_eye, -1.0), (right_eye, 1.0)] {
                let at = orientation.rotate([side * IPD / 2.0, 0.0, 0.0]);
                let ahead = orientation.rotate([side * IPD / 2.0, 0.0, -1.0]);
                assert!(near(shown(&eye.world, ahead).0, [0.0, 0.0, NEAR]), "{side}");
                let [x, y, _, w] = std::array::from_fn(|row| {
                    (0..3).map(|i| eye.world[i][row] * at[i]).sum::<f32>() + eye.world[3][row]
                });
                assert!([x, y, w].iter().all(|c| c.abs() < 1e-6), "{side}: {at:?}");
            }
            // How far right a point straight ahead of the head's eye, `distance`
            // away, shows on each half, from its middle.
            let x = |eye: &Eye, distance: f32| shown(&eye.world, orientation.rotate([0.0, 0.0, -distance])).0[0];
            let (projection, near_by) = (projection(FOV, ASPECT)[0][0], 1.3);
            for distance in [near_by, RADIUS] {
                let expected = projection * IPD / 2.0 / distance;
                assert!((x(left_eye, distance) - expected).abs() < 1e-5, "{distance}");
                assert!((x(right_eye, distance) + expected).abs() < 1e-5, "{distance}");
            }
            assert!(x(left_eye, near_by) > x(left_eye, RADIUS) && x(right_eye, near_by) < x(right_eye, RADIUS));
        }
    }

    /// Side by side, the reticle shows in the middle of each eye's half as the
    /// point straight ahead at the panels' distance does, so the eyes meet on it as
    /// on the panel faced; still at the nearest depth.
    #[test]
    fn side_by_side_the_reticle_meets_where_the_panels_are() {
        let orientation = Quat::from_rotation_vector([0.1, 0.7, 0.0]);
        let ahead = orientation.rotate([0.0, 0.0, -RADIUS]);
        for eye in looking(orientation, Some(IPD)).eyes(STEREO) {
            let ([x, y, depth], _) = shown(&eye.on_head, [0.0, 0.0, -RETICLE_AT]);
            let ([panel_x, panel_y, _], _) = shown(&eye.world, ahead);
            assert!(near([x, y, depth], [panel_x, panel_y, 1.0]), "{eye:?}");
            assert!(x.abs() > 1e-3, "{x}");
            assert_eq!(shown(&eye.on_head, [0.2, -0.1, -RETICLE_AT]).0[2], 1.0);
        }
    }

    /// One picture is one eye, the head's, on all of the screen: the world only
    /// turned into the head's frame, and the head's frame not moved.
    #[test]
    fn one_picture_is_the_head_s_eye() {
        let orientation = Quat::from_rotation_vector([0.2, 0.5, -0.1]);
        let eye = one(orientation);
        let [x, y, z] = orientation.columns();
        let turned = [[x[0], y[0], z[0], 0.0], [x[1], y[1], z[1], 0.0], [x[2], y[2], z[2], 0.0], [0.0, 0.0, 0.0, 1.0]];
        let projection = projection(FOV, ASPECT);
        assert_eq!(eye.world, multiply(&projection, &turned));
        assert_eq!(eye.on_head, projection.map(|[x, y, _, w]| [x, y, w, w]));
    }

    /// Each face of the unit cube is a square of its four corners, half a unit out
    /// along its normal, of two triangles that wind counter-clockwise seen from
    /// outside.
    #[test]
    fn the_cube_s_faces_wind_outwards() {
        let (points, triangles) = &*CUBE;
        for face in points.chunks(4) {
            let normal = face[0].normal;
            assert_eq!(normal.iter().map(|c| c.abs()).sum::<f32>(), 1.0, "{face:?}");
            for point in face {
                assert_eq!(point.normal, normal);
                assert!(point.at.iter().all(|c| c.abs() == 0.5), "{point:?}");
                assert_eq!(dot(point.at, normal), 0.5, "{point:?}");
            }
        }
        for triangle in triangles.chunks(3) {
            let [a, b, c] = [0, 1, 2].map(|i| points[usize::from(triangle[i])]);
            assert!(triangle.iter().all(|&i| i / 4 == triangle[0] / 4), "{triangle:?}");
            assert_eq!(dot(cross(minus(b.at, a.at), minus(c.at, a.at)), a.normal), 1.0, "{triangle:?}");
        }
    }

    /// A box's model scales the unit cube, turns it and moves it, and the box is
    /// drawn as an instance of the cube by its model and its colour, opaque.
    #[test]
    fn a_box_is_drawn_by_its_model_and_its_colour() {
        let rotation = Quat::from_rotation_vector([0.3, -0.7, 0.2]);
        let (at, size) = ([0.4, -0.2, -2.0], [0.1, 0.5, 2.0]);
        let boxes = [cuboid(at, rotation, size, [255, 51, 0])];
        let scene = Scene { boxes: vec![&boxes], ..looking(Quat::IDENTITY, None) };
        let instances: Vec<_> = scene.instances().collect();
        assert_eq!(instances, [Instance { model: boxes[0].model, color: [255, 51, 0, 255] }]);
        for Point { at: point, .. } in CUBE.0 {
            let moved = moved(&boxes[0].model, point);
            let [x, y, z] = rotation.rotate(std::array::from_fn(|i| point[i] * size[i]));
            assert!(near(moved, [x + at[0], y + at[1], z + at[2]]), "{moved:?}");
        }
    }

    /// Each view's boxes are drawn in turn, of at most `MAX_BOXES` in all.
    #[test]
    fn a_frame_draws_its_views_boxes_up_to_the_budget() {
        let views: Vec<Vec<Cuboid>> = (0..=PANELS)
            .map(|view| {
                (0..VIEW_BOXES)
                    .map(|n| cuboid([n as f32, view as f32, -2.0], Quat::IDENTITY, [0.1; 3], [0; 3]))
                    .collect()
            })
            .collect();
        let boxes = views.iter().map(Vec::as_slice).collect();
        let scene = Scene { boxes, ..looking(Quat::IDENTITY, None) };
        let instances: Vec<_> = scene.instances().collect();
        assert_eq!(instances.len(), MAX_BOXES);
        let drawn = views.iter().flatten().zip(&instances);
        assert!(drawn.into_iter().all(|(cuboid, instance)| instance.model == cuboid.model));
    }

    /// The panel `spatial` fits volumes to is where `placed` puts the panel's pixels.
    #[test]
    fn a_panel_for_the_volumes_is_where_its_pixels_are() {
        let point = [100.0, 700.0];
        for n in 0..PANELS {
            let Panel { top_left, across, down, pixel } = panel(n);
            let at: [f32; 3] =
                std::array::from_fn(|i| top_left[i] + (point[0] * across[i] + point[1] * down[i]) * pixel);
            let placed = placed(n, [Quad { rect: [point, point.map(|c| c + 1.0)], uv: SOLID, color: [0; 4] }]);
            assert!(near(at, placed[5].at), "{n}: {at:?}");
        }
    }

    /// A quad is two triangles that share its diagonal from its bottom left to its
    /// top right, coloured from its top to its bottom, in the atlas's rectangle
    /// from its top left.
    #[test]
    fn a_quad_is_two_triangles_over_its_rectangle() {
        let (bottom, top) = ([1, 2, 3, 4], [5, 6, 7, 8]);
        let uv = [[0.25, 0.5], [0.75, 1.0]];
        let vertices = quad([-2.0, 1.0, -1.0], [4.0, 0.0, 0.0], [0.0, -2.0, 0.0], [top, bottom], uv);
        let corners = [[-2.0, -1.0], [2.0, -1.0], [2.0, 1.0], [-2.0, -1.0], [2.0, 1.0], [-2.0, 1.0]];
        for (vertex, [x, y]) in vertices.iter().zip(corners) {
            assert!(near(vertex.at, [x, y, -1.0]), "{vertex:?}");
            assert_eq!(vertex.uv, [if x < 0.0 { 0.25 } else { 0.75 }, if y > 0.0 { 0.5 } else { 1.0 }]);
            assert_eq!(vertex.color, if y < 0.0 { bottom } else { top });
        }
    }

    /// Ahead is the panel whose middle is nearest in yaw to the eyes' look,
    /// however the head is pitched, but the one ahead before stays until the
    /// look is 5° past its edge, and while the head is pitched steeply.
    #[test]
    fn ahead_is_the_panel_faced() {
        let turned = |yaw: f32, pitch: f32| {
            let pitch = Quat::from_rotation_vector([pitch.to_radians(), 0.0, 0.0]);
            Quat::from_rotation_vector([0.0, yaw.to_radians(), 0.0]) * pitch
        };
        for (yaw, panel) in [(0.0, 0), (45.0, 1), (-45.0, 7), (-20.0, 0), (180.0, 4), (-170.0, 4)] {
            for (pitch, was) in [(0.0, 0), (30.0, 3), (-55.0, 6), (0.0, 4)] {
                assert_eq!(ahead(turned(yaw, pitch), was), panel, "{yaw}° {pitch}° after {was}");
            }
        }
        // 22.5° is the edge between the first two; -22.5° between the last and the
        // first; ±157.5° either side of behind.
        let edges = [(26.0, 0, 0), (28.0, 0, 1), (19.0, 1, 1), (17.0, 1, 0), (-26.0, 0, 0), (-28.0, 0, 7)];
        let round = [(-19.0, 7, 7), (-17.0, 7, 0), (170.0, 4, 4), (-155.0, 4, 4), (-151.0, 4, 5), (151.0, 4, 3)];
        for (yaw, was, panel) in edges.into_iter().chain(round) {
            assert_eq!(ahead(turned(yaw, 0.0), was), panel, "{yaw}° after {was}");
        }
        for pitch in [-65.0, 70.0] {
            assert_eq!(ahead(turned(90.0, pitch), 0), 0, "{pitch}°");
        }
    }

    /// The gaze is where the look meets a panel, at the pixel `placed` puts there:
    /// facing a panel, its middle; at its edges, just inside or none; and none on a
    /// panel aside or behind.
    #[test]
    fn the_gaze_is_where_the_look_meets_a_panel() {
        let turned = |yaw: f32, pitch: f32| {
            Quat::from_rotation_vector([0.0, yaw, 0.0]) * Quat::from_rotation_vector([pitch, 0.0, 0.0])
        };
        let [width, height] = PANEL_PIXELS.map(|side| side as f32);
        let close = |point: [f32; 2], to: [f32; 2], by: f32| point.iter().zip(to).all(|(a, b)| (a - b).abs() < by);
        for panel in 0..PANELS {
            let at = turned(panel as f32 * TAU / PANELS as f32, 0.0);
            assert!(gaze(at, panel).is_some_and(|point| close(point, [width / 2.0, height / 2.0], 0.01)), "{panel}");
            // A quarter turn aside, and behind.
            for other in [2, 4] {
                assert_eq!(gaze(at, (panel + other) % PANELS), None, "{panel}");
            }
        }
        // Just inside each edge, by about 6 pixels, then as far past it: left, right,
        // top and bottom.
        let [across, down] = [HALF_WIDTH, HALF_HEIGHT].map(|half| (half / RADIUS).atan());
        let edges = [
            (across, 0.0, [0.0, height / 2.0]),
            (-across, 0.0, [width, height / 2.0]),
            (0.0, down, [width / 2.0, 0.0]),
            (0.0, -down, [width / 2.0, height]),
        ];
        for (yaw, pitch, edge) in edges {
            assert!(
                gaze(turned(yaw * 0.99, pitch * 0.99), 0).is_some_and(|point| close(point, edge, 10.0)),
                "{edge:?}"
            );
            assert_eq!(gaze(turned(yaw * 1.01, pitch * 1.01), 0), None, "{edge:?}");
        }
        // Anywhere on a panel, `placed` puts the pixel of the gaze on the look.
        let at = turned(0.9, 0.1);
        let point = gaze(at, 1).unwrap();
        let corner = placed(1, [Quad { rect: [point, point.map(|c| c + 1.0)], uv: SOLID, color: [0; 4] }])[5].at;
        let distance = corner.iter().map(|c| c * c).sum::<f32>().sqrt();
        assert!(near(corner.map(|c| c / distance), at.rotate([0.0, 0.0, -1.0])), "{corner:?}");
    }

    /// The ring's panels are solid and slightly see-through, the first grey and
    /// ahead, the next ones an eighth of a turn further left each.
    #[test]
    fn the_ring_turns_left_around_the_viewer() {
        let ring = Ring::new("A GPU");
        assert!(ring.panels[0][..6].iter().all(|Vertex { color: [r, g, b, _], .. }| r == g && g == b));
        for (panel, vertices) in ring.panels.iter().map(|vertices| &vertices[..6]).enumerate() {
            let (sin, cos) = (panel as f32 * TAU / PANELS as f32).sin_cos();
            // The two corners of the diagonal twice, the others once: the centre.
            let centre = std::array::from_fn(|i| vertices.iter().map(|v| v.at[i]).sum::<f32>() / 6.0);
            assert!(near(centre, [-sin * RADIUS, 0.0, -cos * RADIUS]), "{panel}: {centre:?}");
            for vertex in vertices {
                let [x, y, z] = vertex.at;
                let across = (x - centre[0]).hypot(z - centre[2]);
                assert!((across - HALF_WIDTH).abs() < 1e-5 && y.abs() == HALF_HEIGHT, "{vertex:?}");
                assert_eq!((vertex.color[3], vertex.uv), (PANEL_ALPHA, SOLID[0]));
            }
        }
    }

    /// Where on `panel` a point is, in its pixels from its top left, and how far in
    /// front of it, in metres.
    fn on(panel: usize, at: [f32; 3]) -> [f32; 3] {
        let (top_left, [x, _, z]) = frame(panel);
        let off: [f32; 3] = std::array::from_fn(|i| at[i] - top_left[i]);
        [(off[0] * x + off[2] * z) / PIXEL, -off[1] / PIXEL, off[0] * -z + off[2] * x]
    }

    /// After each panel, its label is on it, read left to right and top down from
    /// the middle of the ring: on the first, its title at its top left, within its
    /// margin.
    #[test]
    fn the_labels_are_on_their_panels() {
        let ring = Ring::new("A GPU");
        let size = PANEL_PIXELS.map(|side| side as f32);
        for (panel, vertices) in ring.panels.iter().enumerate() {
            let label = label(panel, "A GPU");
            let quads: Vec<_> = vertices[6..].chunks(6).collect();
            assert!(!quads.is_empty() && quads.len() == label.len());
            // Each where its label's quad is: its top left its last corner, its
            // bottom right its second.
            let near = |[x, y, _]: [f32; 3], [ex, ey]: [f32; 2]| (x - ex).abs() < 0.01 && (y - ey).abs() < 0.01;
            for (quad, panels::Quad { rect: [top_left, bottom_right], .. }) in quads.iter().zip(&label) {
                assert!(
                    near(on(panel, quad[5].at), *top_left) && near(on(panel, quad[1].at), *bottom_right),
                    "{quad:?}"
                );
            }
            for vertex in quads.concat() {
                let [x, y, depth] = on(panel, vertex.at);
                assert!((0.0..size[0]).contains(&x) && (0.0..size[1]).contains(&y), "{vertex:?}");
                assert!(depth.abs() < 1e-5, "{vertex:?}");
                assert_eq!(vertex.color, TEXT_COLOR);
            }
            // Each quad's top left, its last corner.
            let corners: Vec<_> = quads.iter().map(|quad| on(panel, quad[5].at)).collect();
            assert!(corners.windows(2).all(|pair| pair[0][0] < pair[1][0] || pair[0][1] < pair[1][1]), "{panel}");
            if panel == 0 {
                let [x, y, _] = corners[0];
                assert!((MARGIN - 8.0..MARGIN).contains(&x) && (MARGIN..MARGIN + 0.5 * TITLE).contains(&y), "{x} {y}");
            }
        }
    }

    /// What an app's view shows of a panel replaces the panel's own, and quads are
    /// placed where they are in the panel's pixels, above it too, as chrome is. A
    /// view's background, the panel's whole pixels, is exactly where the panel is.
    #[test]
    fn an_app_s_view_replaces_its_panel() {
        let quad = |rect| Quad { rect, uv: SOLID, color: [1, 2, 3, 4] };
        let quads = [quad([[10.0, -40.0], [30.0, -20.0]]), quad([[100.0, 200.0], [300.0, 400.0]])];
        let ring = Ring::new("A GPU");
        let mut shown: [Option<Shown>; PANELS] = Default::default();
        shown[2] = Some(Shown { vertices: placed(2, quads).into(), boxes: Arc::default() });
        let world = ring.world(&shown);
        assert_eq!(world.len(), PANELS);
        for (panel, part) in world.iter().enumerate() {
            assert_eq!(
                *part,
                if panel == 2 { &shown[2].as_ref().unwrap().vertices[..] } else { &ring.panels[panel][..] }
            );
        }
        for (vertices, Quad { rect: [top_left, bottom_right], .. }) in world[2].chunks(6).zip(&quads) {
            let [[x, y, depth], [right, bottom, _]] = [on(2, vertices[5].at), on(2, vertices[1].at)];
            assert!((x - top_left[0]).abs() < 0.01 && (y - top_left[1]).abs() < 0.01, "{vertices:?}");
            assert!((right - bottom_right[0]).abs() < 0.01 && (bottom - bottom_right[1]).abs() < 0.01, "{vertices:?}");
            assert!(depth.abs() < 1e-5 && vertices.iter().all(|v| v.color == [1, 2, 3, 4]), "{vertices:?}");
        }
        let background = placed(0, [quad([[0.0; 2], PANEL_PIXELS.map(|side| side as f32)])]);
        for (corner, own) in background.iter().zip(&ring.panels[0][..6]) {
            assert!(near(corner.at, own.at), "{corner:?} {own:?}");
        }
    }

    /// A panel places at most its share of a frame's vertices, and its label, even
    /// of a GPU with the longest name a driver gives, fits it.
    #[test]
    fn a_panel_places_at_most_its_share() {
        let quad = Quad { rect: [[0.0; 2], [1.0; 2]], uv: SOLID, color: [255; 4] };
        assert_eq!(placed(3, vec![quad; PANEL_QUADS + 10]).len(), 6 * PANEL_QUADS);
        assert!(label(0, &"W".repeat(255)).len() <= EXTRA_QUADS);
    }

    /// An app's view has the whole panel, about 24 pixels to the em of body text.
    #[test]
    fn the_viewport_is_the_panel_in_body_text() {
        let Viewport { columns, rows, pixel_width, pixel_height } = VIEWPORT;
        assert_eq!([columns, rows, pixel_width, pixel_height], [83, 28, 1292, 861]);
        let em = pixel_height as f32 / rows as f32 / LINE_HEIGHT;
        assert!((BODY..BODY * 1.05).contains(&em), "{em}");
    }

    /// The reticle is the atlas's disc, ahead of the eyes.
    #[test]
    fn the_reticle_is_the_disc_ahead_of_the_eyes() {
        for Vertex { at: [x, y, z], uv, color } in *RETICLE {
            assert_eq!([x.abs(), y.abs(), z], [RETICLE_HALF_SIDE, RETICLE_HALF_SIDE, -RETICLE_AT]);
            assert_eq!(uv, [DISC[usize::from(x > 0.0)][0], DISC[usize::from(y < 0.0)][1]]);
            assert_eq!(color, RETICLE_COLOR);
        }
    }
}
