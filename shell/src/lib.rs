//! What the shell is made of, whatever it shows on: apps' views (`views`), where they stand
//! around the viewer and how they are seen (`scene`), keys to type with on the screen (`pad`),
//! what keys type (`keymap`), what the user says (`voice`), and the GPU that draws it all (`gpu`).
//! `main.rs` shows them on the glasses.

mod clips;
pub mod gpu;
pub mod keymap;
pub mod logo;
mod menu;
mod mic_log;
mod on_screen;
mod pad;
mod pills;
mod rare;
pub mod scene;
mod speaker;
mod things;
pub mod views;
pub mod voice;
mod watch;
mod words;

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
