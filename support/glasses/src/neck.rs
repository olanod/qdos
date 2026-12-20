//! The neck model: the head turns about a pivot in the neck, and the eye turns
//! with it, so turning the head moves the eye.

use crate::quat::{self, Quat};

/// A neck: the eye is `to_eye` from the pivot, in the head's frame, in metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Neck {
    pub to_eye: [f32; 3],
}

/// An average adult's neck, as glasses do not measure the wearer's: the eye 8.05
/// cm ahead of the pivot and 7.5 cm above it, as Oculus's SDK 0.4 has it by
/// default.
pub const NECK: Neck = Neck { to_eye: [0.0, 0.075, -0.0805] };

impl Neck {
    /// Where the eye is from the pivot, as `orientation` turns the head.
    pub fn eye(&self, orientation: Quat) -> [f32; 3] {
        orientation.rotate(self.to_eye)
    }

    /// How far the eye is from the pivot: however the head turns, it is on the
    /// sphere of this radius about it.
    pub fn reach(&self) -> f32 {
        quat::norm(self.to_eye)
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
            assert!((quat::norm(NECK.eye(Quat::from_rotation_vector(v))) - NECK.reach()).abs() < 1e-6, "{v:?}");
        }
        assert!((NECK.reach() - 0.110).abs() < 1e-3);
    }
}
