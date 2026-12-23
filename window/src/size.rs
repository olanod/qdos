//! The size the window had last, for it to open so again: in a file of the user's state folder,
//! by the window's id. Where it was is the desktop's own to know.

use std::{env, fs, path::PathBuf};

use crate::MOST;

/// The size that the window `id` had last, if that is known.
pub fn last(id: &str) -> Option<[u32; 2]> {
    size(&fs::read_to_string(file(id)?).ok()?)
}

/// Keeps `width` and `height` as the last of the window `id`, if the user has a folder for it.
pub fn keep(id: &str, [width, height]: [u32; 2]) {
    if let Some(file) = file(id) {
        let _ = file.parent().map(fs::create_dir_all);
        let _ = fs::write(file, format!("{width}x{height}\n"));
    }
}

/// The file it is in: none if `id` cannot name a folder.
fn file(id: &str) -> Option<PathBuf> {
    let state = env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|state| state.is_absolute());
    let state = state.or_else(|| Some(env::home_dir()?.join(".local/state")))?;
    let names = !["", ".", ".."].contains(&id) && !id.contains('/');
    names.then(|| state.join(id).join("window-size"))
}

/// The size that `text` says, if a window can have it.
fn size(text: &str) -> Option<[u32; 2]> {
    let (width, height) = text.trim_end().split_once('x')?;
    let size = [width.parse().ok()?, height.parse().ok()?];
    size.iter().all(|side| (1..=MOST).contains(side)).then_some(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file that is broken, or says a size no window has, says none.
    #[test]
    fn a_size_is_one_a_window_can_have() {
        assert_eq!(size("1600x1000\n"), Some([1600, 1000]));
        for broken in ["", "1600", "1600x", "1600x1000x2", "-1x1000", "0x1000", "1600x99999", "1600x99999999999"] {
            assert_eq!(size(broken), None, "{broken}");
        }
    }

    /// The file is in a folder of the window's own.
    #[test]
    fn an_id_names_one_folder() {
        assert!(file("org.example.notes").unwrap().ends_with("org.example.notes/window-size"));
        for id in ["", ".", "..", "../notes", "/notes"] {
            assert_eq!(file(id), None, "{id}");
        }
    }
}
