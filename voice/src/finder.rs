//! Tells voices from other sound. The model and its weights are those of the crate
//! `earshot` 2.0.0 (`finder.LICENSE`), whose file `src/predictor/weights.bin` is `finder.bin`,
//! SHA-256 f9ffd251e93f31ec5570d234cb32a094035fb571bae81d382e52f286cfcb34fb.
//! The crate itself has `unsafe`, while a microphone picks up anything. The answers are the
//! crate's: over 199 050 frames of speech and noise 5 were others, all near a tie, where the
//! crate's own two ways differ in 13.
//!
//! All but the bands is in whole numbers, as there: a weight counts 128ths, and what goes
//! from layer to layer 32768ths.

use std::{f32::consts::TAU, iter::once, mem::replace};

use crate::{RATE, maths::dot};

/// Samples in a frame: 16 ms.
pub const FRAME: usize = 256;
/// Samples the model looks at: the last three frames.
const SPAN: usize = 3 * FRAME;
/// The pitches in them, and the bands it hears those as, from the lowest to the highest in Hz.
const PITCHES: usize = SPAN / 2 + 1;
const BANDS: usize = 40;
const LOWEST: f32 = 72.0;
const HIGHEST: f32 = 7600.0;
/// Numbers for each place of the first layers, and in each memory.
const WIDTH: usize = 16;
const MEMORY: usize = 64;
/// The model's numbers. A file of another length does not build.
const WEIGHTS: &[u8; 19_322] = include_bytes!("finder.bin");
/// The largest number from layer to layer.
const MOST: i32 = 32767;

pub struct Finder {
    /// The full circle in as many steps as there are samples.
    circle: Vec<[f32; 2]>,
    /// How much each pitch counts in each band.
    bands: Vec<f32>,
    /// A factor for each band, and what to take off.
    scale: Vec<[i32; 2]>,
    /// The weights, in the order of their use.
    weights: Vec<i32>,
    /// The last sample, and the last three frames, each sample less most of the one before.
    last: f32,
    sound: Vec<f32>,
    /// The bands of the last three frames.
    frames: Vec<i32>,
    /// What the two layers with a memory hold, and how fast each pair in it can change.
    memories: [(Vec<i32>, Vec<i32>); 2],
}

impl Finder {
    pub fn new() -> Self {
        // First those of 16 bits, for the bands and the memories, then the layers' own.
        let (mut wide, weights) = WEIGHTS.split_at(2 * (2 * BANDS + 3 * MEMORY));
        let mut take = |len| -> Vec<_> {
            let part = wide.split_off(..2 * len).unwrap_or_default();
            part.as_chunks().0.iter().map(|bytes| i32::from(i16::from_le_bytes(*bytes))).collect()
        };
        let scale: Vec<_> = take(BANDS).into_iter().zip(take(BANDS)).map(|(factor, less)| [factor, less]).collect();
        let memories = [(); 2].map(|()| {
            let rates = take(MEMORY / 2);
            (take(MEMORY), rates)
        });
        // The bands are even steps on the mel scale. Each rises from the middle of the one
        // before to its own, and falls to that of the next.
        let mel = |hertz: f32| (1.0 + hertz / 700.0).ln();
        let edge = |i: usize| {
            let at = mel(LOWEST) + (mel(HIGHEST) - mel(LOWEST)) * i as f32 / (BANDS + 1) as f32;
            (at.exp() - 1.0) * 700.0 * SPAN as f32 / RATE as f32
        };
        let band = |i| {
            let (from, middle, to) = (edge(i), edge(i + 1), edge(i + 2));
            let part = move |pitch: f32| ((pitch - from) / (middle - from)).min((to - pitch) / (to - middle));
            (0..PITCHES).map(move |pitch| part(pitch as f32).max(0.0))
        };
        Self {
            circle: (0..SPAN).map(|i| (TAU * i as f32 / SPAN as f32).sin_cos()).map(|(y, x)| [x, -y]).collect(),
            bands: (0..BANDS).flat_map(band).collect(),
            weights: weights.iter().map(|byte| i32::from(byte.cast_signed())).collect(),
            last: 0.0,
            sound: vec![0.0; SPAN],
            frames: scale.iter().map(|[_, less]| -less).cycle().take(3 * BANDS).collect(),
            scale,
            memories,
        }
    }

    /// Whether there is a voice in the next frame.
    pub fn finds(&mut self, frame: &[f32; FRAME]) -> bool {
        self.hear(frame);
        let mut rest = &self.weights[..];
        let mut take = |len| rest.split_off(..len).unwrap_or_default();

        // Three frames and three bands at a time; then of three sums at a time the largest,
        // or for a weight below 0 the smallest.
        let kernel = take(3 * 3);
        let near = |i| self.frames.chunks(BANDS).flat_map(move |frame| frame.iter().skip(i).take(3));
        let sums: Vec<_> = (0..BANDS - 2).map(|i| narrow(products(near(i), kernel))).collect();
        let (weights, plus) = (take(WIDTH), take(WIDTH));
        let layer = sums.windows(3).step_by(2).flat_map(|near| {
            let peak = move |weight| near.iter().map(move |x| x * weight).max().unwrap_or_default();
            weights.iter().zip(plus).map(move |(weight, plus)| narrow(peak(weight) + (plus << 15)).max(0))
        });
        let layer = halved(&layer.collect::<Vec<_>>(), take(3 * WIDTH), take(WIDTH * WIDTH));
        let plus = take(WIDTH).iter().cycle();
        let layer: Vec<_> = layer.iter().zip(plus).map(|(x, plus)| (x + (plus << 8)).clamp(0, MOST)).collect();
        let mut layer = halved(&layer, take(3 * WIDTH), take(WIDTH * WIDTH));

        for (memory, rates) in &mut self.memories {
            let (weights, gates) = (take(MEMORY * layer.len()), take(MEMORY / 2 * layer.len()));
            remember(memory, rates, &layer, weights, gates, take(MEMORY));
            layer.clone_from(memory);
        }

        let mut sums = [0; 2 * WIDTH];
        let weights = take(2 * MEMORY * sums.len()).chunks(sums.len());
        for (x, weights) in self.memories.iter().flat_map(|(memory, _)| memory).zip(weights) {
            sums.iter_mut().zip(weights).for_each(|(sum, weight)| *sum += x * weight);
        }
        let sums = sums.iter().zip(take(sums.len())).map(|(sum, plus)| narrow(sum + (plus << 15)).max(0));
        let sum: i32 = sums.zip(take(2 * WIDTH)).map(|(sum, weight)| sum * weight).sum();
        sum + products(take(1), &[1 << 15]) >= 0
    }

    /// Takes the next frame, as how strong each band is in the last three.
    fn hear(&mut self, frame: &[f32; FRAME]) {
        // In steps of 16 bits, as the model learnt it. The cast keeps to them.
        let frame = frame.map(|x| f32::from((x * 32768.0).round_ties_even() as i16) / 32768.0);
        let before = once(replace(&mut self.last, frame[FRAME - 1])).chain(frame);
        self.sound.drain(..FRAME);
        self.sound.extend(frame.iter().zip(before).map(|(x, before)| x - 0.97 * before));
        let faded: Vec<_> = self.sound.iter().zip(&self.circle).map(|(x, [cos, _])| x * (0.5 - 0.5 * cos)).collect();
        let waves = waves(&faded, 1, &self.circle);
        let power: Vec<_> = waves.iter().take(PITCHES).map(|[x, y]| x * x + y * y).collect();
        self.frames.drain(..BANDS);
        self.frames.extend(self.bands.chunks(PITCHES).zip(&self.scale).map(|(band, [factor, less])| {
            // The logarithm to base 2 in 65536ths, near enough: a float's exponent and digits.
            let log = ((dot(band, &power).to_bits() >> 7) as i32 - (127 << 16)).max(-40 << 16);
            let scaled = (i64::from(log) * i64::from(*factor) + (1 << 15)) >> 16;
            (scaled as i32 - less).clamp(-MOST - 1, MOST)
        }));
    }
}

/// Half as many places as `layer` has, each made of three next to each other: first number
/// by number with `kernel`, then across the numbers with `weights`.
fn halved(layer: &[i32], kernel: &[i32], weights: &[i32]) -> Vec<i32> {
    let edge = [0; WIDTH];
    let places = [&edge, layer, &edge].concat();
    let halved = places.windows(3 * WIDTH).step_by(2 * WIDTH).flat_map(|near| {
        let mut sums = [0; WIDTH];
        for (place, kernel) in near.chunks(WIDTH).zip(kernel.chunks(WIDTH)) {
            sums.iter_mut().zip(place.iter().zip(kernel)).for_each(|(sum, (a, b))| *sum += a * b);
        }
        let sums = sums.map(narrow);
        weights.chunks(WIDTH).map(move |weights| narrow(products(&sums, weights)))
    });
    halved.collect()
}

/// Moves each pair in `memory` towards what `layer` says, as far as its gate is open.
fn remember(memory: &mut [i32], rates: &[i32], layer: &[i32], weights: &[i32], gates: &[i32], back: &[i32]) {
    let pairs = memory.chunks_mut(2).zip(back.chunks(2)).zip(weights.chunks(2 * layer.len()));
    for (((pair, back), weights), (gate, rate)) in pairs.zip(gates.chunks(layer.len()).zip(rates)) {
        let open = ((products(layer, gate) + products(&*pair, back)) >> 5).clamp(0, MOST);
        for (x, weights) in pair.iter_mut().zip(weights.chunks(layer.len())) {
            *x += (((open * rate) >> 15) * (narrow(products(layer, weights)) - *x)) >> 15;
        }
    }
}

fn products<'a>(a: impl IntoIterator<Item = &'a i32>, b: &[i32]) -> i32 {
    a.into_iter().zip(b).map(|(a, b)| a * b).sum()
}

/// A sum of products with weights, as it goes to the next layer.
fn narrow(sum: i32) -> i32 {
    (sum >> 7).clamp(-MOST - 1, MOST)
}

/// The Fourier transform of every `step`th number of `sound`.
fn waves(sound: &[f32], step: usize, circle: &[[f32; 2]]) -> Vec<[f32; 2]> {
    if 3 * step == circle.len() {
        let mut three = sound.iter().step_by(step).copied();
        let [a, b, c] = [(); 3].map(|()| three.next().unwrap_or_default());
        let (x, y) = (a - (b + c) / 2.0, (c - b) * 3f32.sqrt() / 2.0);
        return vec![[a + b + c, 0.0], [x, y], [x, -y]];
    }
    let even = waves(sound, 2 * step, circle);
    let mut odd = waves(sound.get(step..).unwrap_or_default(), 2 * step, circle);
    for ([x, y], [cos, sin]) in odd.iter_mut().zip(circle.iter().step_by(step)) {
        (*x, *y) = (*x * cos - *y * sin, *x * sin + *y * cos);
    }
    let pairs = || even.iter().zip(&odd);
    pairs().map(|([x, y], [a, b])| [x + a, y + b]).chain(pairs().map(|([x, y], [a, b])| [x - a, y - b])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::clip;

    /// The frames where the crate, on the same clips, begins or stops to find a voice.
    #[test]
    fn it_answers_as_the_crate_does() {
        for (name, turns) in [("en", &[19, 159][..]), ("es", &[23, 25, 64, 257])] {
            let (mut finder, sound) = (Finder::new(), clip(name));
            let found: Vec<_> = sound.as_chunks().0.iter().map(|frame| finder.finds(frame)).collect();
            assert!(!found[0]);
            let turned: Vec<_> = (1..found.len()).filter(|i| found[*i] != found[i - 1]).collect();
            assert_eq!(turned, turns, "{name}");
        }
    }

    /// What the crate makes of a frame amid speech, which another processor's floats may miss by one.
    #[test]
    fn it_hears_the_bands_that_the_crate_does() {
        let (mut finder, sound) = (Finder::new(), clip("en"));
        sound.as_chunks().0.iter().take(42).for_each(|frame| finder.hear(frame));
        let bands = [
            1444, -2079, -5450, -1070, -1544, -7064, -4635, -2590, -18, 505, -1578, -5, -862, -2841, -5181, -1153, 1557,
            -7508, -620, -6173, -4715, -8149, 1531, 2522, 1379, -3641, -2524, -1300, -412, -1834, 1749, 365, -2753, 726,
            -109, 1237, 1164, 1366, -5976, 152,
        ];
        let ours = &finder.frames[2 * BANDS..];
        assert!(ours.iter().zip(bands).all(|(ours, band): (&i32, i32)| (ours - band).abs() <= 2), "{ours:?}");
    }

    /// Nor does it stay deaf or talkative after what no microphone gives.
    #[test]
    fn no_sound_breaks_it() {
        let mut finder = Finder::new();
        for x in [f32::MAX, f32::MIN, f32::NAN, f32::INFINITY, 1.0, -1.0] {
            for frame in [[x; FRAME], std::array::from_fn(|i| if i % 7 < 3 { x } else { -x })] {
                (0..50).for_each(|_| _ = finder.finds(&frame));
            }
        }
        (0..50).for_each(|_| _ = finder.finds(&[0.0; FRAME]));
        assert!(!finder.finds(&[0.0; FRAME]));
        let voices = clip("en").as_chunks().0.iter().filter(|frame| finder.finds(frame)).count();
        assert!((130..150).contains(&voices), "{voices}");
    }
}
