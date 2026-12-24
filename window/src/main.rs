use std::{
    env,
    path::Path,
    process::{Command, ExitCode},
};

use qdos_window::Settings;

/// Shows the views of the apps whose programs it is given in a window, each named as its
/// program is. The first that has a view may have a world.
fn main() -> ExitCode {
    let programs = env::args_os().skip(1);
    let apps: Vec<_> = programs
        .map(|app| (Path::new(&app).file_name().unwrap_or(&app).to_string_lossy().into_owned(), Command::new(&app)))
        .collect();
    if apps.is_empty() {
        eprintln!("Usage: qdos-window <an app's program>…");
        return ExitCode::FAILURE;
    }
    let may_have_world = apps.iter().map(|(name, _)| name).find(|name| *name != "voice").cloned();
    match qdos_window::run(Settings { may_have_world, ..Settings::new("qdos", "qdos") }, apps) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
