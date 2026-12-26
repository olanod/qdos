//! The app that says texts for the shell (the `speaker` crate).
//!
//! The system starts it without arguments. The window of a desktop, which has no speakers to give, starts it
//! with the folder of the models: then it speaks through the desktop's.

use std::{
    env,
    os::fd::{FromRawFd, OwnedFd},
    process::ExitCode,
};

use rustix::process::setpriority_process;
use speaker::Through;

/// Where the system has the models of the card.
const MODELS: &str = "/models";

/// The shell's pictures go before the sound.
const NICE: i32 = 10;

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let (models, through) = match &args[..] {
        [] => (MODELS.into(), Through::System),
        [models] => (models.into(), Through::Desktop),
        _ => {
            eprintln!("Usage: qdos-speaker [<the models' folder>]");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = setpriority_process(None, NICE) {
        eprintln!("the priority stays as it is: {error}");
    }
    // SAFETY: the system starts each app with its connection at CONNECTION_FD, and so does the window.
    let connection = unsafe { OwnedFd::from_raw_fd(qdos::CONNECTION_FD) };
    match speaker::run(connection, models, through) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("it ends: {error}");
            ExitCode::FAILURE
        }
    }
}
