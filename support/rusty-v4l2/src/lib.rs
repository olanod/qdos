//! `rusty-v4l2` — Safe Rust interface to Linux V4L2 video capture.
//!
//! A from-scratch implementation using direct ioctls via rustix,
//! no libc dependency, with mmap zero-copy frame capture.
//!
//! # Video capture
//!
//! ```no_run
//! use rusty_v4l2::{Device, Config, PixelFormat};
//!
//! let dev = Device::open(0)?
//!     .configure(Config::new(1280, 720, PixelFormat::YUYV))?
//!     .start()?;
//! let frame = dev.dequeue()?;
//! // process frame.data ...
//! dev.requeue(frame)?;
//! # Ok::<(), rusty_v4l2::Error>(())
//! ```

#![no_std]
#![cfg_attr(not(feature = "std"), allow(unused_imports))]

#[cfg(feature = "alloc")]
extern crate alloc;

mod device;
mod error;
pub(crate) mod sys;

pub use device::{Capabilities, Config, Device, Frame, Open, Streaming};
pub use error::{Error, Result};
pub use sys::abi::PixelFormat;
