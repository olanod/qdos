use std::time::{SystemTime, UNIX_EPOCH};

// Tells one build from the next on the serial log. With no rerun-if line, cargo runs
// this again whenever a file of the package changes.
fn main() {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    println!("cargo::rustc-env=BUILD_TIME={secs}");
}
