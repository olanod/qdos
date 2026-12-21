//! The neck model: the head turns about a pivot in the neck, and the eyes turn
//! with it, so turning the head moves them.

use crate::quat::{self, Quat};

/// A wearer's neck and eyes, in metres: the eye between the two is `to_eye` from
/// the pivot, in the head's frame, and each eye `ipd` / 2 from it along the head's
/// x, the left at -x.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Neck {
    pub to_eye: [f32; 3],
    pub ipd: f32,
}

/// An average adult's, as glasses do not measure the wearer's: the eye 8.05 cm
/// ahead of the pivot and 7.5 cm above it, as Oculus's SDK 0.4 has it by default,
/// and the eyes 63 mm apart, the mean of adults' (Dodgson, 2004).
pub const NECK: Neck = Neck { to_eye: [0.0, 0.075, -0.0805], ipd: 0.063 };

impl Neck {
    /// Where the eye between the two is from the pivot, as `orientation` turns the
    /// head.
    pub fn eye(&self, orientation: Quat) -> [f32; 3] {
        orientation.rotate(self.to_eye)
    }

    /// How far each eye is from the eye between them along the head's x: the
    /// left's, then the right's.
    pub fn eyes(&self) -> [f32; 2] {
        [-self.ipd / 2.0, self.ipd / 2.0]
    }

    /// How far from the pivot the eyes go: however the head turns, each eye, and
    /// the one between them, is within the sphere of this radius about it.
    pub fn reach(&self) -> f32 {
        let [x, y, z] = self.to_eye;
        self.eyes().map(|aside| quat::norm([x + aside, y, z])).into_iter().fold(0.0, f32::max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quat::tests::near;
    use std::f32::consts::{FRAC_PI_2, PI};

    /// Upright, the eye is 8.05 cm ahead of the pivot and 7.5 cm above it;
    /// turned, it turns with the head, and stays as far from the pivot.
    #[test]
    fn the_eye_turns_about_the_pivot() {
        assert_eq!(NECK.eye(Quat::IDENTITY), [0.0, 0.075, -0.0805]);
        // A quarter turn to the left: the eye is to the left of the pivot.
        let left = NECK.eye(Quat::from_rotation_vector([0.0, FRAC_PI_2, 0.0]));
        assert!(near(left, [-0.0805, 0.075, 0.0], 1e-6), "{left:?}");
        // Looking down a quarter turn: below the pivot, and ahead of it.
        let down = NECK.eye(Quat::from_rotation_vector([-FRAC_PI_2, 0.0, 0.0]));
        assert!(near(down, [0.0, -0.0805, -0.075], 1e-6), "{down:?}");
        // Turned round: behind it.
        assert!(near(NECK.eye(Quat::from_rotation_vector([0.0, PI, 0.0])), [0.0, 0.075, 0.0805], 1e-6));
        for v in [[0.3, -0.2, 0.1], [1.0, 2.0, -0.5], [0.0, 0.0, 3.0]] {
            let from_pivot = quat::norm(NECK.eye(Quat::from_rotation_vector(v)));
            assert!((from_pivot - quat::norm(NECK.to_eye)).abs() < 1e-6, "{v:?}");
        }
    }

    /// The eyes are half their distance either side of the one between them, the
    /// left at -x; the reach is that of either, about 11.45 cm, beyond the 11 cm of
    /// the one between.
    #[test]
    fn the_reach_is_an_eye_s() {
        assert_eq!(NECK.eyes(), [-0.0315, 0.0315]);
        let [x, y, z] = NECK.to_eye;
        for aside in NECK.eyes() {
            assert!((quat::norm([x + aside, y, z]) - NECK.reach()).abs() < 1e-7);
        }
        assert!((NECK.reach() - 0.1145).abs() < 1e-4 && quat::norm(NECK.to_eye) < NECK.reach() - 0.004);
    }
}
