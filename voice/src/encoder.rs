//! The encoder, which turns sound into frames of 20 ms as it comes. Each layer looks 16
//! frames back and 0 or 4 ahead, so it keeps what it saw of those frames, and holds a
//! frame until what it looks at has come. Each frame is then computed once, and is the
//! same as if all the sound had come at once.

use std::{io, mem};

use crate::{
    maths::{Attention, Linear, Norm, Rows, Seen, gelu, silu},
    weights::Weights,
};

/// Between the two linear layers at a layer's end a row is so many times as wide.
pub const WIDER: usize = 4;
/// Samples in a slice of 5 ms, and those slices in a frame.
const SLICE: usize = 80;
const SLICES: usize = 4;
/// How many frames each layer looks back and ahead.
const WINDOWS: [(usize, usize); 6] = [(16, 4), (16, 4), (16, 0), (16, 0), (16, 4), (16, 4)];

/// Makes a row of the last five, at every second row. Each time but the last it is given an
/// even number of rows.
struct Conv {
    /// Its inputs are the five rows, one after the other.
    linear: Linear,
    /// The rows not done with: four, zero at first.
    past: Rows,
}

impl Conv {
    const ROWS: usize = 5;
    const STEP: usize = 2;

    fn load(weights: &mut Weights, name: &str, outputs: usize, inputs: usize) -> io::Result<Self> {
        // For each output, the five weights of each input.
        let kernel = weights.rows(&format!("{name}.weight"), &[outputs, inputs, Self::ROWS])?;
        let constants = weights.rows(&format!("{name}.bias"), &[outputs])?;
        let numbers: Vec<f32> = kernel.iter().flatten().copied().collect();
        let turned = numbers.chunks_exact(inputs * Self::ROWS).flat_map(|output| {
            (0..Self::ROWS).flat_map(move |row| output.iter().skip(row).step_by(Self::ROWS).copied())
        });
        let linear = Linear::new(Rows::new(inputs * Self::ROWS, turned.collect()), Some(constants));
        Ok(Self { linear, past: Self::silence(inputs) })
    }

    fn silence(width: usize) -> Rows {
        Rows::new(width, vec![0.0; width * (Self::ROWS - 1)])
    }

    fn forward(&mut self, x: Rows) -> Rows {
        self.past.append(x);
        let made = self.linear.each(self.past.runs(Self::ROWS, Self::STEP));
        self.past.take(self.past.len() + 1 - Self::ROWS);
        made
    }
}

/// Adds to a frame's row what it finds in the frames around it, then what two linear layers
/// make of it.
struct Layer {
    attention: Attention,
    attention_norm: Norm,
    wide: Linear,
    narrow: Linear,
    linear_norm: Norm,
    back: usize,
    ahead: usize,
    /// The frames still looked at; and of those, the ones that wait for what comes after
    /// them.
    seen: Seen,
    waiting: Rows,
}

impl Layer {
    fn load(weights: &mut Weights, width: usize, i: usize, (back, ahead): (usize, usize)) -> io::Result<Self> {
        let name = |part| format!("model.encoder.layers.{i}.{part}");
        Ok(Self {
            attention: weights.attention(&name("self_attn"), width)?,
            attention_norm: weights.norm(&name("input_layernorm.gamma"), width, 1.0)?,
            wide: weights.linear(&name("mlp.fc1"), WIDER * width, width)?,
            narrow: weights.linear(&name("mlp.fc2"), width, WIDER * width)?,
            linear_norm: weights.norm(&name("post_attention_layernorm.gamma"), width, 1.0)?,
            back,
            ahead,
            seen: Seen::default(),
            waiting: Rows::default(),
        })
    }

    /// The frames that are final once `new` have come, and with `last` all of them.
    fn forward(&mut self, new: Rows, last: bool) -> Rows {
        self.attention.see(&self.attention_norm.forward(&new), None, &mut self.seen);
        self.waiting.append(new);
        let held = self.waiting.len();
        let x = self.waiting.take(if last { held } else { held.saturating_sub(self.ahead) });
        // Of the frames seen, `past` came before the first of `x`.
        let (all, past) = (self.seen.len(), self.seen.len() - held);
        let sees = |i: usize| (past + i).saturating_sub(self.back)..(past + i + self.ahead + 1).min(all);
        let found = self.attention.attend(&self.attention_norm.forward(&x), None, &self.seen, sees);
        self.seen.forget((past + x.len()).saturating_sub(self.back));
        let x = x.plus(&found);
        let y = self.wide.forward(&self.linear_norm.forward(&x)).map(gelu);
        x.plus(&self.narrow.forward(&y))
    }
}

pub struct Encoder {
    /// How much each slice is raised before it is compressed.
    gain: f32,
    linear: Linear,
    convs: [Conv; 2],
    layers: Vec<Layer>,
    norm: Norm,
    /// Samples that do not fill a frame yet.
    rest: Vec<f32>,
}

impl Encoder {
    pub fn load(weights: &mut Weights) -> io::Result<Self> {
        let name = |part| format!("model.encoder.embedder.{part}");
        let width = weights.len(&name("linear.weight"))?;
        let layers = WINDOWS.iter().enumerate().map(|(i, window)| Layer::load(weights, width, i, *window));
        let layers = layers.collect::<io::Result<_>>()?;
        Ok(Self {
            // One number.
            gain: weights.rows(&name("comp.log_k"), &[])?.iter().flatten().sum::<f32>().exp(),
            linear: weights.linear(&name("linear"), width, SLICE)?,
            convs: [
                Conv::load(weights, &name("conv1"), 2 * width, width)?,
                Conv::load(weights, &name("conv2"), width, 2 * width)?,
            ],
            layers,
            norm: weights.norm("model.encoder.final_norm.gamma", width, 1.0)?,
            rest: Vec::new(),
        })
    }

    /// The frames that are final once `sound` has come, and with `last` all of them.
    pub fn push(&mut self, sound: &[f32], last: bool) -> Rows {
        self.rest.extend(sound);
        if last {
            self.rest.resize(self.rest.len().next_multiple_of(SLICE), 0.0);
        }
        let step = if last { SLICE } else { SLICE * SLICES };
        let left = self.rest.split_off(self.rest.len() / step * step);
        let mut slices = Rows::new(SLICE, mem::replace(&mut self.rest, left));
        for slice in slices.iter_mut() {
            let mean = slice.iter().sum::<f32>() / SLICE as f32;
            let power = slice.iter().map(|sample| (sample - mean) * (sample - mean)).sum::<f32>() / SLICE as f32;
            let by = self.gain / (power + 1e-6).sqrt();
            slice.iter_mut().for_each(|sample| *sample = ((*sample - mean) * by).asinh());
        }
        let [first, second] = &mut self.convs;
        let x = first.forward(self.linear.forward(&slices).map(silu)).map(silu);
        let x = second.forward(x);
        self.norm.forward(&self.layers.iter_mut().fold(x, |x, layer| layer.forward(x, last)))
    }

    /// Forgets the sound so far.
    pub fn reset(&mut self) {
        self.rest.clear();
        for conv in &mut self.convs {
            conv.past = Conv::silence(conv.past.width());
        }
        for layer in &mut self.layers {
            (layer.seen, layer.waiting) = (Seen::default(), Rows::default());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake;

    /// A kernel has, for each output, the five weights of each input. A row made is the sum over
    /// the last five rows, the newest by the last weight, at every second row.
    #[test]
    fn a_conv_weighs_the_last_five_rows() {
        let kernel = [1.0, 2.0, 3.0, 4.0, 5.0, 10.0, 20.0, 30.0, 40.0, 50.0];
        let tensors = [("c.weight", vec![1, 2, 5], kernel.to_vec()), ("c.bias", vec![1], vec![0.5])];
        let tensors = tensors.map(|(name, shape, numbers)| (name.to_owned(), (shape, numbers)));
        let mut conv = Conv::load(&mut fake::weights(&tensors.into()), "c", 1, 2).unwrap();
        // The first row has a 1 for the first input, the second one for the second. The four rows
        // before them are zero.
        let made = conv.forward(Rows::new(2, vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0]));
        assert_eq!(made.iter().flatten().copied().collect::<Vec<_>>(), [5.0 + 0.5, 3.0 + 40.0 + 0.5]);
    }

    /// Whatever pieces the sound comes in, the frames are the same.
    #[test]
    fn frames_do_not_depend_on_the_pieces() {
        let tensors = fake::tensors(&[0; 3], fake::numbers());
        let mut encoder = Encoder::load(&mut fake::weights(&tensors)).unwrap();
        let sound = &fake::clip("en")[..16_123];
        let mut heard = |piece: usize| {
            encoder.reset();
            let mut frames = Rows::default();
            sound.chunks(piece).for_each(|piece| frames.append(encoder.push(piece, false)));
            let before = frames.len();
            frames.append(encoder.push(&[], true));
            assert!(before < frames.len());
            frames
        };
        let whole = heard(sound.len());
        // Of 202 slices, the last one filled up.
        assert_eq!(whole.len(), 51);
        for piece in [100, 320, 5120, 7001] {
            let frames = heard(piece);
            assert_eq!(frames.len(), whole.len());
            let near = |(a, b): (&f32, &f32)| (a - b).abs() < 1e-3;
            assert!(frames.iter().flatten().zip(whole.iter().flatten()).all(near), "in pieces of {piece}");
        }
    }
}
