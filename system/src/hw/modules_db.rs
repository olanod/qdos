use core::iter;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use tokio::fs;
use tracing::warn;

const PREFIXES: &[&str] = &[
    "pci:",
    "usb:",
    "virtio:",
    "of:",
    "acpi",
    "platform:",
    "scsi:",
    "mdio:",
    "vmbus:",
    "hid:",
    "input:",
    "amba:",
    "auxiliary:",
    "cpu:",
    "rpmsg:",
];

type Patterns = [Vec<(String, String)>; 16];

pub struct ModulesDb {
    base_path: PathBuf,
    // Index corresponds to PREFIXES array, last element is "other"
    modalias: Patterns,
    moddep: HashMap<PathBuf, Vec<PathBuf>>,
}

impl ModulesDb {
    /// The modules under `base_path`, none if `modules.alias` or `modules.dep` is
    /// missing: a kernel may have every driver built in.
    pub async fn new(base_path: PathBuf) -> Self {
        let read = async |name| fs::read_to_string(base_path.join(name)).await;
        let (alias, dep) = match (read("modules.alias").await, read("modules.dep").await) {
            (Ok(alias), Ok(dep)) => (alias, dep),
            (Err(e), _) | (_, Err(e)) => {
                warn!("No modules in {}: {e}", base_path.display());
                Default::default()
            }
        };
        Self::parse(base_path, &alias, &dep)
    }

    fn parse(base_path: PathBuf, modalias: &str, dep: &str) -> Self {
        // A line without `:` is skipped.
        let direct: HashMap<PathBuf, Vec<PathBuf>> = dep
            .lines()
            .filter_map(|l| l.split_once(':'))
            .map(|(m, deps)| (PathBuf::from(m), deps.split_whitespace().map(PathBuf::from).collect()))
            .collect();
        let moddep = direct
            .keys()
            .map(|m| {
                let mut ordered = Vec::new();
                Self::collect_deps(&direct, m, &mut ordered, &mut HashSet::new());
                (m.clone(), ordered)
            })
            .collect();

        let modalias = Self::parse_modalias(modalias);
        ModulesDb {
            base_path,
            modalias,
            moddep,
        }
    }

    pub fn find_modules(&self, modalias: &str) -> HashSet<String> {
        let idx = PREFIXES
            .iter()
            .enumerate()
            .find(|(_, prefix)| modalias.starts_with(*prefix))
            .map(|(idx, _)| idx)
            .unwrap_or(15);

        self.modalias[idx]
            .iter()
            .filter(|&(pattern, _)| modalias_matches(modalias, pattern))
            .map(|(_, module)| module.clone())
            .collect()
    }

    pub fn find_all_modules<'a>(
        &self,
        modalias_list: impl IntoIterator<Item = &'a str>,
    ) -> HashSet<String> {
        modalias_list
            .into_iter()
            .flat_map(|modalias| {
                let modules = self.find_modules(modalias);
                if modules.is_empty() {
                    tracing::trace!("No module found for modalias: {}", modalias);
                }
                modules
            })
            .collect()
    }

    /// The files to load for `modules`, each after its dependencies, leaving out
    /// the `blocked` modules (as dependencies too) and the files in `tried`. The
    /// files returned are added to `tried`, so a module that fails to load is not
    /// tried again.
    pub fn files_to_load(
        &self,
        modules: impl IntoIterator<Item = String>,
        blocked: &[&str],
        tried: &mut HashSet<PathBuf>,
    ) -> Vec<PathBuf> {
        modules
            .into_iter()
            .flat_map(|module| {
                let files = self.resolve(&module);
                if files.is_none() {
                    warn!("Module not found: {module}");
                }
                files.into_iter().flatten()
            })
            .filter(|file| !blocked.contains(&module_name(file).as_str()))
            .filter(|file| tried.insert(file.clone()))
            .collect()
    }

    /// The files of `module`'s dependencies, then its own.
    fn resolve(&self, module: &str) -> Option<impl Iterator<Item = PathBuf> + use<'_>> {
        let module = module.replace('-', "_");
        let (m, deps) = self.moddep.iter().find(|(m, _)| module_name(m) == module)?;
        Some(
            deps.iter()
                .chain(iter::once(m))
                .map(|m| self.base_path.join(m)),
        )
    }

    fn collect_deps(
        moddep: &HashMap<PathBuf, Vec<PathBuf>>,
        module: &PathBuf,
        ordered: &mut Vec<PathBuf>,
        visited: &mut HashSet<PathBuf>,
    ) {
        if let Some(deps) = moddep.get(module) {
            for dep in deps {
                if visited.insert(dep.clone()) {
                    Self::collect_deps(moddep, dep, ordered, visited);
                    ordered.push(dep.clone());
                }
            }
        }
    }

    fn parse_modalias(content: &str) -> Patterns {
        let mut patterns: Patterns = Default::default();
        content
            .lines()
            .filter_map(|line| line.strip_prefix("alias "))
            .filter_map(|rest| rest.split_once(' '))
            .map(|(pattern, module)| (pattern.trim().to_string(), module.trim().to_string()))
            .for_each(|entry| {
                let idx = PREFIXES
                    .iter()
                    .enumerate()
                    .find(|(_, prefix)| entry.0.starts_with(*prefix))
                    .map(|(idx, _)| idx)
                    .unwrap_or(15); // 15 is "other"
                patterns[idx].push(entry);
            });
        patterns
    }
}

/// The module name of a file: `kernel/drivers/usb/storage/usb-storage.ko.gz` is `usb_storage`.
pub fn module_name(file: &Path) -> String {
    let name = file.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    name.split('.').next().unwrap_or_default().replace('-', "_")
}

fn modalias_matches(modalias: &str, pattern: &str) -> bool {
    if !pattern.contains(['*', '?']) {
        return modalias == pattern;
    }

    let (mut m, mut p) = (modalias, pattern);
    let mut star = None;

    loop {
        match (m.chars().next(), p.chars().next()) {
            (Some(mc), Some('?')) => {
                m = &m[mc.len_utf8()..];
                p = &p[1..];
            }
            (_, Some('*')) => {
                p = &p[1..];
                while p.starts_with('*') {
                    p = &p[1..];
                }
                star = Some((m, p));
            }
            (Some(mc), Some(pc)) if mc == pc => {
                m = &m[mc.len_utf8()..];
                p = &p[pc.len_utf8()..];
            }
            (None, None) => return true,
            (None, Some(_)) => return p.bytes().all(|c| c == b'*'),
            _ => match star {
                Some((m_star, p_star)) => {
                    if let Some(mc) = m_star.chars().next() {
                        m = &m_star[mc.len_utf8()..];
                        p = p_star;
                        star = Some((m, p_star));
                    } else {
                        return false;
                    }
                }
                None => return false,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALIAS: &str = "\
alias usb:v*p*d*dc*dsc*dp*ic08isc06ip50in* usb_storage
alias usb:v*p*d*dc*dsc*dp*ic08isc06ip62in* uas
alias scsi:t-0x00* sd_mod
alias acpi*:PNP0C0C:* button
alias acpi*:PNP0C0C:* tiny_power_button
";
    const DEP: &str = "\
kernel/drivers/usb/common/usb-common.ko.gz:
kernel/drivers/usb/core/usbcore.ko.gz: kernel/drivers/usb/common/usb-common.ko.gz
kernel/drivers/usb/storage/usb-storage.ko.gz: kernel/drivers/usb/core/usbcore.ko.gz kernel/drivers/usb/common/usb-common.ko.gz
kernel/drivers/usb/storage/uas.ko.gz: kernel/drivers/usb/storage/usb-storage.ko.gz kernel/drivers/usb/core/usbcore.ko.gz kernel/drivers/usb/common/usb-common.ko.gz
kernel/drivers/scsi/sd_mod.ko.gz:
kernel/drivers/acpi/button.ko.gz:
kernel/drivers/acpi/tiny-power-button.ko.gz:
kernel/drivers/acpi/needs-tiny.ko.gz: kernel/drivers/acpi/tiny-power-button.ko.gz
kernel/net/packet/af_packet.ko.gz:
kernel/net/packet/af_packet_diag.ko.gz: kernel/net/packet/af_packet.ko.gz
";
    const STICK: &str = "usb:v46F4p0001d0000dc00dsc00dp00ic08isc06ip50in00";

    fn db() -> ModulesDb {
        ModulesDb::parse(PathBuf::from("/lib/modules/test"), ALIAS, DEP)
    }

    /// The module names of the files to load for `modalias`.
    fn to_load(db: &ModulesDb, modalias: &str, tried: &mut HashSet<PathBuf>) -> Vec<String> {
        let files = db.files_to_load(db.find_modules(modalias), &["tiny_power_button"], tried);
        files.iter().map(|file| module_name(file)).collect()
    }

    #[test]
    fn dependencies_first() {
        let names = to_load(&db(), STICK, &mut HashSet::new());
        assert_eq!(names, ["usb_common", "usbcore", "usb_storage"]);
    }

    #[test]
    fn tried_files_are_not_tried_again() {
        let db = db();
        let mut tried = HashSet::new();
        to_load(&db, STICK, &mut tried);
        assert!(to_load(&db, STICK, &mut tried).is_empty());
        assert_eq!(to_load(&db, "scsi:t-0x00", &mut tried), ["sd_mod"]);
    }

    #[test]
    fn shared_dependencies_once() {
        let db = db();
        let mut tried = HashSet::new();
        to_load(&db, STICK, &mut tried);
        let uas = STICK.replace("ip50", "ip62");
        assert_eq!(to_load(&db, &uas, &mut tried), ["uas"]);
    }

    #[test]
    fn blocked_modules_left_out() {
        assert_eq!(to_load(&db(), "acpi:PNP0C0C:", &mut HashSet::new()), ["button"]);
    }

    #[test]
    fn blocked_dependencies_left_out() {
        let files = db().files_to_load(["needs_tiny".into()], &["tiny_power_button"], &mut HashSet::new());
        assert_eq!(files.iter().map(|file| module_name(file)).collect::<Vec<_>>(), ["needs_tiny"]);
    }

    #[test]
    fn alias_patterns() {
        assert!(modalias_matches("acpi:PNP0C0C:", "acpi*:PNP0C0C:*"));
        assert!(modalias_matches("usb:v1p2", "usb:v*p*"));
        assert!(!modalias_matches("usb:v1p2", "usb:v*p*d"));
        // An alias cut short matches nothing that goes on.
        assert!(!modalias_matches("usb:v1", "usb:v1p*"));
        assert!(!modalias_matches("usb:v1", "usb:v1?"));
    }

    #[test]
    fn names_match_whole_files() {
        let files = db().files_to_load(["af_packet".into()], &[], &mut HashSet::new());
        assert_eq!(files, [PathBuf::from("/lib/modules/test/kernel/net/packet/af_packet.ko.gz")]);
    }

    #[test]
    fn a_line_without_colon_is_skipped() {
        let db = ModulesDb::parse(PathBuf::from("/m"), "", "garbage\nkernel/a.ko.gz:\n");
        let files = db.files_to_load(["a".into()], &[], &mut HashSet::new());
        assert_eq!(files, [PathBuf::from("/m/kernel/a.ko.gz")]);
    }

    #[tokio::test]
    async fn missing_files_mean_no_modules() {
        let db = ModulesDb::new(PathBuf::from("/nonexistent/lib/modules")).await;
        assert!(db.find_modules(STICK).is_empty());
        assert!(db.files_to_load(["af_packet".into()], &[], &mut HashSet::new()).is_empty());
    }

    #[test]
    fn unknown_module_loads_nothing() {
        assert!(db().files_to_load(["nope".into()], &[], &mut HashSet::new()).is_empty());
    }
}
