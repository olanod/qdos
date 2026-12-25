//! The app that says texts for the shell (the `speaker` crate). The window of a desktop starts it, with the
//! folder of the models, and it speaks through the desktop's speakers.

use std::{
    env,
    os::fd::{FromRawFd, OwnedFd},
    process::ExitCode,
};

use rustix::process::setpriority_process;

/// The shell's pictures go before the sound.
const NICE: i32 = 10;

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [models] = &args[..] else {
        eprintln!("Usage: qdos-speaker <the models' folder>");
        return ExitCode::FAILURE;
    };
    if let Err(error) = setpriority_process(None, NICE) {
        eprintln!("the priority stays as it is: {error}");
    }
    // SAFETY: the window starts each app with its connection at CONNECTION_FD.
    let connection = unsafe { OwnedFd::from_raw_fd(qdos::CONNECTION_FD) };
    match speaker::run(connection, models.into()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("it ends: {error}");
            ExitCode::FAILURE
        }
    }
}
