//! What a frame shows, and the camera that shows it: the head's eye, looking down
//! its -z with its y up, through a perspective of the glasses' field of view. The
//! shapes are `scene.wgsl`'s: a ring of panels in the world, which stays where it is
//! as the head turns, and a marker on the head, which turns with it.

use glasses::Quat;

/// The panels in the ring, as many as `scene.wgsl` has; the marker is the instance
/// after them.
pub const PANELS: u32 = 8;
/// The nearest that is drawn, in metres. Nothing is too far.
const NEAR: f32 = 0.1;

/// A 4×4 matrix, by its columns, as WGSL takes it.
pub type Matrix = [[f32; 4]; 4];

/// What a frame shows.
pub struct Scene {
    /// What turns the head's frame into the world's.
    pub orientation: Quat,
    /// The field of view across the screen's diagonal, in radians.
    pub fov: f32,
}

impl Scene {
    /// What takes the world, and what takes the head's frame, to clip space, for a
    /// screen `aspect` wide for 1 high.
    pub fn clips(&self, aspect: f32) -> [Matrix; 2] {
        let projection = projection(self.fov, aspect);
        // The world turned into the head's frame: by the orientation's inverse,
        // whose columns are its rows.
        let [x, y, z] = self.orientation.columns();
        let view = [[x[0], y[0], z[0], 0.0], [x[1], y[1], z[1], 0.0], [x[2], y[2], z[2], 0.0], [0.0, 0.0, 0.0, 1.0]];
        [multiply(&projection, &view), projection]
    }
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
        let [cx, cy, cz, w] = std::array::from_fn(|row| clip[0][row] * x + clip[1][row] * y + clip[2][row] * z + clip[3][row]);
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
    /// the right; the marker stays in the middle.
    #[test]
    fn the_world_turns_against_the_head_and_the_marker_with_it() {
        let orientation = Quat::from_rotation_vector([0.0, FRAC_PI_4, 0.0]);
        let [world, on_head] = Scene { orientation, fov: FOV }.clips(ASPECT);
        let second = [-FRAC_PI_4.sin() * 2.5, 0.0, -FRAC_PI_4.cos() * 2.5];
        assert!(near(shown(&world, second).0, [0.0, 0.0, NEAR / 2.5]));
        let ([x, y, _], front) = shown(&world, [0.0, 0.0, -2.5]);
        assert!(x > 1.0 && y.abs() < 1e-4 && front, "{x}");
        assert!(near(shown(&on_head, [0.0, 0.0, -1.5]).0, [0.0, 0.0, NEAR / 1.5]));
    }
}
