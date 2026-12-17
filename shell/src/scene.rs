//! What a frame shows, and the camera that shows it: the head's eye, looking down
//! its -z with its y up, through a perspective of the glasses' field of view. It
//! shows quads, built here and drawn by `quads.wgsl` in the shapes of `panels`'
//! atlas: a ring of labelled panels in the world, which stays where it is as the
//! head turns, and a round reticle on the head, which turns with it. Distances are
//! in metres.

use std::f32::consts::{PI, TAU};

use glasses::Quat;
use panels::{Color, DISC, LINE_HEIGHT, SOLID, Uv};

/// The nearest that is drawn, in metres. Nothing is too far.
const NEAR: f32 = 0.1;
/// The panels in the ring around the viewer, the first ahead of where the head faced
/// at the start and the next ones turning left, each as far, as wide and as high.
pub const PANELS: usize = 8;
const RADIUS: f32 = 2.5;
const HALF_WIDTH: f32 = 0.6;
const HALF_HEIGHT: f32 = 0.4;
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
/// How far ahead of the eyes the reticle is, half the side of its quad, and its
/// colour. Its disc is three quarters as wide as the quad: 3 cm in radius.
const RETICLE_AT: f32 = 1.5;
const RETICLE_HALF_SIDE: f32 = 0.04;
const RETICLE_COLOR: Color = [255, 217, 51, 255];

/// A 4×4 matrix, by its columns, as WGSL takes it.
pub type Matrix = [[f32; 4]; 4];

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

/// One draw: quads, and what takes their space to clip space.
pub struct Layer {
    pub clip: Matrix,
    pub vertices: Vec<Vertex>,
}

/// What a frame shows.
pub struct Scene<'a> {
    /// What turns the head's frame into the world's.
    pub orientation: Quat,
    /// The field of view across the screen's diagonal, in radians.
    pub fov: f32,
    /// The ring, as `ring` builds it.
    pub ring: &'a [Vertex],
}

impl Scene<'_> {
    /// What a frame draws on a screen `aspect` wide for 1 high, in order: the ring
    /// in the world, then the reticle on the head.
    pub fn layers(&self, aspect: f32) -> [Layer; 2] {
        let [world, on_head] = self.clips(aspect);
        [Layer { clip: world, vertices: self.ring.to_vec() }, Layer { clip: on_head, vertices: reticle().to_vec() }]
    }

    /// What takes the world, and what takes the head's frame, to clip space.
    fn clips(&self, aspect: f32) -> [Matrix; 2] {
        let projection = projection(self.fov, aspect);
        // The world turned into the head's frame: by the orientation's inverse,
        // whose columns are its rows.
        let [x, y, z] = self.orientation.columns();
        let view = [[x[0], y[0], z[0], 0.0], [x[1], y[1], z[1], 0.0], [x[2], y[2], z[2], 0.0], [0.0, 0.0, 0.0, 1.0]];
        [multiply(&projection, &view), projection]
    }
}

/// The panels, slightly see-through: the first white, the others round the hues,
/// each lighter at its top; then over each its label, of the GPU named `gpu` on
/// the first.
pub fn ring(gpu: &str) -> Vec<Vertex> {
    let panels = (0..PANELS).map(|panel| {
        let hue = panel as f32 / PANELS as f32;
        let color = |shift: f32| if panel == 0 { 0.9 } else { 0.5 + 0.5 * (TAU * (hue + shift)).cos() };
        let color = [color(0.0), color(0.333), color(0.667)];
        let lit = |light: f32| {
            let [r, g, b] = color.map(|c| unorm(c * light));
            [r, g, b, PANEL_ALPHA]
        };
        let (top_left, across) = frame(panel);
        let (across, down) = (across.map(|a| a * 2.0 * HALF_WIDTH), [0.0, -2.0 * HALF_HEIGHT, 0.0]);
        quad(top_left, across, down, [lit(1.0), lit(0.6)], SOLID)
    });
    let labels = (0..PANELS).flat_map(|panel| {
        let ([x, y, z], across) = frame(panel);
        label(panel, gpu).into_iter().map(move |panels::Quad { rect: [[left, top], [right, bottom]], uv, color }| {
            let top_left = [x + left * PIXEL * across[0], y - top * PIXEL, z + left * PIXEL * across[2]];
            let (across, down) = (across.map(|a| a * (right - left) * PIXEL), [0.0, (top - bottom) * PIXEL, 0.0]);
            quad(top_left, across, down, [color; 2], uv)
        })
    });
    panels.chain(labels).flatten().collect()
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
    let width = (2.0 * HALF_WIDTH / PIXEL - 2.0 * MARGIN) / BODY;
    let title = panels::quads(&title, TITLE, [MARGIN, MARGIN], TEXT_COLOR);
    let lines = panels::wrap(&body, width).enumerate().flat_map(|(line, panels::Line { text, .. })| {
        let top = MARGIN + LINE_HEIGHT * (TITLE + line as f32 * BODY);
        panels::quads(text, BODY, [MARGIN, top], TEXT_COLOR)
    });
    title.chain(lines).collect()
}

/// The reticle, the atlas's disc, ahead of the eyes.
fn reticle() -> [Vertex; 6] {
    let (across, down) = ([2.0 * RETICLE_HALF_SIDE, 0.0, 0.0], [0.0, -2.0 * RETICLE_HALF_SIDE, 0.0]);
    quad([-RETICLE_HALF_SIDE, RETICLE_HALF_SIDE, -RETICLE_AT], across, down, [RETICLE_COLOR; 2], DISC)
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
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_4;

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

    const FOV: f32 = glasses::MODELS[0].fov;
    const ASPECT: f32 = 16.0 / 9.0;

    /// Facing ahead, the first panel is in the middle, and the screen's corner is
    /// half the field of view from it.
    #[test]
    fn ahead_is_the_middle_and_the_corner_half_the_fov_off() {
        let [world, _] = Scene { orientation: Quat::IDENTITY, fov: FOV, ring: &[] }.clips(ASPECT);
        assert!(near(shown(&world, [0.0, 0.0, -2.5]).0, [0.0, 0.0, NEAR / 2.5]));
        let corner = (FOV / 2.0).tan() / (1.0 + ASPECT * ASPECT).sqrt();
        let top_right = shown(&world, [corner * ASPECT, corner, -1.0]).0;
        assert!(near(top_right, [1.0, 1.0, NEAR]), "{top_right:?}");
        assert!(!shown(&world, [0.0, 0.0, 2.5]).1);
    }

    /// Turned 45° to the left, the second panel is in the middle, and the first to
    /// the right; the reticle stays in the middle.
    #[test]
    fn the_world_turns_against_the_head_and_the_reticle_with_it() {
        let orientation = Quat::from_rotation_vector([0.0, FRAC_PI_4, 0.0]);
        let [world, on_head] = Scene { orientation, fov: FOV, ring: &[] }.clips(ASPECT);
        let second = [-FRAC_PI_4.sin() * 2.5, 0.0, -FRAC_PI_4.cos() * 2.5];
        assert!(near(shown(&world, second).0, [0.0, 0.0, NEAR / 2.5]));
        let ([x, y, _], front) = shown(&world, [0.0, 0.0, -2.5]);
        assert!(x > 1.0 && y.abs() < 1e-4 && front, "{x}");
        assert!(near(shown(&on_head, [0.0, 0.0, -1.5]).0, [0.0, 0.0, NEAR / 1.5]));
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

    /// The ring's panels are solid and slightly see-through, the first grey and
    /// ahead, the next ones an eighth of a turn further left each.
    #[test]
    fn the_ring_turns_left_around_the_viewer() {
        let ring = ring("A GPU");
        let panels = &ring[..PANELS * 6];
        assert!(panels[..6].iter().all(|Vertex { color: [r, g, b, _], .. }| r == g && g == b));
        for (panel, vertices) in panels.chunks(6).enumerate() {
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

    /// After the panels, each one's label is on it, read left to right and top
    /// down from the middle of the ring: on the first, its title at its top left,
    /// within its margin. The ring and the reticle fit in a frame.
    #[test]
    fn the_labels_are_on_their_panels() {
        let ring = ring("A GPU");
        assert!(ring.len() + 6 <= crate::gpu::MAX_VERTICES);
        let mut text = ring[PANELS * 6..].chunks(6);
        // Where on its panel a point is, in its pixels from its top left, and how far
        // in front of it, in metres.
        let on = |panel: usize, at: [f32; 3]| {
            let (top_left, [x, _, z]) = frame(panel);
            let off: [f32; 3] = std::array::from_fn(|i| at[i] - top_left[i]);
            [(off[0] * x + off[2] * z) / PIXEL, -off[1] / PIXEL, off[0] * -z + off[2] * x]
        };
        let size = [2.0 * HALF_WIDTH, 2.0 * HALF_HEIGHT].map(|side| side / PIXEL);
        for panel in 0..PANELS {
            let label = label(panel, "A GPU");
            let quads: Vec<_> = text.by_ref().take(label.len()).collect();
            assert!(!quads.is_empty());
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
        assert!(text.next().is_none());
    }

    /// The reticle is the atlas's disc, ahead of the eyes.
    #[test]
    fn the_reticle_is_the_disc_ahead_of_the_eyes() {
        for Vertex { at: [x, y, z], uv, color } in reticle() {
            assert_eq!([x.abs(), y.abs(), z], [RETICLE_HALF_SIDE, RETICLE_HALF_SIDE, -RETICLE_AT]);
            assert_eq!(uv, [DISC[usize::from(x > 0.0)][0], DISC[usize::from(y < 0.0)][1]]);
            assert_eq!(color, RETICLE_COLOR);
        }
    }
}
