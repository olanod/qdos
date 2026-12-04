//! The chip's USB serial port as a Linux tty (`cdc_acm`'s `/dev/ttyACM*`).

#[expect(unsafe_code, reason = "the two modem-line ioctls, which rustix does not wrap")]
mod modem;

use crate::{Lines, Port};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{Mode, OFlags},
    io::Errno,
    termios::{self, ControlModes, InputModes, LocalModes, OptionalActions, OutputModes, SpecialCodeIndex},
};
use std::{io, os::fd::OwnedFd, path::Path, time::Instant};

const BAUD: u32 = 115_200;

pub struct Tty {
    fd: OwnedFd,
}

impl Tty {
    /// Opens the tty without making it the controlling terminal, and makes it raw at
    /// once: the default line discipline would echo what the chip prints back to it.
    /// Opening raises both lines, (1,1), which the chip ignores; closing drops both,
    /// (0,0), since `HUPCL` is kept. Neither resets it.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = rustix::fs::open(path.as_ref(), flags, Mode::empty())?;
        let mut attrs = termios::tcgetattr(&fd)?;
        attrs.input_modes = InputModes::empty();
        attrs.output_modes = OutputModes::empty();
        attrs.local_modes = LocalModes::empty();
        attrs.control_modes = ControlModes::CS8 | ControlModes::CREAD | ControlModes::CLOCAL | ControlModes::HUPCL;
        attrs.special_codes[SpecialCodeIndex::VMIN] = 0;
        attrs.special_codes[SpecialCodeIndex::VTIME] = 0;
        // After the control modes, which hold the speed's bits.
        attrs.set_speed(BAUD)?;
        termios::tcsetattr(&fd, OptionalActions::Now, &attrs)?;
        Ok(Self { fd })
    }

    /// Waits until the tty is ready for `flags` or `deadline` passes; false then.
    fn wait(&self, flags: PollFlags, deadline: Instant) -> io::Result<bool> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let timeout = Timespec::try_from(left).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
            match poll(&mut [PollFd::new(&self.fd, flags)], Some(&timeout)) {
                Ok(n) => return Ok(n > 0),
                Err(Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}

impl Port for Tty {
    fn write_all(&mut self, mut bytes: &[u8], deadline: Instant) -> io::Result<()> {
        while !bytes.is_empty() {
            if !self.wait(PollFlags::OUT, deadline)? {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match rustix::io::write(&self.fd, bytes) {
                Ok(n) => bytes = bytes.get(n..).unwrap_or_default(),
                Err(Errno::AGAIN | Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize> {
        loop {
            if !self.wait(PollFlags::IN, deadline)? {
                return Ok(0);
            }
            match rustix::io::read(&self.fd, &mut *buf) {
                // The tty hung up: the device left the bus.
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => return Ok(n),
                Err(Errno::AGAIN | Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}

impl Lines for Tty {
    fn set(&mut self, dtr: bool, rts: bool) -> io::Result<()> {
        modem::set(&self.fd, dtr, rts)
    }
}
