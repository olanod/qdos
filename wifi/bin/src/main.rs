//! The process that reads what access points send, which anyone in reach can make up: so
//! it has no rights, no network, and nothing open but its socket to the system process.
//! It answers each [`Entry`] with what that says, until the system process ends it. It ends
//! by itself, with exit code 1, once the socket closes or brings anything else.

#![deny(unsafe_code)]

use std::{
    io,
    os::fd::{FromRawFd, OwnedFd},
    process::ExitCode,
};

use wifi::{ReaderEnd, SYSTEM_FD};

fn main() -> ExitCode {
    let Ok(system) = inherited() else { return ExitCode::FAILURE };
    while let Ok(entry) = system.recv() {
        if system.send(&entry.read()).is_err() {
            break;
        }
    }
    ExitCode::FAILURE
}

#[expect(unsafe_code, reason = "the descriptor the process is started with")]
fn inherited() -> io::Result<ReaderEnd> {
    // SAFETY: the system process starts it with this one open, and nothing else here
    // takes it.
    ReaderEnd::try_from(unsafe { OwnedFd::from_raw_fd(SYSTEM_FD) })
}
