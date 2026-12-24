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
    #[serde(rename = "file")]
    pub files: Vec<File>,
}

impl List {
    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).map_err(|e| eyre!("{}: {e}", path.display()))?;
        toml::from_str(&text).map_err(|e| eyre!("{}: {e}", path.display()))
    }

    /// The licences and the files, from the cache or downloaded, each with its path.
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
