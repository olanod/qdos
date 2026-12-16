//! The head's orientation from a motion sensor's samples: Mahony's complementary
//! filter (Mahony, Hamel and Pflimlin, "Nonlinear complementary filters on the
//! special orthogonal group", 2008), which integrates the gyroscope and pulls its
//! estimate of up towards the accelerometer's, so that pitch and roll do not drift.
//!
//! Yaw has nothing to pull it: it drifts with what is left of the gyroscope's bias,
//! which shifts as the sensor warms. So the bias is learnt all along, from the means
//! of short windows of the gyroscope's readings in which the head was nearly still.
//! Whatever turn of the head such a mean holds is learnt as bias, and so lost from
//! the view: a head's small movements, which come and go, cost nothing in the end,
//! but a slow pan, whose way back is too quick to be learnt, is lost for good. No
//! gyroscope tells a slow enough pan from bias; so a window is learnt by how still
//! it is, to lose as little of a pan as can be:
//!
//! - **Set down**, the glasses read the sensor's noise alone: a small spread. Such a
//!   window's mean is the bias, learnt within seconds, however far from it.
//! - **Worn**, a head is never that still. Once the bias is known, each axis of such
//!   a window's mean is learnt only if near the bias, and counts for no more than a
//!   worn head's small movements shift it by: a pan's is further, or counts for
//!   less than it holds. Over its first windows, the bias of glasses that start worn
//!   is their plain mean.

use crate::{
    G, Sample,
    quat::{Quat, cross, norm},
};

/// Up, in the world's frame.
const UP: [f32; 3] = [0.0, 1.0, 0.0];
/// How strongly the accelerometer corrects the estimate, a second: an error fades
/// in about 2 s.
const PULL: f32 = 0.5;
/// The accelerometer corrects only while it feels about gravity alone, within this
/// part of it: not while the head moves hard.
const GRAVITY_ONLY: f32 = 0.1;
/// How long a window of readings is, in seconds.
const WINDOW: f32 = 0.2;
/// The spread of a window's readings (their standard deviation, over the three
/// axes) of glasses set down, under 0.25° a second, in radians: the XREAL Air 2
/// Pro's noise is 0.13°; the board's log of #41 saw a worn head's median at 0.5°.
const SET_DOWN: f32 = 0.0044;
/// The spread of a window's readings of a worn head nearly still: 1.5° a second.
const WORN: f32 = 0.026;
/// Each axis of a window's mean is learnt within 2° a second of the bias; worn,
/// once the bias is known, within 1°, and for at most 0.5°.
const NEAR_BIAS: f32 = 0.035;
const NEAR_WORN: f32 = 0.0175;
const AT_MOST: f32 = 0.0087;
/// The bias follows the means of windows set down over this many seconds, and of
/// worn ones over `FOLLOW_WORN`: slower, as they hold the head's slow movements,
/// but not much, as the warming sensor's bias is to be followed.
const FOLLOW: f32 = 5.0;
const FOLLOW_WORN: f32 = 10.0;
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
    /// Whether the bias is known: no longer the plain mean of the windows learnt.
    known: bool,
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
    /// and whose -z is where the head faced at the first sample; the identity before
    /// it.
    pub fn orientation(&self) -> Quat {
        self.orientation.unwrap_or(Quat::IDENTITY)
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
    /// bias towards its mean by how still the head was, and starts the next.
    fn learn(&mut self, gyro: [f32; 3], dt: f32) {
        let window = &mut self.window;
        window.time += dt;
        window.count += 1.0;
        window.sum = zip(window.sum, gyro, |sum, w| sum + w);
        window.squares = zip(window.squares, gyro, |squares, w| squares + w * w);
        if window.time < WINDOW {
            return;
        }
        let Window { time, count, sum, squares } = std::mem::take(window);
        let mean = sum.map(|sum| sum / count);
        let variance = zip(squares, mean, |squares, mean| (squares / count - mean * mean).max(0.0));
        let spread = variance.iter().sum::<f32>().sqrt();
        // How near the bias each axis of the mean is learnt, and the most it counts for.
        let (follow, near, most) = match spread {
            spread if spread < SET_DOWN => (FOLLOW, NEAR_BIAS, NEAR_BIAS),
            spread if spread < WORN && self.known => (FOLLOW_WORN, NEAR_WORN, AT_MOST),
            spread if spread < WORN => (FOLLOW_WORN, NEAR_BIAS, NEAR_BIAS),
            _ => return,
        };
        let off = zip(mean, self.bias, |mean, bias| mean - bias);
        if off.iter().any(|off| off.abs() < near) {
            // Over the first windows, their plain mean, as no bias was learnt yet.
            self.learnt += 1.0;
            let rate = (time / follow).max(1.0 / self.learnt).min(1.0);
            self.bias = zip(
                self.bias,
                off,
                |bias, off| if off.abs() < near { bias + off.clamp(-most, most) * rate } else { bias },
            );
            self.known |= rate <= time / follow;
        }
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

    const AHEAD: [f32; 3] = [0.0, 0.0, -1.0];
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

    /// A quarter turn a second to the left, for a second, faces left.
    #[test]
    fn a_steady_turn_integrates_to_its_angle() {
        let mut fusion = Fusion::default();
        feed(&mut fusion, 0, 1, [0.0, FRAC_PI_2, 0.0], LEVEL);
        fusion.update(&Sample { time: 1_000_000_000, gyro: [0.0; 3], accel: LEVEL });
        let facing = fusion.orientation().rotate(AHEAD);
        assert!(near(facing, [-1.0, 0.0, 0.0], 0.01), "{facing:?}");
    }

    /// The first sample sets the orientation from gravity alone: a head that looks
    /// up by 30° feels gravity tilted back.
    #[test]
    fn the_first_sample_levels_the_orientation() {
        let mut fusion = Fusion::default();
        let tilted = Quat::from_rotation_vector([30f32.to_radians(), 0.0, 0.0]).conjugate().rotate(LEVEL);
        fusion.update(&Sample { time: 5, gyro: [0.0; 3], accel: tilted });
        let facing = fusion.orientation().rotate(AHEAD);
        assert!(near(facing, [0.0, 0.5, -0.866], 1e-3), "{facing:?}");
    }

    /// A gyroscope off by 6° a second about x, too far from the bias to be learnt,
    /// would pitch the head through a full turn a minute; gravity holds it within
    /// the bias over the pull, about 11°, and it stays there.
    #[test]
    fn gravity_keeps_pitch_from_drifting() {
        let mut fusion = Fusion::default();
        let up = |fusion: &Fusion| fusion.orientation().conjugate().rotate([0.0, 1.0, 0.0]);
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
        let before = fusion.orientation().rotate(AHEAD);
        feed(&mut fusion, 60_000, 10, bias, LEVEL);
        let drift = degrees(fusion.orientation().rotate(AHEAD), before);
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
        let off = degrees(fusion.orientation().rotate(AHEAD), expected);
        assert!(off < 0.5, "{off}° off");
    }

    /// The bias of the glasses of #41's board log, set down: 1.257°, 0.233° and
    /// 1.006° a second.
    const BOARD_BIAS: [f32; 3] = [0.021_94, 0.004_07, 0.017_56];
    /// The spread of their readings set down: 0.13° a second.
    const SENSOR_NOISE: f32 = 0.002_3;

    /// A head wearing glasses, as the board's log showed it: a tremor that spreads a
    /// window's readings by 0.6° a second; slow movements about each axis, at a pace
    /// of their own, which shift a window's mean by up to 1.6 times `slow` degrees a
    /// second; and every 45 s, a quick look 30° to the left and back. Every minute, a
    /// slow pan to the left at `pan` degrees a second for 5 s, snapped back in 0.2 s.
    struct Head {
        tremor: Noise,
        slow: f32,
        pan: f32,
    }

    impl Head {
        fn new(slow: f32, pan: f32) -> Head {
            Head { tremor: Noise(5, 0.6f32.to_radians()), slow: slow.to_radians(), pan }
        }

        /// Its angular velocity `t` s after it put the glasses on.
        fn moving(&mut self, t: f32) -> [f32; 3] {
            let look = match t % 45.0 {
                into if (20.0..21.0).contains(&into) => 30.0,
                into if (21.0..22.0).contains(&into) => -30.0,
                _ => 0.0,
            };
            let pan = match t % 60.0 {
                into if (30.0..35.0).contains(&into) => self.pan,
                into if (35.0..35.2).contains(&into) => -self.pan * 25.0,
                _ => 0.0,
            };
            let slow = [0.0, 1.0, 2.0].map(|axis: f32| {
                let (pace, phase) = (1.0 + 0.48 * axis, 1.3 * axis);
                let slow = (TAU * 0.05 * pace * t + phase).sin() + 0.6 * (TAU * 0.13 * pace * t + 2.0 * phase).sin();
                self.slow * slow
            });
            let turn = [0.0, (look + pan).to_radians(), 0.0];
            zip(zip(slow, turn, |slow, turn| slow + turn), self.tremor.next(), |w, tremor| w + tremor)
        }
    }

    /// How far, at worst, the view's heading is from the head's, in degrees, past the
    /// first minute worn: the glasses set down for `set_down` s, then worn by `head`
    /// for `minutes`, their gyroscope's bias the board's, less what it drifts by as
    /// it warms over that time, `warming` degrees a second.
    fn worn(set_down: u64, minutes: u64, mut head: Head, warming: f32) -> f32 {
        let mut fusion = Fusion::default();
        let (mut truth, mut noise, mut worst) = (Quat::IDENTITY, Noise(11, SENSOR_NOISE), 0f32);
        let heading = |q: Quat| {
            let [x, _, z] = q.rotate(AHEAD);
            x.atan2(-z).to_degrees()
        };
        let (set_down, total) = (set_down as f32, (set_down + minutes * 60) * 1000);
        for ms in 0..total {
            let t = ms as f32 / 1000.0;
            let moving = if t < set_down { [0.0; 3] } else { head.moving(t - set_down) };
            truth = (truth * Quat::from_rotation_vector(moving.map(|w| w * 0.001))).normalized();
            let warmed = (warming * ms as f32 / total as f32).to_radians();
            let gyro = zip(zip(moving, noise.next(), |w, n| w + n), BOARD_BIAS, |w, bias| w + bias - warmed);
            fusion.update(&Sample { time: ms * 1_000_000, gyro, accel: truth.conjugate().rotate(LEVEL) });
            if ms % 1000 == 0 && t > set_down + 60.0 {
                let off = (heading(fusion.orientation()) - heading(truth) + 540.0) % 360.0 - 180.0;
                worst = worst.max(off.abs());
            }
        }
        worst
    }

    /// Worn for a quarter of an hour, set down first or not, a head's small
    /// movements, which come and go, keep the view's heading within 4° of the head's,
    /// however slow: the most a worn window counts for, 0.5° a second, is under what
    /// they shift its mean by.
    #[test]
    fn a_worn_heads_small_movements_keep_the_heading() {
        for (set_down, slow) in [(30, 0.4), (0, 0.4), (30, 0.6), (0, 0.6)] {
            let off = worn(set_down, 15, Head::new(slow, 0.0), 0.0);
            assert!(off < 4.0, "{off}° off at worst, {set_down} s set down, moving by {slow}°");
        }
    }

    /// Worn for a quarter of an hour from the start, the gyroscope's bias drifting as
    /// it warms by 0.2° a second about each axis, which unlearnt would turn the view
    /// by 90°: the view's heading stays within 6° of the head's.
    #[test]
    fn a_bias_that_drifts_while_worn_is_followed() {
        let off = worn(0, 15, Head::new(0.4, 0.0), 0.2);
        assert!(off < 6.0, "{off}° off at worst");
    }

    /// A slow pan every minute for 5 s, then snapped back: all of its windows' means
    /// within 2° a second of the bias were learnt, and each minute the view lost most
    /// of the pan, 80° over ten minutes at 1.5° a second, 45° at 0.8°. Once the bias
    /// is known, a mean further than 1° is not learnt, and a nearer one counts for at
    /// most 0.5°: the view loses under 10° and 30°, set down first or not.
    #[test]
    fn a_worn_heads_slow_pans_are_mostly_not_learnt() {
        for (pan, most) in [(1.5, 10.0), (0.8, 30.0)] {
            for set_down in [30, 0] {
                let off = worn(set_down, 10, Head::new(0.4, pan), 0.0);
                assert!(off < most, "{off}° off at worst, {set_down} s set down, panning at {pan}°");
            }
        }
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
        assert_eq!(fusion.orientation(), Quat::IDENTITY);
    }
}
