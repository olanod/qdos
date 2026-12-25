//! A list of models, such as `voice/models.toml`: files that a program reads and that are too
//! large for the source tree and the initrd.

use crate::{board::File, lock::Mirror};
use color_eyre::{Result, eyre::eyre};
use serde::Deserialize;
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// The licences that go with the files in an image, each by its file name. `licences::read`
    /// finds them.
    #[serde(default)]
    pub licences: Vec<PathBuf>,
    #[serde(default, rename = "file")]
    pub files: Vec<File>,
}

impl List {
    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).map_err(|e| eyre!("{}: {e}", path.display()))?;
        toml::from_str(&text).map_err(|e| eyre!("{}: {e}", path.display()))
    }

    /// Its files, each with its path. Downloads what the cache lacks.
    pub fn read(&self, mirror: &Mirror) -> Result<Vec<(String, Vec<u8>)>> {
        let read = |file: &File| {
            let bytes = mirror.download(&file.url, file.size, &file.sha256)?;
            Ok((file.path.0.to_string_lossy().into(), bytes))
        };
        self.files.iter().map(read).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lists_load() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for (list, files, licences) in [("voice/models.toml", 4, 1), ("speaker/models.toml", 5, 2)] {
            let path = root.join(list);
            let list = List::load(&path).unwrap();
            assert_eq!(list.files.len(), files);
            assert_eq!(crate::licences::read(&list.licences, &path, &root).unwrap().len(), licences);
        }
    }
}
