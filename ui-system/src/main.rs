use std::process::ExitCode;

fn main() -> ExitCode {
    match ui_system::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ui-system: {e}");
            ExitCode::FAILURE
        }
    }
}
