//! What a frame shows, and the camera that shows it: the head's eye, looking down
//! its -z with its y up, through a perspective of the glasses' field of view. It
//! shows quads, built here and drawn by `quads.wgsl`: a ring of panels in the world,
//! which stays where it is as the head turns, and a round reticle on the head, which
//! turns with it. Distances are in metres.

use std::f32::consts::TAU;

use glasses::Quat;

/// The nearest that is drawn, in metres. Nothing is too far.
const NEAR: f32 = 0.1;
/// The panels in the ring around the viewer, the first ahead of where the head faced
/// at the start and the next ones turning left, each as far, as wide and as high.
const PANELS: usize = 8;
const RADIUS: f32 = 2.5;
const HALF_WIDTH: f32 = 0.6;
const HALF_HEIGHT: f32 = 0.4;
/// The panels' alpha: a little of what is behind them shows through.
const PANEL_ALPHA: u8 = 204;
/// How far ahead of the eyes the reticle is, half the side of its quad, and its
/// colour. Its disc is three quarters as wide as the quad: 3 cm in radius.
const RETICLE_AT: f32 = 1.5;
const RETICLE_HALF_SIDE: f32 = 0.04;
const RETICLE_COLOR: Color = [255, 217, 51, 255];
/// The texture's side, in texels; its disc's radius, and how far from the disc's
/// edge its distance field reaches, both in texels.
const TEXELS: u32 = 64;
const DISC: f32 = 24.0;
const SPREAD: f32 = 8.0;
/// The parts of the texture a quad shows: the disc, and for a solid quad the disc's
/// middle, where the field is all inside. An atlas that replaces the disc keeps
/// such a texel, with its neighbours inside too, for `SOLID` to point at.
const DISC_UV: Uv = [[0.0, 0.0], [1.0, 1.0]];
const SOLID: Uv = [[0.5, 0.5], [0.5, 0.5]];

/// A 4×4 matrix, by its columns, as WGSL takes it.
pub type Matrix = [[f32; 4]; 4];
/// Red, green, blue, and straight alpha.
pub type Color = [u8; 4];
/// A rectangle of the texture, from its top left to its bottom right, each from
/// (0, 0), the texture's top left, to (1, 1), its bottom right.
type Uv = [[f32; 2]; 2];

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

/// A signed distance field of one channel, row by row from the top: 128 on a shape's
/// edge, more inside, less outside.
pub struct Texture {
    pub width: u32,
    pub height: u32,
    pub texels: Vec<u8>,
}

/// What a frame shows.
pub struct Scene {
    /// What turns the head's frame into the world's.
    pub orientation: Quat,
    /// The field of view across the screen's diagonal, in radians.
    pub fov: f32,
}

impl Scene {
    /// What a frame draws on a screen `aspect` wide for 1 high, in order: the ring
    /// in the world, then the reticle on the head.
    pub fn layers(&self, aspect: f32) -> [Layer; 2] {
        let [world, on_head] = self.clips(aspect);
        [Layer { clip: world, vertices: ring() }, Layer { clip: on_head, vertices: reticle().to_vec() }]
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

/// The texture the quads sample: the distance field of a disc in its middle, the
/// reticle's, as glyphs will be drawn.
pub fn texture() -> Texture {
    let middle = TEXELS as f32 / 2.0;
    let texels = (0..TEXELS * TEXELS).map(|texel| {
        let (x, y) = ((texel % TEXELS) as f32 + 0.5 - middle, (texel / TEXELS) as f32 + 0.5 - middle);
        unorm(0.5 + (DISC - x.hypot(y)) / (2.0 * SPREAD))
    });
    Texture { width: TEXELS, height: TEXELS, texels: texels.collect() }
}

/// The panels, slightly see-through: the first white, the others round the hues,
/// each lighter at its top.
fn ring() -> Vec<Vertex> {
    let quads = (0..PANELS).map(|panel| {
        let (sin, cos) = (panel as f32 * TAU / PANELS as f32).sin_cos();
        let hue = panel as f32 / PANELS as f32;
        let color = |shift: f32| if panel == 0 { 0.9 } else { 0.5 + 0.5 * (TAU * (hue + shift)).cos() };
        let color = [color(0.0), color(0.333), color(0.667)];
        let lit = |light: f32| {
            let [r, g, b] = color.map(|c| unorm(c * light));
            [r, g, b, PANEL_ALPHA]
        };
        let (centre, right) = ([-sin * RADIUS, 0.0, -cos * RADIUS], [cos * HALF_WIDTH, 0.0, -sin * HALF_WIDTH]);
        quad(centre, right, [0.0, HALF_HEIGHT, 0.0], [lit(0.6), lit(1.0)], SOLID)
    });
    quads.flatten().collect()
}

/// The reticle, the texture's disc, ahead of the eyes.
fn reticle() -> [Vertex; 6] {
    let (right, up) = ([RETICLE_HALF_SIDE, 0.0, 0.0], [0.0, RETICLE_HALF_SIDE, 0.0]);
    quad([0.0, 0.0, -RETICLE_AT], right, up, [RETICLE_COLOR; 2], DISC_UV)
}

/// A rectangle around `centre`, `right` and `up` from it to its sides, as two
/// triangles: coloured `bottom` at its bottom and `top` at its top, in the shape
/// the texture's distance field has in `uv`.
fn quad(centre: [f32; 3], right: [f32; 3], up: [f32; 3], [bottom, top]: [Color; 2], uv: Uv) -> [Vertex; 6] {
    let corner = |x: f32, y: f32| Vertex {
        at: std::array::from_fn(|i| centre[i] + x * right[i] + y * up[i]),
        uv: std::array::from_fn(|i| {
            // How far across the corner is, from the left and from the top.
            let across = [(1.0 + x) / 2.0, (1.0 - y) / 2.0][i];
            uv[0][i] + across * (uv[1][i] - uv[0][i])
        }),
        color: if y < 0.0 { bottom } else { top },
    };
    let [bottom_left, bottom_right, top_right, top_left] =
        [corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0)];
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
        let [world, _] = Scene { orientation: Quat::IDENTITY, fov: FOV }.clips(ASPECT);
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
        let [world, on_head] = Scene { orientation, fov: FOV }.clips(ASPECT);
        let second = [-FRAC_PI_4.sin() * 2.5, 0.0, -FRAC_PI_4.cos() * 2.5];
        assert!(near(shown(&world, second).0, [0.0, 0.0, NEAR / 2.5]));
        let ([x, y, _], front) = shown(&world, [0.0, 0.0, -2.5]);
        assert!(x > 1.0 && y.abs() < 1e-4 && front, "{x}");
        assert!(near(shown(&on_head, [0.0, 0.0, -1.5]).0, [0.0, 0.0, NEAR / 1.5]));
    }

    /// A quad is two triangles that share its diagonal from its bottom left to its
    /// top right, coloured from its bottom to its top, in the texture's rectangle
    /// from its top left.
    #[test]
    fn a_quad_is_two_triangles_over_its_rectangle() {
        let (bottom, top) = ([1, 2, 3, 4], [5, 6, 7, 8]);
        let uv = [[0.25, 0.5], [0.75, 1.0]];
        let vertices = quad([0.0, 0.0, -1.0], [2.0, 0.0, 0.0], [0.0, 1.0, 0.0], [bottom, top], uv);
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
        let ring = ring();
        assert_eq!(ring.len(), PANELS * 6);
        assert!(ring[..6].iter().all(|Vertex { color: [r, g, b, _], .. }| r == g && g == b));
        for (panel, vertices) in ring.chunks(6).enumerate() {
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

    /// The reticle is the texture's disc, ahead of the eyes.
    #[test]
    fn the_reticle_is_the_disc_ahead_of_the_eyes() {
        for Vertex { at: [x, y, z], uv, color } in reticle() {
            assert_eq!([x.abs(), y.abs(), z], [RETICLE_HALF_SIDE, RETICLE_HALF_SIDE, -RETICLE_AT]);
            assert_eq!(uv, [if x < 0.0 { 0.0 } else { 1.0 }, if y > 0.0 { 0.0 } else { 1.0 }]);
            assert_eq!(color, RETICLE_COLOR);
        }
    }

    /// The texture is the distance field of a disc of 24 texels' radius: all inside
    /// around its middle, which `SOLID` samples between four texels; its edge
    /// between the 24th and the 25th texel out; all outside in the corners.
    #[test]
    fn the_texture_is_a_disc_s_distance_field() {
        let Texture { width, height, texels } = texture();
        assert_eq!(texels.len(), (width * height) as usize);
        let at = |x: u32, y: u32| texels[(y * width + x) as usize];
        let (middle, last) = (width / 2, width - 1);
        assert_eq!(SOLID, [[0.5, 0.5]; 2]);
        for (x, y) in [(middle - 1, middle - 1), (middle, middle - 1), (middle - 1, middle), (middle, middle)] {
            assert_eq!(at(x, y), 255);
        }
        assert_eq!((at(0, 0), at(last, last)), (0, 0));
        assert!(at(middle + 23, middle) > 128 && at(middle + 24, middle) < 128);
    }
}
