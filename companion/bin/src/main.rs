//! The companion process: runs the SBC's end of the link over the MCU's tty, its
//! fd 3, and reports to the system process over its fd 4 (the `companion` crate).
//! On the system's flash command, which brings the firmware as a descriptor, it
//! reports that the flash begins, writes the firmware into the MCU through the
//! chip's ROM, reports how that went, and runs a new session. Started by the
//! system process with nothing else, as a user of its own; it ends, with exit code
//! 1, when the tty hangs up, either descriptor fails, or a command is malformed.

#![deny(unsafe_code)]

use std::{
    fs::File,
    io::{self, IoSliceMut},
    mem::MaybeUninit,
    num::NonZeroU32,
    os::fd::{FromRawFd, OwnedFd},
    process::ExitCode,
    time::{Duration, Instant},
};

use companion::{COMMAND_MAX, Command, Link, REPORT_MAX, Report, SYSTEM_FD, TTY_FD, flash, read_image};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
    net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendFlags, recvmsg, send},
    rand::{GetRandomFlags, getrandom},
};
use tty::Tty;

/// How long a hello may wait for the tty. A peer that reads nothing loses it, and
/// the zero in front of the next one cuts off what went out of it.
const WRITE: Duration = Duration::from_millis(100);

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn run() -> io::Result<()> {
    let (mut tty, system) = inherited();
    loop {
        let (Command::Flash { flash_size }, firmware) = hold(&mut tty, &system)?;
        tell(&system, Report::Flashing)?;
        let flashed = read_image(&firmware).and_then(|image| flash(&mut tty, &image, flash_size));
        drop(firmware);
        tell(&system, flashed.map_or_else(Report::FlashFailed, |()| Report::Flashed))?;
    }
}

/// Runs a session on the tty, new at each call, until the system sends a command.
fn hold(tty: &mut Tty, system: &OwnedFd) -> io::Result<(Command, File)> {
    let mut link = Link::new(session_id()?, Instant::now());
    let (mut buf, mut out) = ([0; 4096], [0; link::WIRE_MAX]);
    loop {
        let mut told = Ok(());
        let mut report = |report| {
            if told.is_ok() {
                told = tell(system, report);
            }
        };
        if let Some(hello) = link.tick(Instant::now(), &mut out, &mut report) {
            match tty.write_all(hello, Instant::now() + WRITE) {
                Err(e) if e.kind() != io::ErrorKind::TimedOut => return Err(e),
                _ => {}
            }
        }
        // Until the next tick at most, so that a flood of bytes delays no hello.
        let (from_tty, from_system) = wait(tty, system, link.deadline())?;
        if from_system {
            return command(system);
        }
        if from_tty {
            let n = tty.read(&mut buf, Instant::now())?;
            link.receive(buf.get(..n).unwrap_or_default(), Instant::now(), &mut report);
        }
        told?;
    }
}

/// Waits until the tty or the socket has something, or a hang-up, or `deadline`
/// passes: whether each has.
fn wait(tty: &Tty, system: &OwnedFd, deadline: Instant) -> io::Result<(bool, bool)> {
    let mut fds = [PollFd::new(tty, PollFlags::IN), PollFd::new(system, PollFlags::IN)];
    let left = deadline.saturating_duration_since(Instant::now());
    let timeout = Timespec::try_from(left).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    match poll(&mut fds, Some(&timeout)) {
        Ok(_) => {}
        Err(Errno::INTR) => return Ok((false, false)),
        Err(e) => return Err(e.into()),
    }
    let [tty, system] = fds.map(|fd| !fd.revents().is_empty());
    Ok((tty, system))
}

/// The system's next command, and the one descriptor that comes with it. Anything
/// else ends the process: the system sends nothing else.
fn command(system: &OwnedFd) -> io::Result<(Command, File)> {
    let mut buf = [0; COMMAND_MAX];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let got = recvmsg(system, &mut [IoSliceMut::new(&mut buf)], &mut control, RecvFlags::CMSG_CLOEXEC)?;
    if got.bytes == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let malformed = || io::Error::from(io::ErrorKind::InvalidData);
    if got.flags.intersects(ReturnFlags::TRUNC | ReturnFlags::CTRUNC) {
        return Err(malformed());
    }
    let mut fds = control.drain().flat_map(|message| match message {
        RecvAncillaryMessage::ScmRights(fds) => fds.collect(),
        _ => vec![],
    });
    let (Some(fd), None) = (fds.next(), fds.next()) else { return Err(malformed()) };
    match postcard::take_from_bytes(buf.get(..got.bytes).unwrap_or_default()) {
        Ok((command, [])) => Ok((command, File::from(fd))),
        _ => Err(malformed()),
    }
}

#[expect(unsafe_code, reason = "the descriptors the process is started with")]
fn inherited() -> (Tty, OwnedFd) {
    // SAFETY: the system process starts it with both open, and nothing else here
    // takes them.
    unsafe { (Tty::from(OwnedFd::from_raw_fd(TTY_FD)), OwnedFd::from_raw_fd(SYSTEM_FD)) }
}

/// A session id new at this start, from the kernel's random numbers: never 0.
fn session_id() -> io::Result<NonZeroU32> {
    loop {
        let mut bytes = [0; 4];
        if getrandom(&mut bytes, GetRandomFlags::empty())? == 4
            && let Some(id) = NonZeroU32::new(u32::from_le_bytes(bytes))
        {
            return Ok(id);
        }
    }
}

/// One report, one datagram. Never more than a few a second: the link holds back
/// its own, and a flash makes three.
fn tell(system: &OwnedFd, report: Report) -> io::Result<()> {
    let mut buf = [0; REPORT_MAX];
    let bytes = postcard::to_slice(&report, &mut buf).map_err(io::Error::other)?;
    send(system, bytes, SendFlags::NOSIGNAL)?;
    Ok(())
}
