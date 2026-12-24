//! A list of models, such as `voice/models.toml`: files that a program reads and that are too
//! large for the source tree and the initrd.

use crate::{board::File, licences, lock::Mirror};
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
    licences: Vec<PathBuf>,
    #[serde(default, rename = "file")]
    pub files: Vec<File>,
}

impl List {
    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).map_err(|e| eyre!("{}: {e}", path.display()))?;
        toml::from_str(&text).map_err(|e| eyre!("{}: {e}", path.display()))
    }

    /// The licences and the files of the list at `path`, each with its own path. Downloads what
    /// the cache lacks.
    pub fn read(path: &Path, mirror: &Mirror) -> Result<Vec<(String, Vec<u8>)>> {
        let list = Self::load(path)?;
        let mut all = Vec::from_iter(licences::read(&list.licences, path, Path::new(""))?);
        for file in &list.files {
            let bytes = mirror.download(&file.url, file.size, &file.sha256)?;
            all.push((file.path.0.to_string_lossy().into(), bytes));
        }
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_of_what_hears_loads() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let path = root.join("voice/models.toml");
        let list = List::load(&path).unwrap();
        assert_eq!(list.files.len(), 4);
        assert_eq!(licences::read(&list.licences, &path, &root).unwrap().len(), 1);
    }
}
