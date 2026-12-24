//! The decoder, which turns the encoder's frames into text, a token at a time: always the
//! likeliest next one.

use std::io;

use crate::{
    maths::{Attention, Linear, Norm, Rows, Seen, Turn, silu},
    encoder::WIDER,
    weights::Weights,
};

/// The tokens that begin and end a text.
const START: usize = 1;
const END: usize = 2;

const LAYERS: usize = 6;

/// Adds to a token's row what it finds in the tokens before it, then what it finds in the
/// frames, then what two linear layers make of it.
struct Layer {
    own: Attention,
    own_norm: Norm,
    cross: Attention,
    cross_norm: Norm,
    wide: Linear,
    narrow: Linear,
    linear_norm: Norm,
    /// The tokens so far, and the frames so far.
    said: Seen,
    heard: Seen,
}

impl Layer {
    fn load(weights: &mut Weights, width: usize, i: usize) -> io::Result<Self> {
        let name = |part| format!("model.decoder.layers.{i}.{part}");
        Ok(Self {
            own: weights.attention(&name("self_attn"), width)?,
            own_norm: weights.norm(&name("input_layernorm.weight"), width, 0.0)?,
            cross: weights.attention(&name("encoder_attn"), width)?,
            cross_norm: weights.norm(&name("post_attention_layernorm.weight"), width, 0.0)?,
            wide: weights.linear(&name("mlp.fc1"), 2 * WIDER * width, width)?,
            narrow: weights.linear(&name("mlp.fc2"), width, WIDER * width)?,
            linear_norm: weights.norm(&name("final_layernorm.weight"), width, 0.0)?,
            said: Seen::default(),
            heard: Seen::default(),
        })
    }

    /// One token further.
    fn forward(&mut self, x: Rows, turn: &Turn) -> Rows {
        let y = self.own_norm.forward(&x);
        self.own.see(&y, Some(turn), &mut self.said);
        let x = x.plus(&self.own.attend(&y, Some(turn), &self.said, |_| 0..self.said.len()));

        let y = self.cross_norm.forward(&x);
        let x = x.plus(&self.cross.attend(&y, None, &self.heard, |_| 0..self.heard.len()));

        // The second half of the outputs opens and closes the first.
        let y = self.wide.forward(&self.linear_norm.forward(&x));
        let half = y.width() / 2;
        let gated = y.iter().flat_map(|row| {
            let (values, gates) = row.split_at(half);
            values.iter().zip(gates).map(|(value, gate)| value * silu(*gate))
        });
        x.plus(&self.narrow.forward(&Rows::new(half, gated.collect())))
    }
}

pub struct Decoder {
    /// Each token's row, and what gives the next token's score. A model without the
    /// latter uses the rows for both.
    tokens: Linear,
    scores: Option<Linear>,
    /// What is added to each frame for where it stands.
    positions: Rows,
    layers: Vec<Layer>,
    norm: Norm,
    /// Frames so far.
    frames: usize,
}

impl Decoder {
    pub fn load(weights: &mut Weights) -> io::Result<Self> {
        let (tokens, width) = ("model.decoder.embed_tokens.weight", weights.len("model.decoder.norm.weight")?);
        let places = "model.decoder.pos_emb.weight";
        let (many, long) = (weights.len(tokens)?, weights.len(places)?);
        let linear = |weights| Linear::new(weights, None);
        Ok(Self {
            tokens: linear(weights.rows(tokens, &[many, width])?),
            scores: weights.maybe("proj_out.weight", &[many, width])?.map(linear),
            positions: weights.rows(places, &[long, width])?,
            layers: (0..LAYERS).map(|i| Layer::load(weights, width, i)).collect::<io::Result<_>>()?,
            norm: weights.norm("model.decoder.norm.weight", width, 0.0)?,
            frames: 0,
        })
    }

    /// Takes the encoder's next frames.
    pub fn listen(&mut self, frames: Rows) {
        let positions = self.positions.part(self.frames, frames.len());
        self.frames += frames.len();
        let x = frames.plus(&positions);
        for layer in &mut self.layers {
            layer.cross.see(&x, None, &mut layer.heard);
        }
    }

    /// The text so far, as at most `most` tokens. `stop` is asked before each one, and
    /// if it says so there is no text.
    pub fn decode(&mut self, most: usize, mut stop: impl FnMut() -> bool) -> Option<Vec<usize>> {
        for layer in &mut self.layers {
            layer.said = Seen::default();
        }
        let mut text = Vec::new();
        let mut token = START;
        while self.frames > 0 && text.len() < most {
            if stop() {
                return None;
            }
            let x = self.tokens.weights.part(token, 1);
            let turn = Turn::at(text.len(), x.width());
            let x = self.layers.iter_mut().fold(x, |x, layer| layer.forward(x, &turn));
            let scores = self.scores.as_ref().unwrap_or(&self.tokens).forward(&self.norm.forward(&x));
            let best = scores.iter().flatten().enumerate().max_by(|(_, a), (_, b)| a.total_cmp(b));
            match best {
                None | Some((END, _)) => break,
                Some((best, _)) => token = best,
            }
            text.push(token);
        }
        Some(text)
    }

    /// Forgets what was heard.
    pub fn reset(&mut self) {
        self.frames = 0;
        for layer in &mut self.layers {
            (layer.said, layer.heard) = (Seen::default(), Seen::default());
        }
    }
}
