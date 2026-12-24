//! The app that hears what is said and gives it to the shell as text (the `voice` crate).
//!
//! The system starts it without arguments. The window of a desktop, which has no microphone to give,
//! starts it with `desktop` and the folder of the models: then it hears with the desktop's.

use std::{
    env,
    os::fd::{FromRawFd, OwnedFd},
    path::PathBuf,
    process::ExitCode,
};

use rustix::process::setpriority_process;
use voice::Microphones;

/// Where the models are, on the data partition.
const MODELS: &str = "/qdos/models";

/// The shell's pictures go before the text.
const NICE: i32 = 10;

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let (microphones, models) = match &args[..] {
        [] => (Microphones::System, PathBuf::from(MODELS)),
        [desktop, models] if desktop == "desktop" => (Microphones::Desktop, models.into()),
        _ => {
            eprintln!("Usage: qdos-voice [desktop <the models' folder>]");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = setpriority_process(None, NICE) {
        eprintln!("the priority stays as it is: {error}");
    }
    // SAFETY: the system starts each app with its connection at CONNECTION_FD, and so does the window.
    let connection = unsafe { OwnedFd::from_raw_fd(qdos::CONNECTION_FD) };
    match voice::run(connection, models, microphones) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("it ends: {error}");
            ExitCode::FAILURE
        }
    }
}
