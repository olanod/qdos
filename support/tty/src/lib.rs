//! A serial device as a raw Linux tty, such as `cdc_acm`'s `/dev/ttyACM*` or a virtio
//! console's `/dev/hvc*`, read and written with deadlines.

#![deny(unsafe_code)]

#[expect(unsafe_code, reason = "the two modem-line ioctls, which rustix does not wrap")]
mod modem;

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{Mode, OFlags},
    io::Errno,
    termios::{self, ControlModes, InputModes, LocalModes, OptionalActions, OutputModes, QueueSelector, SpecialCodeIndex},
};
use std::{
    io,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    path::Path,
    time::Instant,
};

const BAUD: u32 = 115_200;

pub struct Tty {
    fd: OwnedFd,
}

impl Tty {
    /// Opens the tty non-blocking, without making it the controlling terminal, and
    /// makes it raw at once: the default line discipline would echo what the device
    /// sends back to it, and hold it back until a newline. No call opens a tty raw,
    /// and a new one (a device just plugged in) is cooked, so what the device sends
    /// between the open and the switch is echoed back to it. That window is kept
    /// short: raw without waiting for output to drain, then both queues flushed,
    /// which drops whatever arrived before, as it was read in that mode, and the echo
    /// still queued in a driver that can flush (`cdc_acm` can, a virtio console
    /// cannot). Opening raises DTR and RTS; closing drops both, since `HUPCL` is kept.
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
        termios::tcflush(&fd, QueueSelector::IOFlush)?;
        Ok(Self { fd })
    }

    /// Writes all of `bytes`, or fails once `deadline` has passed.
    pub fn write_all(&mut self, mut bytes: &[u8], deadline: Instant) -> io::Result<()> {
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

    /// Reads what has arrived into `buf`, waiting for it until `deadline` at most.
    /// `Ok(0)` means that nothing came by then; a hang-up is an error.
    pub fn read(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize> {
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

    /// Sends a BREAK, a quarter of a second or more of a held line; Linux reads one on
    /// its serial console as the start of a magic SysRq.
    pub fn send_break(&mut self) -> io::Result<()> {
        Ok(termios::tcsendbreak(&self.fd)?)
    }

    /// Sets DTR and RTS together, in one request.
    pub fn set_lines(&mut self, dtr: bool, rts: bool) -> io::Result<()> {
        modem::set(&self.fd, dtr, rts)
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

/// For a wait on the tty beside other descriptors.
impl AsFd for Tty {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

/// A tty [`Tty::open`] opened, passed on as a descriptor.
impl From<OwnedFd> for Tty {
    fn from(fd: OwnedFd) -> Self {
        Self { fd }
    }
}

impl From<Tty> for OwnedFd {
    fn from(tty: Tty) -> Self {
        tty.fd
    }
}
