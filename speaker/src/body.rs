//! The voices: each is one of the model's, with a body of another size, another melody, and
//! for two of them a sound that no human throat makes.

use std::{collections::VecDeque, f32::consts::TAU, f64::consts::PI, iter};

use crate::{RATE, Voice};

/// What makes a voice. The numbers were chosen by ear.
pub struct Body {
    /// The model's voice.
    pub voice: &'static str,
    /// How many times smaller it is than that voice's own: the pitch and the throat go up together.
    pub size: f32,
    /// The pitch besides that, in semitones, with the same throat.
    pub pitch: f32,
    /// How far the melody swings about its middle, 1 as in the model's voice.
    pub melody: f32,
    /// How fast it speaks, 1 as the model's voice.
    pub pace: f32,
    /// How strong a second voice an octave below is, from 0 to 1.
    below: f32,
    /// How much a small box that the voice sounds in rings, from 0 to 1.
    ring: f32,
}

const PLAIN: Body = Body { voice: "eleanor", size: 1.0, pitch: 0.0, melody: 1.0, pace: 1.0, below: 0.0, ring: 0.0 };
const CALM: Body = Body { size: 1.08, pitch: -2.0, melody: 1.3, pace: 1.1, ..PLAIN };
const LIGHT: Body = Body { voice: "danny", size: 1.26, pace: 1.1, ..PLAIN };
const DEEP: Body = Body { voice: "max", size: 0.94, pitch: 0.5, melody: 1.48, pace: 1.2, below: 0.18, ..PLAIN };
const THIN: Body = Body { voice: "iris", size: 1.05, pitch: -1.0, melody: 0.5, pace: 1.15, ring: 0.45, ..PLAIN };

/// The way through the box and back, in samples: 1.1 ms.
const BOX: usize = RATE * 11 / 10_000;
/// The box is too small for what is below this pitch, in Hz.
const BOX_FROM: f32 = 160.0;

/// The samples on each side that one between them is made of.
const NEAR: usize = 16;
/// The places between two samples that are told apart.
const PLACES: usize = 512;

/// A sample that is not quiet, and the quiet that is left before a sound and after it, in samples.
const LOUD: f32 = 0.01;
const BEFORE: usize = RATE / 20;
const AFTER: usize = RATE / 10;
/// The highest sample, -14 dBFS, which is as loud as other sound is. So all voices are as loud.
const PEAK: f32 = 0.2;

impl Body {
    pub fn of(voice: Voice) -> &'static Self {
        match voice {
            Voice::Plain => &PLAIN,
            Voice::Calm => &CALM,
            Voice::Light => &LIGHT,
            Voice::Deep => &DEEP,
            Voice::Thin => &THIN,
        }
    }

    /// Whether the model's pitch has to be known, to move it or to go along with it.
    pub fn needs_pitch(&self) -> bool {
        self.pitch != 0.0 || self.melody != 1.0 || self.below > 0.0
    }

    /// Moves the pitch that the model means to have, in Hz over time and below 50 where there is no voice.
    pub fn moves(&self, pitch: &mut [f32]) {
        let mut voiced: Vec<_> = pitch.iter().copied().filter(|hz| *hz > VOICED).collect();
        voiced.sort_by(f32::total_cmp);
        let Some(middle) = voiced.get(voiced.len() / 2) else { return };
        for hz in pitch.iter_mut().filter(|hz| **hz > VOICED) {
            *hz = middle * (*hz / middle).powf(self.melody) * (self.pitch / 12.0).exp2();
        }
    }

    /// The sound as the body gives it, of what the model said with this pitch.
    pub fn sounds(&self, mut sound: Vec<f32>, pitch: &[f32]) -> Vec<i16> {
        if self.below > 0.0 {
            below(&mut sound, pitch, self.below);
        }
        if self.size != 1.0 {
            sound = faster(&sound, self.size.into());
        }
        if self.ring > 0.0 {
            in_a_box(&mut sound, self.ring);
        }
        level(&sound)
    }
}

/// Lower ones are the model's way to say that there is no voice, as in an `s`.
const VOICED: f32 = 50.0;

/// Adds the voice an octave below. Its harmonics are between those that are there: the sound gets
/// stronger and weaker at half the pitch.
fn below(sound: &mut [f32], pitch: &[f32], much: f32) {
    let all = sound.len();
    let (mut turn, mut strong) = (0f32, 0f32);
    for (i, sample) in sound.iter_mut().enumerate() {
        let hz = pitch.get(i * pitch.len() / all).copied().filter(|hz| *hz > VOICED);
        turn = (turn + hz.unwrap_or_default() / 2.0 / RATE as f32).fract();
        // It comes and goes within some ms, not at once, which would click.
        strong += (if hz.is_some() { much } else { 0.0 } - strong) * 0.004;
        *sample *= 1.0 + strong * (TAU * turn).cos();
    }
}

/// `sound` played `by` times faster, so that all of its pitches are as much higher. Each sample is made of
/// those around its place (a windowed sinc), without the pitches that would be too high.
fn faster(sound: &[f32], by: f64) -> Vec<f32> {
    let cut = (1.0 / by).min(1.0);
    let weights: Vec<[f32; 2 * NEAR]> = (0..=PLACES)
        .map(|place| {
            std::array::from_fn(|i| {
                let x = PI * (i as f64 - (NEAR - 1) as f64 - place as f64 / PLACES as f64);
                let sinc = if x == 0.0 { 1.0 } else { (x * cut).sin() / (x * cut) };
                (sinc * (x / (2 * NEAR) as f64).cos().max(0.0).powi(2) * cut) as f32
            })
        })
        .collect();
    let quiet = || iter::repeat_n(0.0, NEAR);
    let around: Vec<f32> = quiet().chain(sound.iter().copied()).chain(quiet()).collect();
    let sample = |n: usize| {
        let at = n as f64 * by;
        let weights = weights.get((at.fract() * PLACES as f64).round() as usize)?;
        // The first of them is NEAR - 1 before the place, and NEAR more are before the sound.
        let near = around.get(at as usize + 1..)?.get(..2 * NEAR)?;
        Some(near.iter().zip(weights).map(|(sample, weight)| sample * weight).sum())
    };
    (0..).map_while(sample).collect()
}

/// As if out of a small box: what comes back from its other end rings, a little duller each time, and
/// there are no low pitches.
fn in_a_box(sound: &mut [f32], ring: f32) {
    let mut way = VecDeque::from([0f32; BOX]);
    let (mut dull, mut low) = (0f32, [0f32; 2]);
    let part = 1.0 - (-TAU * BOX_FROM / RATE as f32).exp();
    for sample in sound {
        dull += (way.pop_front().unwrap_or_default() - dull) * 0.7;
        *sample += dull * ring;
        way.push_back(*sample);
        for low in &mut low {
            *low += (*sample - *low) * part;
            *sample -= *low;
        }
    }
}

/// As loud as all are, and with no more than a little quiet around it.
fn level(sound: &[f32]) -> Vec<i16> {
    let is_loud = |sample: &f32| sample.abs() > LOUD;
    let first = sound.iter().position(is_loud).unwrap_or_default().saturating_sub(BEFORE);
    let last = sound.iter().rposition(is_loud).unwrap_or_default().saturating_add(AFTER).min(sound.len());
    let peak = sound.iter().fold(LOUD, |peak, sample| peak.max(sample.abs()));
    let sound = sound.get(first..last).unwrap_or_default();
    sound.iter().map(|sample| (sample / peak * PEAK * f32::from(i16::MAX)) as i16).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Half a second of a tone.
    fn tone(hz: f32) -> Vec<f32> {
        (0..RATE / 2).map(|i| (TAU * hz * i as f32 / RATE as f32).sin() * 0.5).collect()
    }

    /// How strong this pitch is in it: 1 for a tone as loud as [`tone`].
    fn strong(sound: &[f32], hz: f32) -> f32 {
        let of = |wave: fn(f32) -> f32| {
            let turns = sound.iter().enumerate().map(|(i, sample)| sample * wave(TAU * hz * i as f32 / RATE as f32));
            turns.sum::<f32>() / sound.len() as f32 * 4.0
        };
        of(f32::sin).hypot(of(f32::cos))
    }

    #[test]
    fn a_smaller_body_is_faster_and_higher() {
        let sound = faster(&tone(300.0), 1.25);
        assert_eq!(sound.len(), (RATE as f64 / 2.0 / 1.25).ceil() as usize);
        assert!(strong(&sound, 375.0) > 0.98 && strong(&sound, 300.0) < 0.02);
        // What would be too high for the rate is gone, not somewhere else.
        assert!(faster(&tone(11_000.0), 1.25).iter().skip(100).take(9000).all(|sample| sample.abs() < 0.02));
    }

    #[test]
    fn a_second_voice_is_an_octave_below() {
        let mut sound = tone(200.0);
        below(&mut sound, &[200.0; 40], 0.2);
        assert!((strong(&sound, 100.0) - 0.1).abs() < 0.01 && (strong(&sound, 200.0) - 1.0).abs() < 0.01);
        let mut hiss = tone(200.0);
        below(&mut hiss, &[0.0; 40], 0.2);
        assert_eq!(hiss, tone(200.0), "none where there is no voice");
    }

    #[test]
    fn a_box_takes_the_low_pitches() {
        let (mut low, mut high) = (tone(60.0), tone(900.0));
        in_a_box(&mut low, 0.45);
        in_a_box(&mut high, 0.45);
        assert!(strong(&low, 60.0) < 0.3 && strong(&high, 900.0) > 0.9);
    }

    #[test]
    fn a_melody_moves_about_its_middle() {
        let mut pitch = [0.0, 100.0, 200.0, 400.0];
        CALM.moves(&mut pitch);
        let lower = (-2f32 / 12.0).exp2();
        let expected = [0.0, 0.5f32.powf(1.3), 1.0, 2f32.powf(1.3)].map(|part| 200.0 * part * lower);
        assert!(pitch.iter().zip(expected).all(|(hz, expected)| (hz - expected).abs() < 0.01), "{pitch:?}");
        LIGHT.moves(&mut []);
    }

    #[test]
    fn every_sound_is_as_loud_with_little_quiet_around_it() {
        let quiet = vec![0.001; RATE];
        let all = level(&[&quiet[..], &tone(300.0), &quiet].concat());
        assert!((BEFORE + RATE / 2 + AFTER).abs_diff(all.len()) < 4);
        assert_eq!(all.iter().max(), Some(&6553));
        assert!(level(&[]).is_empty() && level(&quiet).len() <= AFTER);
    }
}
