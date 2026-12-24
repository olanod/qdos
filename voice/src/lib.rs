//! What is said into a microphone, as text for the shell (`speech` has the messages). It is
//! to be a process of its own, which opens the microphone; this crate is tested on the
//! host, on recorded clips.
//!
//! A [`Conversation`] with the shell takes its asks and the sound, and answers. While
//! the shell wants it to listen ([`Conversation::listens`]) the caller keeps a
//! microphone open, and at no other time. The sound is in memory only until the model
//! has heard it, and neither it nor what was said goes to a log.
//!
//! One thread does all of it. It takes the longest over the text, up to a second or so,
//! while the sound waits in the driver's buffer; between two words of it the shell's
//! next ask is looked for.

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
mod weights;

use std::time::Duration;

pub use conversation::Conversation;
pub use engine::{Engine, MODELS, Model, Moonshine, Pinned};

/// Samples a second of the sound the model hears, which is in one channel.
pub const RATE: usize = 16_000;

/// The samples in `time`.
const fn samples(time: Duration) -> usize {
    RATE * time.as_millis() as usize / 1000
}
