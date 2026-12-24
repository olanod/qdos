//! What is said into a microphone, as text for the shell (`speech` has the messages). It is
//! an app of its own (`voice/bin`), of which this crate is all but the start.
//!
//! The app ([`run`]) has a conduit to the shell, and the microphones from the system, or a
//! desktop's from its sound server. A `conversation` with the shell takes its asks and the
//! sound, and answers. While the shell wants it to listen the app keeps a `microphone` open,
//! and at no other time. The sound is in memory only until the model has heard it, and neither
//! it nor what was said goes to a log.
//!
//! One thread does all of it but the load of a model. It takes the longest over the text, 2.5 s
//! for 20 s of quick speech on the board, while the sound waits in the driver's buffer; between
//! two words of it the shell's next ask is looked for. It is not while sound is heard, which
//! takes 0.15 s for each second handed in at once: small pieces keep the shell waiting the least.
//!
//! The microphone does not wait for the model, which loads for a second or more as the shell
//! first asks: what is said meanwhile is heard once the model is there. After two minutes with
//! nothing to hear the model's memory is free again.
//!
//! The 20 s and the pause are counted in samples, and the microphone has a clock beside them,
//! which closes one that gives none. Each `Listen` has the microphone started anew, as what the
//! driver still holds is of the time before.
//!
//! What tells that nobody speaks any more is a far smaller model (`finder`), of which `pause`
//! makes the end of what is said.
//!
//! The way through the model: the sound comes in pieces (`engine`); the encoder makes a
//! frame, a row of numbers, of each 20 ms (`encoder`); the decoder writes the text a token at
//! a time, each the likeliest after those before it and the frames (`decoder`); and the
//! tokens' pieces of words make the text (`engine`). Both are layers of the few operations in
//! `maths`, on the numbers that `weights` reads from the model's file. The counts of layers
//! and heads, the windows and the tokens that begin and end are those of the model's
//! `config.json`, which is not read.
//!
//! It computes what `moonshine_streaming` in Hugging Face's `transformers` does. `just hears`
//! tests it on the real models, while `just test` has only one of zeros: who changes the
//! maths, the encoder or the decoder runs both.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod conversation;
mod decoder;
mod encoder;
mod engine;
#[cfg(test)]
mod fake;
mod finder;
mod maths;
mod microphone;
mod pause;
mod pinned;
mod process;
mod weights;

use std::time::Duration;

pub use process::{Microphones, run};

/// Samples a second of the sound the model hears, which is in one channel.
pub const RATE: usize = 16_000;

/// The most samples that are heard at once: half a second.
const AT_ONCE: usize = RATE / 2;

/// The samples in `time`.
const fn samples(time: Duration) -> usize {
    RATE * time.as_millis() as usize / 1000
}
