//! `Tty::open` on a pseudo-terminal, whose slave has the same line discipline as a
//! device's tty, and is cooked with echo on when it is made.

use rustix::{
    event::{PollFd, PollFlags, poll},
    io::{read, write},
    pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt},
};
use std::{
    os::{fd::OwnedFd, unix::ffi::OsStrExt},
    path::PathBuf,
    time::{Duration, Instant},
};
use tty::Tty;

/// The master, as the device's end, and the slave's path.
fn pty() -> (OwnedFd, PathBuf) {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&master).unwrap();
    unlockpt(&master).unwrap();
    let name = ptsname(&master, Vec::new()).unwrap();
    (master, std::ffi::OsStr::from_bytes(name.as_bytes()).into())
}

/// What the master reads within 200 ms.
fn drain(master: &OwnedFd) -> Vec<u8> {
    let (mut out, mut buf) = (Vec::new(), [0; 256]);
    while poll(&mut [PollFd::new(master, PollFlags::IN)], Some(&Duration::from_millis(200).try_into().unwrap())).unwrap() > 0 {
        let n = read(master, &mut buf).unwrap();
        out.extend_from_slice(&buf[..n]);
    }
    out
}

/// Bytes, a zero and control bytes among them, that a cooked tty would echo, hold
/// back for want of a newline, or act on.
const SENT: &[u8] = b"\0QD\x01\x03\x12\x7f\x0dLK\0";

#[test]
fn a_tty_is_raw_once_open_and_drops_what_came_before() {
    let (master, path) = pty();
    write(&master, b"cooked").unwrap();
    assert_eq!(drain(&master), b"cooked", "a new pty echoes");
    let mut tty = Tty::open(&path).unwrap();
    let mut buf = [0; 64];
    let deadline = Instant::now() + Duration::from_millis(200);
    assert_eq!(tty.read(&mut buf, deadline).unwrap(), 0, "what came before the open was kept");
    write(&master, SENT).unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut got = Vec::new();
    while got.len() < SENT.len() {
        let n = tty.read(&mut buf, deadline).unwrap();
        assert!(n > 0, "read {got:02x?} of {SENT:02x?}");
        got.extend_from_slice(&buf[..n]);
    }
    assert_eq!(got, SENT);
    assert_eq!(drain(&master), b"", "the tty echoed");
}
