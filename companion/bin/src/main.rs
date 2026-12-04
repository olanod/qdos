//! The companion process: runs the SBC's end of the link over the MCU's tty, its
//! fd 3, and reports to the system process over its fd 4 (the `companion` crate).
//! Started by the system process with nothing else, as a user of its own; it ends,
//! with exit code 1, when the tty hangs up or either descriptor fails.

#![deny(unsafe_code)]

use std::{
    io,
    num::NonZeroU32,
    os::fd::{FromRawFd, OwnedFd},
    process::ExitCode,
    time::{Duration, Instant},
};

use companion::{Link, REPORT_MAX, Report, SYSTEM_FD, TTY_FD};
use rustix::{
    net::{SendFlags, send},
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
    let mut link = Link::new(session_id()?, Instant::now());
    let (mut buf, mut out) = ([0; 4096], [0; link::WIRE_MAX]);
    loop {
        let mut told = Ok(());
        let mut report = |report| {
            if told.is_ok() {
                told = tell(&system, report);
            }
        };
        if let Some(hello) = link.tick(Instant::now(), &mut out, &mut report) {
            match tty.write_all(hello, Instant::now() + WRITE) {
                Err(e) if e.kind() != io::ErrorKind::TimedOut => return Err(e),
                _ => {}
            }
        }
        // Until the next tick at most, so that a flood of bytes delays no hello.
        let n = tty.read(&mut buf, link.deadline())?;
        link.receive(buf.get(..n).unwrap_or_default(), Instant::now(), &mut report);
        told?;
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

/// One report, one datagram. Never more than a few a second: the link holds them
/// back.
fn tell(system: &OwnedFd, report: Report) -> io::Result<()> {
    let mut buf = [0; REPORT_MAX];
    let bytes = postcard::to_slice(&report, &mut buf).map_err(io::Error::other)?;
    send(system, bytes, SendFlags::NOSIGNAL)?;
    Ok(())
}
