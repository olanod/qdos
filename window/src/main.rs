use std::{
    env,
    path::Path,
    process::{Command, ExitCode},
};

use qdos_window::Settings;

/// Shows the views of the apps whose programs it is given in a window, each named as its
/// program is. The first may have a world, and speak. After `--voice` comes what hears the user dictate, and
/// the folder of its models; and after `--speaker` what speaks, with its. With `--still` first the world doesn't sway.
fn main() -> ExitCode {
    let mut programs = env::args_os().skip(1).peekable();
    let mut settings = Settings::new("qdos", "qdos");
    settings.sways = programs.next_if(|arg| arg == "--still").is_none();
    if programs.next_if(|arg| arg == "--voice").is_some() {
        settings.voice = programs.next().map(|program| {
            let mut voice = Command::new(program);
            voice.arg("desktop").args(programs.next());
            voice
        });
    }
    if programs.next_if(|arg| arg == "--speaker").is_some() {
        settings.speaker = programs.next().map(|program| {
            let mut speaker = Command::new(program);
            speaker.args(programs.next());
            speaker
        });
    }
    let apps: Vec<_> = programs
        .map(|app| (Path::new(&app).file_name().unwrap_or(&app).to_string_lossy().into_owned(), Command::new(&app)))
        .collect();
    if apps.is_empty() {
        eprintln!(
            "Usage: qdos-window [--still] [--voice <qdos-voice> <the models' folder>] \
             [--speaker <qdos-speaker> <the models' folder>] <an app's program>…"
        );
        return ExitCode::FAILURE;
    }
    settings.may_have_world = apps.first().map(|(name, _)| name.clone());
    settings.may_speak = settings.may_have_world.clone();
    match qdos_window::run(settings, apps) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
