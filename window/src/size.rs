//! The size the window had last, for it to open so again: in a file of the user's state folder,
//! by the window's id. Where it was is the desktop's own to know.

use std::{env, fs, io::Read, path::PathBuf};

use crate::MOST;

/// The file in its folder.
const FILE: &str = "window-size";

/// The size that the window `id` had last, if that is known.
pub fn last(id: &str) -> Option<[u32; 2]> {
    let file = folder(id)?.join(FILE);
    // Of a pipe there the end may never come.
    fs::metadata(&file).ok().filter(fs::Metadata::is_file)?;
    let mut said = String::new();
    // Longer than any size is, and so no more of whatever it is.
    fs::File::open(file).ok()?.take(32).read_to_string(&mut said).ok()?;
    size(&said)
}

/// Keeps `size` as the last of the window `id`, if the user has a folder for it.
pub fn keep(id: &str, size: [u32; 2]) {
    if let Some(folder) = folder(id) {
        let _ = fs::create_dir_all(&folder);
        let _ = fs::write(folder.join(FILE), text(size));
    }
}

/// The folder of the window's own: none if `id` cannot name one.
fn folder(id: &str) -> Option<PathBuf> {
    let state = env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|state| state.is_absolute());
    let state = state.or_else(|| Some(env::home_dir()?.join(".local/state")))?;
    let names = !["", ".", ".."].contains(&id) && !id.contains('/');
    names.then(|| state.join(id))
}

/// How a size is written, on a line.
fn text([width, height]: [u32; 2]) -> String {
    format!("{width}x{height}\n")
}

/// The size that `text` says, if a window can have it: none of a line cut short, as that would
/// be another.
fn size(text: &str) -> Option<[u32; 2]> {
    let (width, height) = text.strip_suffix('\n')?.split_once('x')?;
    let size = [width.parse().ok()?, height.parse().ok()?];
    size.iter().all(|side| (1..=MOST).contains(side)).then_some(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file that is broken, or says a size no window has, says none.
    #[test]
    fn a_size_is_one_a_window_can_have() {
        assert_eq!(size(&text([1600, 1000])), Some([1600, 1000]));
        for broken in ["", "1600", "1600x", "1600x1000x2", "-1x1000", "0x1000", "1600x99999", "1600x99999999999"] {
            assert_eq!(size(&format!("{broken}\n")), None, "{broken}");
        }
        assert_eq!(size("1600x10"), None, "cut short");
    }

    /// The folder is the window's own.
    #[test]
    fn an_id_names_one_folder() {
        assert!(folder("org.example.notes").unwrap().ends_with("org.example.notes"));
        for id in ["", ".", "..", "../notes", "/notes"] {
            assert_eq!(folder(id), None, "{id}");
        }
    }
}
