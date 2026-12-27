//! How a phone is tilted, for a world in it to sway: from how its user holds it, however that is.

use std::time::Duration;

/// How far it is to be turned, in radians, for the user to lean as far as they can.
const MOST: f32 = 0.2;
/// How far it is followed, likewise: who tilts it further than `MOST`, but not than this, and back is about where they
/// were.
const FAR: f32 = 0.35;
/// How far from the middle still is the middle, likewise: as far as it is assumed that a hand trembles that holds it
/// still, also on a bus.
const TREMBLES: f32 = 0.03;
/// How long it takes until a new way to hold it is as good as the last, as a power of e.
const HELD: Duration = Duration::from_secs(4);
/// How slow a hand that holds it still turns it, in radians a second.
const STILL: f32 = 0.03;
/// How fast a sensor may say that a phone turns which rests, and how long it takes to know that, as a power of e.
const DRIFTS: f32 = 0.1;
const KNOWN: Duration = Duration::from_secs(10);
/// In how many steps it leans from the middle to the end: each is a frame to draw.
const STEPS: f32 = 50.0;

#[derive(Default)]
pub struct Tilt {
    /// How far the user looks at it from the right, and from above, each in radians.
    at: [f32; 2],
    /// How fast it seems to turn as it rests.
    drifts: [f32; 2],
}

impl Tilt {
    /// It turned for so long, this fast about its own ways to the right and up, in radians a second, as it is upright:
    /// the picture on it is turned by so many `quarters` to the right against that. What is no number is no turn.
    pub fn turns(&mut self, speeds: [f32; 2], past: Duration, quarters: u32) {
        if !speeds.iter().all(|speed| speed.is_finite()) {
            return;
        }
        let left = |of: Duration| (-past.div_duration_f32(of)).exp();
        let mut turned = [0.0; 2];
        for ((turned, speed), drifts) in turned.iter_mut().zip(speeds).zip(&mut self.drifts) {
            if speed.abs() < DRIFTS {
                *drifts += (speed - *drifts) * (1.0 - left(KNOWN));
            }
            let speed = speed - *drifts;
            *turned = if speed.abs() < STILL { 0.0 } else { speed * past.as_secs_f32() };
        }
        let [x, y] = turned;
        let [x, y] = [[x, y], [-y, x], [-x, -y], [y, -x]][quarters as usize % 4];
        // Turned to the right, it is seen from the left.
        for (at, turned) in self.at.iter_mut().zip([-y, x]) {
            *at = (*at * left(HELD) + turned).clamp(-FAR, FAR);
        }
    }

    /// As it is held now is the middle: what is known of the sensor stays.
    pub fn begins(&mut self) {
        self.at = [0.0; 2];
    }

    /// How far the user leans to the right, and up, of 1.
    pub fn leans(&self) -> [f32; 2] {
        self.at.map(|at| {
            let off = (at.abs() - TREMBLES).max(0.0) / (MOST - TREMBLES);
            (off.min(1.0) * STEPS).round().copysign(at) / STEPS
        })
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;

    const EVENT: Duration = Duration::from_millis(20);

    /// How fast a hand turns it, at the `nth` event, that holds it still on a bus: as it breathes, sways, is shaken and
    /// trembles, each so many times a second and as far as so many radians.
    fn trembles(nth: usize) -> f32 {
        let time = nth as f32 * EVENT.as_secs_f32();
        let each = [(0.25, 0.006), (1.1, 0.006), (2.3, 0.006), (9.0, 0.001)];
        each.iter().map(|(often, far)| far * TAU * often * (TAU * often * time).sin()).sum()
    }

    /// It leans the other way than the phone turns, on the picture's own sides, as far as that; and comes to rest in
    /// the middle, however the phone is held then, where a hand that trembles leaves it.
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
            // It is there some seconds later, and stays.
            let still = |nth| [trembles(nth), trembles(nth + 70)];
            (0..600).for_each(|nth| tilt.turns(still(nth), EVENT, quarters));
            for nth in 600..5000 {
                tilt.turns(still(nth), EVENT, quarters);
                assert_eq!(tilt.leans(), [0.0; 2], "{turns:?} {quarters}: {nth}");
            }
        }
    }

    /// 12° are all the way, and half of that much less; and who goes further and back is about where they were.
    #[test]
    fn a_small_tilt_is_enough() {
        let turn = |tilt: &mut Tilt, degrees: f32| {
            let speed = degrees.to_radians() / (25.0 * EVENT.as_secs_f32());
            (0..25).for_each(|_| tilt.turns([speed, 0.0], EVENT, 0));
            tilt.leans()[1]
        };
        for (degrees, least, most) in [(12.0, 0.95, 1.0), (6.0, 0.3, 0.5), (20.0, 1.0, 1.0)] {
            let mut tilt = Tilt::default();
            let (there, back) = (turn(&mut tilt, degrees), turn(&mut tilt, -degrees));
            assert!((least..=most).contains(&there) && back.abs() < 0.25, "{degrees}: {there}, {back}");
        }
    }

    /// A sensor that always says it turns a little doesn't keep it from the middle; and what is no number is skipped,
    /// as the first that it says too.
    #[test]
    fn a_bad_sensor_leaves_it_in_the_middle() {
        for drift in [0.035, -0.09] {
            let mut tilt = Tilt::default();
            for bad in [f32::INFINITY, f32::NAN] {
                tilt.turns([bad, 0.0], Duration::ZERO, 0);
                tilt.turns([0.0, bad], EVENT, 0);
            }
            assert_eq!(tilt.leans(), [0.0; 2]);
            (0..3000).for_each(|_| tilt.turns([drift, -drift], EVENT, 0));
            assert_eq!(tilt.leans(), [0.0; 2], "{drift}");
            // It needn't learn that again.
            tilt.begins();
            (0..500).for_each(|_| tilt.turns([drift, -drift], EVENT, 0));
            assert_eq!(tilt.leans(), [0.0; 2], "{drift}");
            // And it is still followed.
            (0..25).for_each(|_| tilt.turns([0.7, 0.0], EVENT, 0));
            assert!(tilt.leans()[1] > 0.8);
        }
    }
}
