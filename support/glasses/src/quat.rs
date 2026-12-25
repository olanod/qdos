//! Rotations as unit quaternions.

use std::ops::Mul;

/// A rotation, as a unit quaternion `w + xi + yj + zk`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quat {
    pub w: f32,
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Quat {
    pub const IDENTITY: Quat = Quat { w: 1.0, x: 0.0, y: 0.0, z: 0.0 };

    /// The rotation by `|v|` radians about `v`.
    pub fn from_rotation_vector(v: [f32; 3]) -> Quat {
        let angle = norm(v);
        if angle < 1e-9 {
            // To first order, which keeps a small rotation's axis.
            return Quat { w: 1.0, x: v[0] / 2.0, y: v[1] / 2.0, z: v[2] / 2.0 }.normalized();
        }
        let (sin, cos) = (angle / 2.0).sin_cos();
        let [x, y, z] = v.map(|c| c / angle * sin);
        Quat { w: cos, x, y, z }
    }

    /// The rotation's angle, at most half a turn, times its axis.
    pub fn rotation_vector(self) -> [f32; 3] {
        // The other of the two quaternions of a rotation goes the longer way.
        let Quat { w, x, y, z } = if self.w < 0.0 { self.negated() } else { self };
        let sin = norm([x, y, z]);
        let by = if sin < 1e-9 { 2.0 } else { 2.0 * sin.atan2(w) / sin };
        [x, y, z].map(|c| by * c)
    }

    /// The shortest rotation that turns the direction `from` into `to`; for opposite ones about
    /// what of x is across them, or of y if they are nearer to x.
    pub fn between(from: [f32; 3], to: [f32; 3]) -> Quat {
        let ([x, y, z], dot) = (cross(from, to), dot(from, to));
        let w = dot + norm(from) * norm(to);
        if w < 1e-6 * norm(from) * norm(to) {
            let axis = if from[0].abs() < 0.7 * norm(from) { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
            let [x, y, z] = cross(cross(from, axis), from);
            return Quat { w: 0.0, x, y, z }.normalized();
        }
        Quat { w, x, y, z }.normalized()
    }

    /// The inverse rotation.
    pub fn conjugate(self) -> Quat {
        Quat { w: self.w, x: -self.x, y: -self.y, z: -self.z }
    }

    /// The other quaternion of the same rotation.
    fn negated(self) -> Quat {
        Quat { w: -self.w, x: -self.x, y: -self.y, z: -self.z }
    }

    pub fn normalized(self) -> Quat {
        let n = (self.w * self.w + self.x * self.x + self.y * self.y + self.z * self.z).sqrt();
        Quat { w: self.w / n, x: self.x / n, y: self.y / n, z: self.z / n }
    }

    /// `v` turned by this rotation.
    pub fn rotate(self, v: [f32; 3]) -> [f32; 3] {
        let u = [self.x, self.y, self.z];
        let t = cross(u, v).map(|c| 2.0 * c);
        let [a, b, c] = cross(u, t);
        [v[0] + self.w * t[0] + a, v[1] + self.w * t[1] + b, v[2] + self.w * t[2] + c]
    }

    /// The rotation as a matrix, by its columns: where it turns x, y and z.
    pub fn columns(self) -> [[f32; 3]; 3] {
        [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].map(|axis| self.rotate(axis))
    }

    pub(crate) fn is_finite(self) -> bool {
        [self.w, self.x, self.y, self.z].iter().all(|c| c.is_finite())
    }
}

impl Mul for Quat {
    type Output = Quat;

    /// The rotation by `other`, then by `self`.
    fn mul(self, other: Quat) -> Quat {
        let (a, b) = (self, other);
        Quat {
            w: a.w * b.w - a.x * b.x - a.y * b.y - a.z * b.z,
            x: a.w * b.x + a.x * b.w + a.y * b.z - a.z * b.y,
            y: a.w * b.y - a.x * b.z + a.y * b.w + a.z * b.x,
            z: a.w * b.z + a.x * b.y - a.y * b.x + a.z * b.w,
        }
    }
}

pub(crate) fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub(crate) fn norm(v: [f32; 3]) -> f32 {
    dot(v, v).sqrt()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_2;

    pub fn near(a: [f32; 3], b: [f32; 3], tolerance: f32) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() <= tolerance)
    }

    #[test]
    fn a_quarter_turn_about_y_turns_ahead_to_the_left() {
        let left = Quat::from_rotation_vector([0.0, FRAC_PI_2, 0.0]);
        assert!(near(left.rotate([0.0, 0.0, -1.0]), [-1.0, 0.0, 0.0], 1e-6));
        assert!(near(left.conjugate().rotate(left.rotate([0.3, 0.2, 0.1])), [0.3, 0.2, 0.1], 1e-6));
        let up = Quat::from_rotation_vector([FRAC_PI_2, 0.0, 0.0]);
        assert!(near((left * up).rotate([0.0, 0.0, -1.0]), [0.0, 1.0, 0.0], 1e-6));
        assert!(near((up * left).rotate([0.0, 0.0, -1.0]), [-1.0, 0.0, 0.0], 1e-6));
        // z turns to x.
        assert!(near(left.columns()[2], [1.0, 0.0, 0.0], 1e-6));
    }

    #[test]
    fn a_rotation_gives_its_vector() {
        for v in [[0.0; 3], [1e-5, 0.0, -2e-5], [0.3, -1.2, 0.4], [0.0, 3.1, 0.0]] {
            let turn = Quat::from_rotation_vector(v);
            assert!([turn, turn.negated()].iter().all(|turn| near(turn.rotation_vector(), v, 1e-5)), "{v:?}");
        }
        // The shorter way round.
        assert!(near(
            Quat::from_rotation_vector([0.0, 4.0, 0.0]).rotation_vector(),
            [0.0, 4.0 - 4.0 * FRAC_PI_2, 0.0],
            1e-5
        ));
    }

    #[test]
    fn between_turns_one_direction_into_the_other() {
        for (from, to) in [([0.0, 1.0, 0.0], [0.0, 0.0, -2.0]), ([1.0, 2.0, 3.0], [-3.0, 1.0, 0.5])] {
            let turned = Quat::between(from, to).rotate(from);
            assert!(near(turned.map(|c| c / norm(from)), to.map(|c| c / norm(to)), 1e-6), "{turned:?}");
        }
        for from in [[0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.6, 0.0, 0.8], [0.8, 0.6, 0.0]] {
            let to = from.map(|c: f32| -c);
            assert!(near(Quat::between(from, to).rotate(from), to, 1e-6), "{from:?}");
        }
    }
}
