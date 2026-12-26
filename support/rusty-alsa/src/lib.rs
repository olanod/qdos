//! Linux's sound cards over the kernel's own interface, ALSA's ioctls, with no C library:
//! their streams, to play and to record, and their volumes and switches.
//!
//! ```no_run
//! use std::{fs::File, os::unix::fs::OpenOptionsExt, time::Duration};
//! use rustix::fs::OFlags;
//! use rusty_alsa::{Config, Format, Player, Recorder};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // Without the flag, to open a stream that is in use waits until it is free.
//! let flags = OFlags::NONBLOCK.bits() as i32;
//! let open = |stream| {
//!     File::options().read(true).write(true).custom_flags(flags).open(format!("/dev/snd/{stream}"))
//! };
//! let speaker = open("pcmC0D0p")?;
//! println!("it takes {}", rusty_alsa::takes(&speaker)?);
//! let mut speaker = Player::new(&speaker, &Config::new(48_000, 2, Format::S16Le))?;
//! speaker.write_all(&[0i16; 2 * 48_000], Duration::from_secs(1))?;
//! speaker.drain()?;
//!
//! let mut microphone = Recorder::new(&open("pcmC0D0c")?, &Config::new(48_000, 1, Format::S16Le))?;
//! microphone.start()?;
//! let mut block = [0i16; 480];
//! while microphone.wait(Duration::from_secs(1))? {
//!     let frames = microphone.read(&mut block)?;
//! }
//! # Ok(())
//! # }
//! ```
//!
//! What a device says of itself is untrusted input: the crate denies indexing, `unwrap`,
//! `expect` and `panic` outside tests. `unsafe` is only for the kernel's calls, and to see
//! samples as bytes.

#![cfg_attr(
    not(test),
    deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

mod control;
mod error;
mod pcm;
mod sys;

pub use control::{Control, Controls, Decibels, Kind, Volume};
pub use error::{Error, Result};
pub use pcm::{Config, Format, Part, Player, Recorder, Sample, Takes, takes};
