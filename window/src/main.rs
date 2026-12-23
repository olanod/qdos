use std::{
    env,
    process::{Command, ExitCode},
};

/// Shows the views of the apps whose programs it is given in a window.
fn main() -> ExitCode {
    let apps: Vec<_> = env::args_os().skip(1).map(Command::new).collect();
    if apps.is_empty() {
        eprintln!("Usage: qdos-window <an app's program>…");
        return ExitCode::FAILURE;
    }
    match qdos_window::run(apps) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
