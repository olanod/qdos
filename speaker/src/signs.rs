//! The sounds that say, without a word, that the device begins or ends: two notes, G4 and E5, that rise or fall. They
//! are made of sines, each time that they are asked for: that takes less time than anyone hears.

use std::f32::consts::{PI, TAU};

use speech::speaker::Sign;

use crate::RATE;

const G4: f32 = 392.0;
const E5: f32 = 659.26;

struct Tune {
    /// When each note begins, in seconds, its pitch in Hz, and how strong it is.
    notes: [(f32, f32, f32); 2],
    /// The seconds in which a note falls to a third.
    falls: f32,
    /// How long all of it takes, and how much of that it takes to fade out.
    long: f32,
    fades: f32,
    /// Its highest sample. With these the two are equally loud, and none is above the -14 dBFS of a voice.
    peak: f32,
}

const ON: Tune = Tune { notes: [(0.0, G4, 0.8), (0.24, E5, 1.0)], falls: 0.55, long: 1.2, fades: 0.5, peak: 0.189 };
const OFF: Tune = Tune { notes: [(0.0, E5, 1.0), (0.18, G4, 0.9)], falls: 0.32, long: 0.8, fades: 0.4, peak: 0.1763 };

/// How long a note takes to be there: no pluck is heard.
const RISES: f32 = 0.02;
/// The room that it sounds in gives each tone back as some close to it, so many Hz off, which come later and slowly.
const ROOM: [f32; 6] = [-7.3, -4.1, -1.9, 2.6, 5.2, 8.7];
const ROOM_LOUD: f32 = 0.09;
const ROOM_AFTER: f32 = 0.012;
const ROOM_RISES: f32 = 0.07;
const ROOM_FALLS: f32 = 0.3;

pub fn sound(sign: Sign) -> Vec<i16> {
    let Tune { notes, falls, long, fades, peak } = match sign {
        Sign::On => ON,
        Sign::Off => OFF,
    };
    let mut sound = vec![0.0; (long * RATE as f32) as usize];
    for (at, hz, loud) in notes {
        // The tones of a string, plucked at a fifth of its length: the higher, the weaker and the shorter.
        for nth in (1..=8).map(|nth| nth as f32) {
            let hz = nth * hz * (1.0 + 0.0002 * nth * nth).sqrt();
            let loud = loud * (PI * nth / 5.0).sin() / (PI / 5.0).sin() * nth.powf(-2.2);
            add(&mut sound, at, RISES, falls / (1.0 + 0.12 * nth * nth), hz, loud);
            if nth <= 3.0 {
                for off in ROOM {
                    add(&mut sound, at + ROOM_AFTER, ROOM_RISES, ROOM_FALLS, hz + off, loud * ROOM_LOUD);
                }
            }
        }
    }
    for (left, sample) in sound.iter_mut().rev().enumerate() {
        *sample *= smooth(left as f32 / RATE as f32 / fades);
    }
    let most = sound.iter().fold(0.0_f32, |most, sample| most.max(sample.abs()));
    sound.iter().map(|sample| (sample / most * peak * 32767.0).round() as i16).collect()
}

/// Adds a tone that begins `at` a time, and `rises` and `falls` in so many seconds.
fn add(sound: &mut [f32], at: f32, rises: f32, falls: f32, hz: f32, loud: f32) {
    let rate = RATE as f32;
    // From one sample to the next it turns by the same angle, and shrinks.
    let (sin, cos) = (TAU * hz / rate).sin_cos();
    let shrinks = (-1.0 / (falls * rate)).exp();
    let (mut x, mut y) = (loud, 0.0);
    for (n, sample) in sound.iter_mut().skip((at * rate) as usize).enumerate() {
        *sample += y * smooth(n as f32 / rate / rises);
        (x, y) = ((x * cos - y * sin) * shrinks, (x * sin + y * cos) * shrinks);
    }
}

/// From 0 to 1 as `x` goes there, without an edge that would click.
fn smooth(x: f32) -> f32 {
    if x < 1.0 { 0.5 - 0.5 * (PI * x).cos() } else { 1.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How strong this pitch is in a part of a sound.
    fn strength(sound: &[i16], hz: f32) -> f32 {
        let (mut re, mut im) = (0.0, 0.0);
        for (n, &sample) in sound.iter().enumerate() {
            let (sin, cos) = (TAU * hz * n as f32 / RATE as f32).sin_cos();
            (re, im) = (re + sample as f32 * cos, im + sample as f32 * sin);
        }
        re.hypot(im) / sound.len() as f32
    }

    #[test]
    fn on_rises_and_off_falls_without_a_click() {
        for (sign, [first, last], next, long) in [(Sign::On, [G4, E5], 0.24, 1.2), (Sign::Off, [E5, G4], 0.18, 0.8)] {
            let sound = sound(sign);
            let at = |seconds: f32| (seconds * RATE as f32) as usize;
            assert_eq!(sound.len(), at(long));
            let (begins, goes_on) = sound.split_at(at(next));
            assert!(strength(begins, first) > 10.0 * strength(begins, last), "{sign:?}");
            // Both end together, the last the stronger.
            let both = [last, first, 520.0].map(|hz| strength(&goes_on[..at(0.3)], hz));
            assert!(both.is_sorted_by(|a, b| *a > 1.5 * b), "{sign:?}: {both:?}");
            assert!(sound.iter().all(|sample| sample.unsigned_abs() <= 6553), "{sign:?}");
            let ends = [&sound[..10], &sound[sound.len() - 100..]].concat();
            assert!(ends.iter().all(|sample| sample.unsigned_abs() < 20), "{sign:?}: {ends:?}");
        }
    }
}
