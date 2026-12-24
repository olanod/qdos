//! The head's orientation without its small tremble, for what moves with it to move smoothly:
//! the 1€ filter (Casiez, Roussel and Vogel, 2012), a low-pass whose cutoff rises with the
//! speed, for rotations.

use std::time::Duration;

use crate::quat::{Quat, norm};

/// Up to how fast, in Hz, what a still head does is followed; and how much faster for each
/// radian a second that it turns. So an even turn is followed at most 1 / (2π × `EACH`)
/// radians late, 0.08°, however fast it is.
const STILL: f32 = 1.0;
const EACH: f32 = 120.0;
/// The same for how fast the head turns, itself measured without its tremble.
const SPEED: f32 = 1.5;
/// Farther than this, in radians, it is not followed but there at once: the head was
/// recentred, or not seen for a while.
const FAR: f32 = 0.1;

/// Follows the head, the closer the faster it turns.
#[derive(Clone, Copy, Debug, Default)]
pub struct Steady(Option<Following>);

#[derive(Clone, Copy, Debug)]
struct Following {
    /// The head as it was read last, and when.
    head: Quat,
    time: Duration,
    /// How fast it turns about each axis, in radians a second.
    speed: [f32; 3],
    steady: Quat,
}

impl Steady {
    /// Takes in the `head`'s orientation at `time`.
    pub fn follow(&mut self, head: Quat, time: Duration) {
        let was = self.0.filter(|was| norm((was.steady.conjugate() * head).rotation_vector()) < FAR);
        let next = match was {
            Some(Following { head: last, time: then, speed, steady }) => {
                let step = time.saturating_sub(then).as_secs_f32();
                if step == 0.0 {
                    return;
                }
                // How much of the way is gone in the step, for what is followed up to `rate`.
                let gone = |rate: f32| 1.0 - (-std::f32::consts::TAU * rate * step).exp();
                let turned = (last.conjugate() * head).rotation_vector();
                let mut speed = speed;
                for (speed, turned) in speed.iter_mut().zip(turned) {
                    *speed += gone(SPEED) * (turned / step - *speed);
                }
                let part = gone(STILL + EACH * norm(speed));
                let to_go = (steady.conjugate() * head).rotation_vector();
                let steady = (steady * Quat::from_rotation_vector(to_go.map(|turn| part * turn))).normalized();
                Following { head, time, speed, steady }
            }
            None => Following { head, time, speed: [0.0; 3], steady: head },
        };
        self.0 = Some(next);
    }

    /// Where the head is without its tremble, once it was followed.
    pub fn orientation(&self) -> Option<Quat> {
        self.0.map(|following| following.steady)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    /// How often a second the sensor of the glasses reports.
    const REPORTS: usize = 1000;

    /// How far, in degrees, a head that turns left to `yaw` degrees by the time in seconds is
    /// ahead of where it is followed to, at each report of so many `seconds`.
    fn late(seconds: usize, yaw: impl Fn(f32) -> f32) -> Vec<f32> {
        let mut steady = Steady::default();
        let late = (0..seconds * REPORTS).map(|report| {
            let time = report as f32 / REPORTS as f32;
            let head = Quat::from_rotation_vector([0.0, yaw(time).to_radians(), 0.0]);
            steady.follow(head, Duration::from_secs(9) + Duration::from_secs_f32(time));
            (steady.orientation().unwrap().conjugate() * head).rotation_vector()[1].to_degrees()
        });
        late.collect()
    }

    fn most(late: &[f32]) -> f32 {
        late.iter().fold(0.0, |most, late| most.max(late.abs()))
    }

    /// A turn is followed closely, the closer the faster it goes: one that sets off at once at
    /// 60° a second is half a degree late at first, and a twentieth later on; and one to a key 5°
    /// aside, in 0.3 s, is a quarter of a degree late on its way, and arrives with the head.
    #[test]
    fn a_turn_is_followed() {
        for (speed, first, then) in [(5.0, 0.2, 0.08), (60.0, 0.51, 0.06), (300.0, 1.1, 0.01)] {
            let late = late(2, |t| speed * (t - 0.5).max(0.0));
            assert!(most(&late) < first && late[2 * REPORTS - 1] < then, "{speed}: {}", most(&late));
        }
        let late = late(1, |t| {
            let part = (t / 0.3).min(1.0);
            5.0 * part.powi(3) * (10.0 - 15.0 * part + 6.0 * part * part)
        });
        assert!(most(&late) < 0.3 && most(&late[300..]) < 0.02, "{}", most(&late));
    }

    /// Of a tremble 6 times a second a quarter is left if it is 0.03° to either side, and 0.4 if
    /// it is 0.1°; more of a slow sway, which is the head going somewhere.
    #[test]
    fn a_tremble_is_left_out() {
        for (hz, far, left) in [(1.0, 0.1, 0.9), (4.0, 0.03, 0.4), (6.0, 0.03, 0.28), (8.0, 0.03, 0.2), (6.0, 0.1, 0.4)]
        {
            let shake = |t: f32| far * (TAU * hz * t).sin();
            let late = late(4, shake);
            let steady = late.iter().enumerate().map(|(n, late)| shake(n as f32 / REPORTS as f32) - late);
            let steady = most(&steady.skip(2 * REPORTS).collect::<Vec<_>>());
            assert!(steady < far * left, "{hz} Hz: {steady}");
        }
    }

    /// What is read twice for the same time tells nothing new.
    #[test]
    fn a_time_told_twice_changes_nothing() {
        let mut steady = Steady::default();
        steady.follow(Quat::IDENTITY, Duration::from_secs(9));
        for degrees in [0.0f32, 1.0] {
            steady.follow(Quat::from_rotation_vector([0.0, degrees.to_radians(), 0.0]), Duration::from_secs(9));
            assert_eq!(steady.orientation(), Some(Quat::IDENTITY));
        }
    }

    /// It is not followed to where it can't have turned by itself, but there at once.
    #[test]
    fn a_head_that_is_elsewhere_is_there_at_once() {
        assert!(most(&late(1, |t| if t < 0.5 { 0.0 } else { 40.0 })) < 1e-3);
    }
}
