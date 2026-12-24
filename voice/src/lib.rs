//! What is said into a microphone, as text for the shell (`speech` has the messages). It is
//! to be a process of its own, which opens the microphone; this crate is tested on the
//! host, on recorded clips.
//!
//! A [`Conversation`] with the shell takes its asks and the sound, and answers. While
//! the shell wants it to listen ([`Conversation::listens`]) the caller keeps a
//! microphone open, and at no other time. The sound is in memory only until the model
//! has heard it, and neither it nor what was said goes to a log.
//!
//! One thread does all of it. It takes the longest over the text, 1.5 s for 20 s of sound on
//! the board, while the sound waits in the driver's buffer; between two words of it the
//! shell's next ask is looked for. It is not while sound is heard, which takes 0.15 s for each
//! second handed in at once: small pieces keep the shell waiting the least.
//!
//! What is left to whoever opens the microphone:
//! - The 20 s and the pause are counted in samples. A microphone that gives none needs a
//!   clock beside them, or it stays open.
//! - As the id that is listened to changes, what the driver still holds is of the time
//!   before, and is dropped.
//! - The driver's buffer holds what comes while words are written: 3 s of sound.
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
mod pause;
mod pinned;
mod weights;

use std::time::Duration;

pub use conversation::Conversation;

/// Samples a second of the sound the model hears, which is in one channel.
pub const RATE: usize = 16_000;

/// The samples in `time`.
const fn samples(time: Duration) -> usize {
    RATE * time.as_millis() as usize / 1000
}
