//! What is said into a microphone, as text for the shell (`speech` has the messages). It is
//! an app of its own (`voice/bin`), of which this crate is all but the start.
//!
//! The app ([`run`]) has a conduit to the shell, and the microphones from the system, or a
//! desktop's from its sound server. A `conversation` with the shell takes its asks and the
//! sound, and answers. While the shell wants it to listen the app keeps a `microphone` open,
//! and at no other time. The sound is in memory only until the model has heard it, and neither
//! it nor what was said goes to a log.
//!
//! One thread does all of it but the load of a model. While the model is at work, the microphone and
//! the shell's asks are attended to between two tokens of a text and between two pieces of sound,
//! so nothing that is said is lost between two sentences: it waits in memory, for 30 s at most, and
//! then the shell hears that this was too slow. It takes the longest over a text, 2.5 s for 20 s of
//! quick speech on the board.
//!
//! The microphone does not wait for the model, which loads for a second or more as the shell
//! first asks: what is said meanwhile is heard once the model is there. After two minutes in which
//! nobody spoke the model's memory is free again, and it is loaded anew once someone does.
//!
//! The sentences and the pause are counted in samples, and the microphone has a clock beside them,
//! which closes one that gives none. Each `Listen` has the microphone started anew, as what the
//! driver still holds is of the time before.
//!
//! What tells that nobody speaks is a far smaller model (`finder`), the only one at work then, of
//! which `pause` makes the end of each sentence.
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
