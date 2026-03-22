//! Aipe configuration — parsed from `aipe.toml`.
//!
//! Skills can be specified by name (registry lookup) or by path to a local
//! RISC-V ELF binary (development). Path-based skills are transpiled to PVM
//! bytecode when loaded.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::schema::{self, SkillInfo};

/// Top-level aipe configuration.
#[derive(Debug, Deserialize)]
pub struct AipeConfig {
    #[serde(default)]
    pub store: StoreConfig,
    #[serde(default)]
    pub skills: HashMap<String, SkillEntry>,
}

/// Store configuration.
#[derive(Debug, Deserialize)]
pub struct StoreConfig {
    #[serde(default = "default_db_path")]
    pub path: PathBuf,
}

impl Default for StoreConfig {
    fn default() -> Self {
        Self {
            path: default_db_path(),
        }
    }
}

fn default_db_path() -> PathBuf {
    PathBuf::from("./aipex-state.db")
}

/// A skill entry — either a path to a local ELF or a version string for registry lookup.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum SkillEntry {
    /// Local path to a RISC-V ELF binary (development).
    Path(String),
    /// Structured skill definition.
    Full(SkillDef),
}

/// Structured skill definition.
#[derive(Debug, Deserialize)]
pub struct SkillDef {
    pub path: Option<String>,
    pub version: Option<String>,
}

impl SkillEntry {
    /// Returns the local path if this is a path-based skill.
    pub fn local_path(&self) -> Option<&str> {
        match self {
            SkillEntry::Path(p) => Some(p),
            SkillEntry::Full(def) => def.path.as_deref(),
        }
    }
}

/// A skill that has been loaded and transpiled, ready to execute.
pub struct LoadedSkill {
    pub name: String,
    pub pvm_blob: Vec<u8>,
    pub schema: Option<SkillInfo>,
}

/// Load and parse an `aipe.toml` file.
pub fn load(path: &Path) -> Result<AipeConfig, String> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    toml::from_str(&content)
        .map_err(|e| format!("failed to parse {}: {e}", path.display()))
}

/// Load config, read ELF binaries, and transpile path-based skills to PVM.
pub fn load_and_transpile(path: &Path) -> Result<(AipeConfig, Vec<LoadedSkill>), String> {
    let config = load(path)?;
    let mut skills = Vec::new();

    for (name, entry) in &config.skills {
        let Some(elf_path) = entry.local_path() else {
            continue;
        };

        let elf_path = Path::new(elf_path);
        if !elf_path.exists() {
            return Err(format!(
                "skill '{name}': ELF not found at {}\n  \
                 hint: build with `cargo build` in skills/{name}/",
                elf_path.display()
            ));
        }

        eprintln!("transpiling {name} from {}", elf_path.display());
        let elf_data = std::fs::read(elf_path)
            .map_err(|e| format!("skill '{name}': failed to read {}: {e}", elf_path.display()))?;

        // Extract schema before transpilation (needs the original ELF).
        let skill_schema = schema::extract_schema(&elf_data);

        let pvm_blob = crate::transpile::transpile_elf(&elf_data)
            .map_err(|e| format!("skill '{name}': transpile failed: {e}"))?;

        eprintln!("  → {} bytes PVM", pvm_blob.len());
        skills.push(LoadedSkill {
            name: name.clone(),
            pvm_blob,
            schema: skill_schema,
        });
    }

    Ok((config, skills))
}
