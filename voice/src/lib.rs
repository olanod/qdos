//! What is said, written down: a model that turns speech into text, in plain Rust. It is to
//! be a process of its own beside the shell.
//!
//! The sound is in memory only until the model has heard it, and neither it nor what was
//! said goes to a log.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod decoder;
mod encoder;
mod engine;
#[cfg(test)]
mod fake;
mod maths;
mod weights;

use std::time::Duration;

pub use engine::{Engine, MODELS, Model, Moonshine, Pinned};

/// Samples a second of the sound the model hears, which is in one channel.
pub const RATE: usize = 16_000;

/// The samples in `time`.
const fn samples(time: Duration) -> usize {
    RATE * time.as_millis() as usize / 1000
}
