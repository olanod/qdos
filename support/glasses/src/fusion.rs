//! The head's orientation from a motion sensor's samples: Mahony's complementary
//! filter (Mahony, Hamel and Pflimlin, "Nonlinear complementary filters on the
//! special orthogonal group", 2008), which integrates the gyroscope and pulls its
//! estimate of up towards the accelerometer's, so that pitch and roll do not drift.
//!
//! Yaw has nothing to pull it: it drifts with what is left of the gyroscope's bias,
//! which shifts as the sensor warms. So the bias is learnt all along, from short
//! windows of the gyroscope's readings in which the head is nearly still: their
//! spread is small, as a moving head's is not, and their mean is near the bias
//! learnt, as a turn's is not, however slow and steady. Each such window's mean
//! moves the bias a little, so that a head's small movements, which come and go,
//! average out.

use crate::{
    G, Sample,
    quat::{Quat, cross, norm},
};

/// Up, in the world's frame.
const UP: [f32; 3] = [0.0, 1.0, 0.0];
/// Ahead, in the head's frame, and in the world's where the head faced first.
const AHEAD: [f32; 3] = [0.0, 0.0, -1.0];
/// How strongly the accelerometer corrects the estimate, a second: an error fades
/// in about 2 s.
const PULL: f32 = 0.5;
/// The accelerometer corrects only while it feels about gravity alone, within this
/// part of it: not while the head moves hard.
const GRAVITY_ONLY: f32 = 0.1;
/// How long a window of readings is, in seconds.
const WINDOW: f32 = 0.2;
/// A window is of a nearly still head if the readings' spread (their standard
/// deviation, over the three axes) is under `SPREAD`, and their mean is within
/// `NEAR_BIAS` of the bias: 1.5° and 2° a second, in radians.
const SPREAD: f32 = 0.026;
const NEAR_BIAS: f32 = 0.035;
/// The bias follows the means of such windows over this many seconds.
const LEARN: f32 = 5.0;
/// A step between samples longer than this, in seconds, is not integrated: the
/// sensor stopped, or its clock jumped. The next step starts from where it ends.
const LONGEST_STEP: f32 = 0.1;

/// The head's orientation, as samples come.
#[derive(Default)]
pub struct Fusion {
    /// What turns the head's frame into the world's; none before the first sample.
    orientation: Option<Quat>,
    /// The time of the last sample.
    last: u64,
    /// The gyroscope's bias, in radians a second.
    bias: [f32; 3],
    /// The readings of the window being gathered.
    window: Window,
    /// How many windows the bias was learnt from.
    learnt: f32,
}

/// Readings of the gyroscope: for how long, how many, and the sums of them and of
/// their squares.
#[derive(Default)]
struct Window {
    time: f32,
    count: f32,
    sum: [f32; 3],
    squares: [f32; 3],
}

impl Fusion {
    /// What turns a direction in the head's frame into the world's, whose y is up
    /// and whose -z is where the head faced at the first sample; none before it.
    pub fn orientation(&self) -> Option<Quat> {
        self.orientation
    }

    /// The same orientation and bias for a sensor that starts anew, whose clock may do so too: until its first sample
    /// the head counts as still.
    pub fn restarted(&self) -> Fusion {
        Fusion { orientation: self.orientation, bias: self.bias, learnt: self.learnt, ..Fusion::default() }
    }

    /// Turns the world about up so that ahead is where the head faces. Returns how
    /// far it faced from ahead before, in radians, turning left positive: for a
    /// head that faced ahead, the yaw drifted. Nothing before the first sample, or
    /// while the head faces nearly straight up or down, where which way it turned
    /// is not clear.
    pub fn recenter(&mut self) -> Option<f32> {
        let orientation = self.orientation?;
        let [x, _, z] = orientation.rotate(AHEAD);
        // Within 12° of straight up or down.
        if x.hypot(z) <= 0.2 {
            return None;
        }
        let yaw = (-x).atan2(-z);
        self.orientation = Some((Quat::from_rotation_vector([0.0, -yaw, 0.0]) * orientation).normalized());
        Some(yaw)
    }

    /// Takes `sample` in: the first that feels gravity sets the orientation level
    /// with it, facing ahead. One with a value that is not finite, or not after the
    /// last taken, is left out.
    pub fn update(&mut self, sample: &Sample) {
        let Sample { time, gyro, accel } = *sample;
        if !gyro.iter().chain(&accel).all(|v| v.is_finite()) {
            return;
        }
        let Some(orientation) = self.orientation else {
            let level = Quat::between(accel, UP);
            if level.is_finite() {
                (self.orientation, self.last) = (Some(level), time);
            }
            return;
        };
        let Some(step) = time.checked_sub(self.last).filter(|&ns| ns > 0) else { return };
        self.last = time;
        let dt = step as f32 / 1e9;
        if dt > LONGEST_STEP {
            return;
        }
        self.learn(gyro, dt);
        let mut turn = zip(gyro, self.bias, |w, bias| w - bias);
        let felt = norm(accel);
        if (felt - G).abs() < GRAVITY_ONLY * G {
            // Turning about the cross product of where up is felt and where it is
            // thought to be moves the latter towards the former.
            let error = cross(accel.map(|a| a / felt), orientation.conjugate().rotate(UP));
            turn = zip(turn, error, |w, e| w + PULL * e);
        }
        let turned = (orientation * Quat::from_rotation_vector(turn.map(|w| w * dt))).normalized();
        if turned.is_finite() {
            self.orientation = Some(turned);
        }
    }

    /// Adds `gyro`, read over `dt`, to the window; once it is long enough, moves the
    /// bias towards its mean if the head was nearly still, and starts the next.
    fn learn(&mut self, gyro: [f32; 3], dt: f32) {
        let window = &mut self.window;
        window.time += dt;
        window.count += 1.0;
        window.sum = zip(window.sum, gyro, |sum, w| sum + w);
        window.squares = zip(window.squares, gyro, |squares, w| squares + w * w);
        if window.time < WINDOW {
            return;
        }
        let mean = window.sum.map(|sum| sum / window.count);
        let variance = zip(window.squares, mean, |squares, mean| (squares / window.count - mean * mean).max(0.0));
        let spread = variance.iter().sum::<f32>().sqrt();
        let off = zip(mean, self.bias, |mean, bias| mean - bias);
        if spread < SPREAD && norm(off) < NEAR_BIAS {
            // Over the first windows, their plain mean, as no bias was learnt yet.
            self.learnt += 1.0;
            let learnt = (window.time / LEARN).max(1.0 / self.learnt).min(1.0);
            self.bias = zip(self.bias, off, |bias, off| bias + off * learnt);
        }
        *window = Window::default();
    }
}

fn zip(a: [f32; 3], b: [f32; 3], f: impl Fn(f32, f32) -> f32) -> [f32; 3] {
    [f(a[0], b[0]), f(a[1], b[1]), f(a[2], b[2])]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quat::tests::near;
    use std::f32::consts::{FRAC_PI_2, TAU};

    const LEVEL: [f32; 3] = [0.0, G, 0.0];

    /// `fusion` fed `seconds` of samples at 1 kHz, from `start` ms, of `gyro` and `accel`.
    fn feed(fusion: &mut Fusion, start: u64, seconds: u64, gyro: [f32; 3], accel: [f32; 3]) {
        for ms in start..start + seconds * 1000 {
            fusion.update(&Sample { time: ms * 1_000_000, gyro, accel });
        }
    }

    /// The angle between two directions, in degrees.
    fn degrees(a: [f32; 3], b: [f32; 3]) -> f32 {
        let cos = (a[0] * b[0] + a[1] * b[1] + a[2] * b[2]) / norm(a) / norm(b);
        cos.clamp(-1.0, 1.0).acos().to_degrees()
    }

    /// A gyroscope's noise: uniform, within `amplitude`, from a seeded generator.
    struct Noise(u32, f32);

    impl Noise {
        fn next(&mut self) -> [f32; 3] {
            [(); 3].map(|()| {
                self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0) * self.1
            })
        }
    }

    /// Turned 40° to the left and looking 20° down, a recenter is 40° off, and
    /// leaves the head facing ahead, still looking down.
    #[test]
    fn a_recenter_turns_ahead_to_where_the_head_faces() {
        let mut fusion = Fusion::default();
        assert_eq!(fusion.recenter(), None);
        let pitched = |left: f32, down: f32| {
            Quat::from_rotation_vector([0.0, left.to_radians(), 0.0])
                * Quat::from_rotation_vector([down.to_radians(), 0.0, 0.0])
        };
        fusion.orientation = Some(pitched(40.0, -20.0));
        assert!((fusion.recenter().unwrap() - 40f32.to_radians()).abs() < 1e-5);
        let facing = fusion.orientation().unwrap().rotate(AHEAD);
        let down = -20f32.to_radians();
        assert!(near(facing, [0.0, down.sin(), -down.cos()], 1e-5), "{facing:?}");
        assert!(fusion.recenter().unwrap().abs() < 1e-5);
        // Looking nearly straight down, nothing is recentered.
        fusion.orientation = Some(pitched(40.0, -85.0));
        assert_eq!(fusion.recenter(), None);
        assert_eq!(fusion.orientation(), Some(pitched(40.0, -85.0)));
    }

    /// A sensor that starts anew goes on from where the head was, though its clock begins again, and no turn is made up
    /// for the time between.
    #[test]
    fn a_restarted_sensor_goes_on_from_the_same_heading() {
        let left = |fusion: &Fusion| {
            let [x, _, z] = fusion.orientation().unwrap().rotate(AHEAD);
            (-x).atan2(-z).to_degrees()
        };
        for start in [0, 60_000, 9_000_000] {
            let mut fusion = Fusion::default();
            feed(&mut fusion, 3_600_000, 1, [0.0, FRAC_PI_2, 0.0], LEVEL);
            let mut fusion = fusion.restarted();
            assert!((left(&fusion) - 90.0).abs() < 1.0, "from {start} ms: {}", left(&fusion));
            feed(&mut fusion, start, 1, [0.0, -FRAC_PI_2, 0.0], LEVEL);
            assert!(left(&fusion).abs() < 1.0, "from {start} ms: {}", left(&fusion));
        }
    }

    /// A quarter turn a second to the left, for a second, faces left.
    #[test]
    fn a_steady_turn_integrates_to_its_angle() {
        let mut fusion = Fusion::default();
        feed(&mut fusion, 0, 1, [0.0, FRAC_PI_2, 0.0], LEVEL);
        fusion.update(&Sample { time: 1_000_000_000, gyro: [0.0; 3], accel: LEVEL });
        let facing = fusion.orientation().unwrap().rotate(AHEAD);
        assert!(near(facing, [-1.0, 0.0, 0.0], 0.01), "{facing:?}");
    }

    /// The first sample sets the orientation from gravity alone: a head that looks
    /// up by 30° feels gravity tilted back.
    #[test]
    fn the_first_sample_levels_the_orientation() {
        let mut fusion = Fusion::default();
        let tilted = Quat::from_rotation_vector([30f32.to_radians(), 0.0, 0.0]).conjugate().rotate(LEVEL);
        fusion.update(&Sample { time: 5, gyro: [0.0; 3], accel: tilted });
        let facing = fusion.orientation().unwrap().rotate(AHEAD);
        assert!(near(facing, [0.0, 0.5, -0.866], 1e-3), "{facing:?}");
    }

    /// A gyroscope off by 6° a second about x, too far from the bias to be learnt,
    /// would pitch the head through a full turn a minute; gravity holds it within
    /// the bias over the pull, about 11°, and it stays there.
    #[test]
    fn gravity_keeps_pitch_from_drifting() {
        let mut fusion = Fusion::default();
        let up = |fusion: &Fusion| fusion.orientation().unwrap().conjugate().rotate([0.0, 1.0, 0.0]);
        feed(&mut fusion, 0, 30, [0.1, 0.0, 0.0], LEVEL);
        let at_30 = degrees(up(&fusion), [0.0, 1.0, 0.0]);
        feed(&mut fusion, 30_000, 30, [0.1, 0.0, 0.0], LEVEL);
        let at_60 = degrees(up(&fusion), [0.0, 1.0, 0.0]);
        assert!(at_60 < 12.0 && (at_60 - at_30).abs() < 0.1, "{at_30}° then {at_60}°");
    }

    /// A still head's gyroscope bias is learnt: after a minute, yaw drifts by little
    /// more over the next ten seconds, where the bias alone would turn it 6°.
    #[test]
    fn a_still_heads_bias_is_learnt() {
        let mut fusion = Fusion::default();
        let bias = [0.01, 0.01, 0.01];
        feed(&mut fusion, 0, 60, bias, LEVEL);
        let before = fusion.orientation().unwrap().rotate(AHEAD);
        feed(&mut fusion, 60_000, 10, bias, LEVEL);
        let drift = degrees(fusion.orientation().unwrap().rotate(AHEAD), before);
        assert!(drift < 0.2, "{drift}°");
    }

    /// A slow, steady turn, 2.5° a second for 20 s with the sensor's noise, is not
    /// learnt as bias: the head ends facing 50° to the left, as it turned.
    #[test]
    fn a_slow_steady_turn_is_not_learnt() {
        let mut fusion = Fusion::default();
        let mut noise = Noise(7, 0.003);
        let turn = 2.5f32.to_radians();
        for ms in 0..25_000u64 {
            let rate = if ms >= 5_000 { turn } else { 0.0 };
            let gyro = zip([0.0, rate, 0.0], noise.next(), |w, n| w + n);
            fusion.update(&Sample { time: ms * 1_000_000, gyro, accel: LEVEL });
        }
        let expected = Quat::from_rotation_vector([0.0, turn * 20.0, 0.0]).rotate(AHEAD);
        let off = degrees(fusion.orientation().unwrap().rotate(AHEAD), expected);
        assert!(off < 0.5, "{off}° off");
    }

    /// Worn for a quarter of an hour: the head moves a little all along about each
    /// axis, up to 0.8° a second, and turns 60° to the left and back every minute;
    /// the gyroscope's bias drifts as it warms, from 0.3° to 0.1° a second about
    /// each axis, which unlearnt would turn the view 180°. After the first minute,
    /// the view's heading stays within 6° of the head's.
    #[test]
    fn a_bias_that_drifts_while_worn_is_followed() {
        let mut fusion = Fusion::default();
        let (mut truth, mut noise) = (Quat::IDENTITY, Noise(11, 0.003));
        let (dt, minutes) = (0.001, 15);
        let heading = |q: Quat| {
            let [x, _, z] = q.rotate(AHEAD);
            x.atan2(-z).to_degrees()
        };
        let mut worst = 0f32;
        for ms in 0..minutes * 60_000u64 {
            let t = ms as f32 * dt;
            let small = |phase: f32| {
                0.5f32.to_radians() * (TAU * 0.25 * t + phase).sin()
                    + 0.3f32.to_radians() * (TAU * 0.7 * t + phase).sin()
            };
            // 10 s into each minute, over 2 s each way.
            let turn = match t % 60.0 {
                into if (10.0..12.0).contains(&into) => 30f32.to_radians(),
                into if (12.0..14.0).contains(&into) => -30f32.to_radians(),
                _ => 0.0,
            };
            let moving = [small(0.0), small(1.0) + turn, small(2.0)];
            truth = (truth * Quat::from_rotation_vector(moving.map(|w| w * dt))).normalized();
            let bias = (0.3 - 0.2 * t / (minutes as f32 * 60.0)).to_radians();
            let gyro = zip(moving, noise.next(), |w, n| w + n + bias);
            fusion.update(&Sample { time: ms * 1_000_000, gyro, accel: truth.conjugate().rotate(LEVEL) });
            if ms % 1000 == 0 && t > 60.0 {
                let off = (heading(fusion.orientation().unwrap()) - heading(truth) + 540.0) % 360.0 - 180.0;
                worst = worst.max(off.abs());
            }
        }
        assert!(worst < 6.0, "{worst}° off at worst");
    }

    /// Samples not finite, out of order or after a gap turn nothing.
    #[test]
    fn a_bad_sample_or_gap_turns_nothing() {
        let mut fusion = Fusion::default();
        fusion.update(&Sample { time: 1_000_000, gyro: [0.0; 3], accel: LEVEL });
        let turning = [0.0, 1.0, 0.0];
        for (time, gyro) in [(2_000_000, [f32::NAN; 3]), (500_000, turning), (900_000_000, turning)] {
            fusion.update(&Sample { time, gyro, accel: LEVEL });
        }
        fusion.update(&Sample { time: 0, gyro: [0.0; 3], accel: [f32::INFINITY; 3] });
        assert_eq!(fusion.orientation(), Some(Quat::IDENTITY));
    }
}
