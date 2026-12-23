//! What the shell is made of, whatever it shows on: apps' views (`views`), where they stand
//! around the viewer and how they are seen (`scene`), the GPU that draws them (`gpu`), and what
//! the keys of keyboards type (`keymap`).
//! `main.rs` shows them on the glasses.

pub mod gpu;
pub mod keymap;
pub mod scene;
pub mod views;

use std::{error::Error, fmt, time::Duration};

use rustix::time::ClockId;

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// The error of a call that `what`, failed with `e`.
pub fn failed<E: fmt::Display>(what: &'static str) -> impl FnOnce(E) -> Box<dyn Error> {
    move |e| format!("{what}: {e}").into()
}

/// The time on clock `id`.
pub fn clock(id: ClockId) -> Duration {
    Duration::try_from(rustix::time::clock_gettime(id)).unwrap_or_default()
}
