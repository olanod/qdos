//! A client for the serial protocol of the ESP32-S3's ROM, enough to write the
//! companion's flash through the chip's own download mode and nothing more
//! (`docs/companion-firmware.md`, "Updates"). What it relies on was measured on a
//! T4-S3 (`docs/research/t4-s3.md`).
//!
//! The chip is less trusted than the host, so the client is narrow by construction:
//!
//! - It can send eight commands and no other: SYNC, GET_SECURITY_INFO, SPI_SET_PARAMS,
//!   SPI_ATTACH, FLASH_BEGIN, FLASH_DATA, SPI_FLASH_MD5, and WRITE_REG, three times when
//!   connecting, to the RTC watchdog's two registers, to turn it off. No public
//!   function takes a register address, so it cannot express an eFuse write. No
//!   register read, RAM download, stub, FLASH_END, compressed write, baud change or
//!   flash read.
//! - Nothing the device sends can make it panic, and a reply longer than any the
//!   protocol defines is dropped.
//! - Any refused, malformed or missing reply ends the operation, and every wait has a
//!   deadline.
//!
//! [`Rom`] speaks the protocol over any [`Port`]; [`enter_download`] and
//! [`run_firmware`] drive the chip's reset lines through any [`Lines`]; [`tty::Tty`]
//! is both, for the chip's USB serial port on Linux. [`identity`] reads from an image
//! the identity its firmware sends in the link's hello.

#![deny(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod image;
mod lines;
mod rom;
mod slip;
pub mod tty;

pub use image::{BadImage, identity};
pub use lines::{Lines, enter_download, run_firmware};
pub use rom::{Error, Op, Region, Rom, SecurityInfo, check};

use std::{io, time::Instant};

/// A byte stream to the chip.
pub trait Port {
    /// Writes all of `bytes`, or fails once `deadline` has passed.
    fn write_all(&mut self, bytes: &[u8], deadline: Instant) -> io::Result<()>;
    /// Reads what has arrived into `buf`, waiting for it until `deadline` at most.
    /// `Ok(0)` means that nothing came by then; an end of the stream is an error.
    fn read(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize>;
}

impl<P: Port + ?Sized> Port for &mut P {
    fn write_all(&mut self, bytes: &[u8], deadline: Instant) -> io::Result<()> {
        (**self).write_all(bytes, deadline)
    }

    fn read(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize> {
        (**self).read(buf, deadline)
    }
}
