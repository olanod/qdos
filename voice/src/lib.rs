//! What is said, written down: a model that turns speech into text, in plain Rust. It is to
//! be a process of its own beside the shell.
//!
//! The sound is in memory only until the model has heard it, and neither it nor what was
//! said goes to a log.
//!
//! The way through it: the sound comes in pieces (`engine`); the encoder makes a frame, a row
//! of numbers, of each 20 ms (`encoder`); the decoder writes the text a token at a time, each
//! the likeliest after those before it and the frames (`decoder`); and the tokens' pieces of
//! words make the text (`engine`). Both are layers of the few operations in `maths`, on the
//! numbers that `weights` reads from the model's file. The counts of layers and heads, the
//! windows and the tokens that begin and end are those of the model's `config.json`, which is
//! not read.
//!
//! It computes what `moonshine_streaming` in Hugging Face's `transformers` does. `just hears`
//! tests it on the real models, while `just test` has only one of zeros: who changes the
//! maths, the encoder or the decoder runs both.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod decoder;
mod encoder;
mod engine;
#[cfg(test)]
mod fake;
mod maths;
mod pinned;
mod weights;

use std::time::Duration;

pub use engine::{Engine, Moonshine};

/// Samples a second of the sound the model hears, which is in one channel.
pub const RATE: usize = 16_000;

/// The samples in `time`.
const fn samples(time: Duration) -> usize {
    RATE * time.as_millis() as usize / 1000
}
