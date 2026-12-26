//! How a phone is tilted, for a world in it to sway: from how its user holds it, however that is.

use std::time::Duration;

/// How far it is to be turned, in radians, for the user to lean as far as they can.
const MOST: f32 = 0.35;
/// How long it takes until a new way to hold it is as good as the last, as a power of e.
const HELD: Duration = Duration::from_secs(4);
/// How slow a hand that holds it still turns it, in radians a second.
const STILL: f32 = 0.03;
/// In how many steps it leans from the middle to the end: each is a frame to draw.
const STEPS: f32 = 50.0;

/// How far the user looks at it from the right, and from above, each in radians.
#[derive(Default)]
pub struct Tilt([f32; 2]);

impl Tilt {
    /// It turned for so long, this fast about its own ways to the right and up, in radians a second, as it is upright:
    /// the picture on it is turned by so many `quarters` to the right against that.
    pub fn turns(&mut self, [x, y]: [f32; 2], past: Duration, quarters: u32) {
        let [x, y] = [[x, y], [-y, x], [-x, -y], [y, -x]][quarters as usize % 4];
        let left = (-past.div_duration_f32(HELD)).exp();
        // Turned to the right, it is seen from the left.
        for (at, speed) in self.0.iter_mut().zip([-y, x]) {
            let turned = if speed.abs() < STILL { 0.0 } else { speed * past.as_secs_f32() };
            *at = (*at * left + turned).clamp(-MOST, MOST);
        }
    }

    /// How far the user leans to the right, and up, of 1.
    pub fn leans(&self) -> [f32; 2] {
        self.0.map(|at| (at / MOST * STEPS).round() / STEPS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENT: Duration = Duration::from_millis(20);

    /// It leans the other way than the phone turns, on the picture's own sides, as far as that; and comes to rest in
    /// the middle, however the phone is held then.
    #[test]
    fn the_user_leans_as_the_phone_tilts() {
        for (turns, quarters, to) in [
            // Its right edge away from the user, and then its upper one towards them.
            ([0.0, 0.7], 0, [-1.0, 0.0]),
            ([0.7, 0.0], 0, [0.0, 1.0]),
            ([0.7, 0.0], 1, [-1.0, 0.0]),
            ([0.0, 0.7], 2, [1.0, 0.0]),
            ([0.7, 0.0], 3, [1.0, 0.0]),
        ] {
            let mut tilt = Tilt::default();
            (0..50).for_each(|_| tilt.turns(turns, EVENT, quarters));
            let leans = tilt.leans();
            assert!((0..2).all(|n| (leans[n] - to[n]).abs() < 0.03), "{turns:?} {quarters}: {leans:?}");
            // As a hand trembles.
            (0..1500).for_each(|n| tilt.turns([0.02 * (n as f32).sin(), 0.01], EVENT, quarters));
            assert_eq!(tilt.leans(), [0.0; 2]);
        }
    }
}
