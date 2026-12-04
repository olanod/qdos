//! The chip's USB serial port as a Linux tty (`cdc_acm`'s `/dev/ttyACM*`). Opening
//! it raises both lines, (1,1), which the chip ignores; closing drops both, (0,0).
//! Neither resets it.

use crate::{Lines, Port};
use std::{io, time::Instant};

pub use ::tty::Tty;

impl Port for Tty {
    fn write_all(&mut self, bytes: &[u8], deadline: Instant) -> io::Result<()> {
        Tty::write_all(self, bytes, deadline)
    }

    fn read(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize> {
        Tty::read(self, buf, deadline)
    }
}

impl Lines for Tty {
    /// The `cdc_acm` driver sends the chip both lines in one request.
    fn set(&mut self, dtr: bool, rts: bool) -> io::Result<()> {
        self.set_lines(dtr, rts)
    }
}
