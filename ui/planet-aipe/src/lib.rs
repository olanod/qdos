pub mod backend;
pub mod core;
pub mod navigation;
pub mod rendering;
pub mod ui;
pub mod world;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static ASSET_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Resolve the assets directory.
///
/// In dev builds: `$CARGO_MANIFEST_DIR/assets/` (absolute, for std::fs::read).
/// In production: `assets` (Bevy resolves relative to binary dir → `/bin/assets/`).
pub fn asset_dir() -> &'static Path {
    ASSET_DIR.get_or_init(|| {
        // Dev: cargo sets CARGO_MANIFEST_DIR to the crate root
        if let Some(manifest) = std::env::var_os("CARGO_MANIFEST_DIR") {
            return PathBuf::from(manifest).join("assets");
        }
        // Production: assets sit next to the binary (e.g. /bin/assets/).
        // Resolve relative to the binary's directory for std::fs::read.
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let candidate = dir.join("assets");
                if candidate.is_dir() {
                    return candidate;
                }
            }
        }
        PathBuf::from("assets")
    })
}

/// Resolve a path relative to the assets directory.
pub fn asset_path(relative: &str) -> PathBuf {
    asset_dir().join(relative)
}
