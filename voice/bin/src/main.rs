//! The app that hears what is said and gives it to the shell as text (the `voice` crate).

use std::{
    os::fd::{FromRawFd, OwnedFd},
    process::ExitCode,
};

use rustix::process::setpriority_process;

/// Where the models are, on the data partition.
const MODELS: &str = "/qdos/models";

/// The shell's pictures go before the text.
const NICE: i32 = 10;

fn main() -> ExitCode {
    if let Err(error) = setpriority_process(None, NICE) {
        eprintln!("the priority stays as it is: {error}");
    }
    // SAFETY: the system starts each app with its connection at CONNECTION_FD.
    let connection = unsafe { OwnedFd::from_raw_fd(qdos::CONNECTION_FD) };
    match voice::run(connection, MODELS.into()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("the system: {error}");
            ExitCode::FAILURE
        }
    }
}
