//! The process that reads what access points send, which anyone in reach can make up: so
//! it has no rights, no network, and nothing open but its socket to the system process.
//! It answers what that brings, a scan's entries or, started with [`JOIN`], the frames of a
//! network that is joined, until the system process ends it. It ends by itself, with exit
//! code 1, once the socket closes or brings anything else.

#![deny(unsafe_code)]

use std::{
    env,
    os::fd::{FromRawFd, OwnedFd},
    process::ExitCode,
};

use conduits::Error;
use wifi::{JOIN, JoinerEnd, Joining, ReaderEnd, Reply, SYSTEM_FD};

fn main() -> ExitCode {
    // Whichever it is, it ends with an error.
    _ = match env::args().nth(1).as_deref() {
        Some(JOIN) => join(inherited()),
        _ => read(inherited()),
    };
    ExitCode::FAILURE
}

fn read(system: OwnedFd) -> Result<(), Error> {
    let system = ReaderEnd::try_from(system)?;
    loop {
        system.send(&system.recv()?.read())?;
    }
}

fn join(system: OwnedFd) -> Result<(), Error> {
    let system = JoinerEnd::try_from(system)?;
    let mut handshake = None;
    loop {
        match (system.recv()?, &mut handshake) {
            (Joining::Network(join), None) => handshake = join.handshake(),
            (Joining::Frame { frame, nonce }, Some(handshake)) => system.send(&Reply(handshake.receive(&frame, nonce)))?,
            _ => return Ok(()),
        }
    }
}

#[expect(unsafe_code, reason = "the descriptor the process is started with")]
fn inherited() -> OwnedFd {
    // SAFETY: the system process starts it with this one open, and nothing else here
    // takes it.
    unsafe { OwnedFd::from_raw_fd(SYSTEM_FD) }
}
