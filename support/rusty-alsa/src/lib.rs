//! `rusty-alsa` — Safe Rust interface to Linux ALSA audio.
//!
//! A from-scratch port of [tinyalsa](https://github.com/tinyalsa/tinyalsa)
//! with no libc dependency, typestate PCM lifecycle, typed sample formats,
//! compile-time direction safety, and proper error handling.
//!
//! # PCM — Audio playback & capture
//!
//! ```no_run
//! use rusty_alsa::pcm::{Pcm, Config, Format};
//!
//! let mut pcm = Pcm::playback(0, 0)?
//!     .configure(Config::new(48000, 2, Format::S16Le).period_size(1024).periods(4))?
//!     .prepare()?;
//! pcm.write(&[0i16; 2 * 1024])?;
//! let pcm = pcm.start()?;
//! # Ok::<(), rusty_alsa::Error>(())
//! ```
//!
//! # Mixer — Audio controls
//!
//! ```no_run
//! use rusty_alsa::mixer::Mixer;
//!
//! let mixer = Mixer::open(0)?;
//! let vol = mixer.element_by_name("Master Playback Volume")?;
//! vol.set_all_percent(75)?;
//! # Ok::<(), rusty_alsa::Error>(())
//! ```
//!
//! What a device says of itself is untrusted input: the crate denies indexing, `unwrap`,
//! `expect` and `panic` outside tests. The kernel's calls are its only `unsafe`.

#![no_std]
#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic
    )
)]
#![cfg_attr(not(feature = "std"), allow(unused_imports))]

#[cfg(feature = "alloc")]
extern crate alloc;

mod error;
#[cfg(feature = "alloc")]
pub mod mixer;
pub mod pcm;
pub(crate) mod sys;

pub use error::{Error, Result};
