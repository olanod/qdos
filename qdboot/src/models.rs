//! A list of models, such as `voice/models.toml`: files that a program reads and that are too
//! large for the source tree and the initrd.

use crate::{
    board::{File, RelativePath},
    lock::Mirror,
};
use color_eyre::{Result, eyre::eyre};
use serde::Deserialize;
use std::{fs, path::Path};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// The licences that go with the files in an image: texts of the source tree, each by its
    /// file name.
    #[serde(default)]
    pub licences: Vec<RelativePath>,
    #[serde(default, rename = "file")]
    pub files: Vec<File>,
}

impl List {
    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).map_err(|e| eyre!("{}: {e}", path.display()))?;
        toml::from_str(&text).map_err(|e| eyre!("{}: {e}", path.display()))
    }

    /// Downloads what the cache lacks, and gives the licences and the files, each with its path.
    pub fn read(&self, mirror: &Mirror) -> Result<Vec<(String, Vec<u8>)>> {
        let mut all = vec![];
        for RelativePath(path) in &self.licences {
            let name = path.file_name().ok_or_else(|| eyre!("{}: no file name", path.display()))?;
            let text = fs::read(path).map_err(|e| eyre!("{}: {e}", path.display()))?;
            all.push((name.to_string_lossy().into(), text));
        }
        for file in &self.files {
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
        let list = List::load(&root.join("voice/models.toml")).unwrap();
        assert_eq!(list.files.len(), 4);
        assert!(list.licences.iter().all(|licence| root.join(&licence.0).is_file()));
    }
}
