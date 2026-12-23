//! Linux's sound cards over the kernel's own interface, ALSA's ioctls, with no C library:
//! their streams, to play and to record.
//!
//! ```no_run
//! use std::{fs::File, time::Duration};
//! use rusty_alsa::{Capture, Config, Format, Playback};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let open = |stream| File::options().read(true).write(true).open(format!("/dev/snd/{stream}"));
//! let speaker = open("pcmC0D0p")?;
//! println!("it takes {}", rusty_alsa::takes(&speaker)?);
//! let mut speaker = Playback::open(&speaker, &Config::new(48_000, 2, Format::S16Le))?;
//! speaker.write_all(&[0i16; 2 * 48_000], Duration::from_secs(1))?;
//! speaker.drain(Duration::from_secs(1))?;
//!
//! let mut microphone = Capture::open(&open("pcmC0D0c")?, &Config::new(48_000, 1, Format::S16Le))?;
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

mod error;
mod pcm;
mod sys;

pub use error::{Error, Result};
pub use pcm::{Capture, Config, Format, Part, Playback, Sample, Takes, takes};
