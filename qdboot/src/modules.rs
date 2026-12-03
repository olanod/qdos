//! The kernel modules a board packs: the ones its profile lists, and what they need
//! according to the package's own `modules.dep`. A module left out cannot be loaded,
//! whatever a device plugged in asks for.

use crate::{
    apk::{Entry, Package},
    board::Module,
};
use std::{
    collections::HashSet,
    io::{self, Read},
    path::{Path, PathBuf},
};

/// What to pack for a file of the kernel package.
pub enum Pack<'a> {
    /// The file as the package has it.
    File,
    /// This text in its place.
    Text(&'a str),
    Skip,
}

/// The modules of a kernel package to pack.
pub struct Selection {
    /// `lib/modules/<release>`; the paths below are relative to it.
    dir: PathBuf,
    packed: HashSet<String>,
    /// `modules.dep` and `modules.alias`, filtered to the packed modules.
    dep: String,
    alias: String,
}

impl Selection {
    /// Selects `wanted` in `package`, or None if it has no `modules.dep`. Reads the
    /// whole package: `modules.dep` comes after the module files it describes.
    pub fn of(package: &Package, wanted: &[Module]) -> io::Result<Option<Selection>> {
        let (mut dir, mut dep, mut alias) = (None, String::new(), String::new());
        package.process_entries(|path, entry| {
            let Entry::File(mut file) = entry else {
                return Ok(());
            };
            let parent = path
                .parent()
                .filter(|p| p.parent() == Some(Path::new("lib/modules")));
            match (parent, path.file_name().and_then(|n| n.to_str())) {
                (Some(parent), Some("modules.dep")) => {
                    dir = Some(parent.to_path_buf());
                    file.read_to_string(&mut dep)?;
                }
                (Some(_), Some("modules.alias")) => _ = file.read_to_string(&mut alias)?,
                _ => {}
            }
            Ok(())
        })?;
        dir.map(|dir| Selection::new(dir, &dep, &alias, wanted).map_err(io::Error::other))
            .transpose()
    }

    /// `wanted` and their dependencies, given the texts of `modules.dep` and
    /// `modules.alias`. Fails naming the wanted modules `modules.dep` does not have.
    fn new(dir: PathBuf, dep: &str, alias: &str, wanted: &[Module]) -> Result<Selection, String> {
        let deps: Vec<(&str, &str)> = dep.lines().filter_map(|l| l.split_once(':')).collect();
        let find = |name: &str| deps.iter().find(|(m, _)| module_name(m) == name);
        let unknown: Vec<&str> = wanted
            .iter()
            .map(|m| &**m)
            .filter(|m| find(m).is_none())
            .collect();
        if !unknown.is_empty() {
            return Err(format!(
                "not in the kernel's modules.dep: {}",
                unknown.join(", ")
            ));
        }
        // modules.dep lists every dependency of a module, theirs included.
        let packed: HashSet<String> = wanted
            .iter()
            .filter_map(|m| find(m))
            .flat_map(|(m, deps)| deps.split_whitespace().chain([*m]))
            .map(str::to_string)
            .collect();
        let names: HashSet<String> = packed.iter().map(|m| module_name(m)).collect();
        let dep = lines(dep, |l| {
            l.split_once(':').is_some_and(|(m, _)| packed.contains(m))
        });
        let alias = lines(alias, |l| {
            let module = l.strip_prefix("alias ").and_then(|l| l.rsplit_once(' '));
            module.is_some_and(|(_, m)| names.contains(&m.replace('-', "_")))
        });
        Ok(Selection {
            dir,
            packed,
            dep,
            alias,
        })
    }

    /// What to pack for the package's file at `path`. Below the modules directory:
    /// the selected modules, the filtered `modules.dep` and `modules.alias`, none of
    /// the other `modules.*` files (the daemon reads none), and every other file.
    pub fn pack(&self, path: &Path) -> Pack<'_> {
        let Some(rel) = path.strip_prefix(&self.dir).ok().and_then(Path::to_str) else {
            return Pack::File;
        };
        match rel {
            "modules.dep" => Pack::Text(&self.dep),
            "modules.alias" => Pack::Text(&self.alias),
            _ if rel.starts_with("modules.") => Pack::Skip,
            _ if is_module(rel) && !self.packed.contains(rel) => Pack::Skip,
            _ => Pack::File,
        }
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// As the daemon reads it: `kernel/drivers/usb/storage/usb-storage.ko.gz` is `usb_storage`.
fn module_name(path: &str) -> String {
    file_name(path)
        .split('.')
        .next()
        .unwrap_or_default()
        .replace('-', "_")
}

fn is_module(path: &str) -> bool {
    file_name(path).split('.').nth(1) == Some("ko")
}

/// The lines of `text` that `keep` accepts.
fn lines(text: &str, keep: impl Fn(&str) -> bool) -> String {
    text.lines()
        .filter(|l| keep(l))
        .flat_map(|l| [l, "\n"])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEP: &str = "\
kernel/fs/btrfs/btrfs.ko.gz: kernel/crypto/xor.ko.gz kernel/lib/raid6/raid6_pq.ko.gz
kernel/crypto/xor.ko.gz:
kernel/lib/raid6/raid6_pq.ko.gz:
kernel/crypto/crc32c-cryptoapi.ko.gz:
kernel/drivers/usb/common/usb-common.ko.gz:
kernel/drivers/usb/core/usbcore.ko.gz: kernel/drivers/usb/common/usb-common.ko.gz
kernel/drivers/usb/storage/usb-storage.ko.gz: kernel/drivers/usb/core/usbcore.ko.gz kernel/drivers/usb/common/usb-common.ko.gz
kernel/drivers/usb/storage/uas.ko.gz: kernel/drivers/usb/storage/usb-storage.ko.gz kernel/drivers/usb/core/usbcore.ko.gz kernel/drivers/usb/common/usb-common.ko.gz
";
    const ALIAS: &str = "\
# Aliases extracted from modules themselves.
alias crypto-crc32c crc32c_cryptoapi
alias crc32c crc32c_cryptoapi
alias usb:v*p*d*dc*dsc*dp*ic08isc06ip50in* usb_storage
alias usb:v*p*d*dc*dsc*dp*ic08isc06ip50in* uas
alias fs-btrfs btrfs
";

    fn select(wanted: &[&str]) -> Result<Selection, String> {
        let wanted: Vec<Module> = wanted
            .iter()
            .map(|m| m.to_string().try_into().unwrap())
            .collect();
        Selection::new("lib/modules/6.18".into(), DEP, ALIAS, &wanted)
    }

    fn packed(selection: &Selection, path: &str) -> bool {
        !matches!(
            selection.pack(&Path::new("lib/modules/6.18").join(path)),
            Pack::Skip
        )
    }

    #[test]
    fn listed_modules_and_their_dependencies() {
        let selection = select(&["btrfs", "crc32c_cryptoapi", "usb-storage"]).unwrap();
        let mut files: Vec<_> = DEP
            .lines()
            .filter_map(|l| l.split_once(':'))
            .map(|(m, _)| m)
            .collect();
        files.retain(|m| packed(&selection, m));
        assert_eq!(
            files,
            [
                "kernel/fs/btrfs/btrfs.ko.gz",
                "kernel/crypto/xor.ko.gz",
                "kernel/lib/raid6/raid6_pq.ko.gz",
                "kernel/crypto/crc32c-cryptoapi.ko.gz",
                "kernel/drivers/usb/common/usb-common.ko.gz",
                "kernel/drivers/usb/core/usbcore.ko.gz",
                "kernel/drivers/usb/storage/usb-storage.ko.gz",
            ]
        );
        assert_eq!(
            selection.dep,
            DEP.lines()
                .filter(|l| !l.contains("uas"))
                .map(|l| format!("{l}\n"))
                .collect::<String>()
        );
        assert_eq!(
            selection.alias,
            "alias crypto-crc32c crc32c_cryptoapi\n\
             alias crc32c crc32c_cryptoapi\n\
             alias usb:v*p*d*dc*dsc*dp*ic08isc06ip50in* usb_storage\n\
             alias fs-btrfs btrfs\n"
        );
    }

    #[test]
    fn dependencies_are_not_listed_twice() {
        let selection = select(&["uas", "usb_storage"]).unwrap();
        assert_eq!(selection.dep.lines().count(), 4);
        assert_eq!(selection.alias.lines().count(), 2);
    }

    #[test]
    fn unknown_names() {
        let err = select(&["btrfs", "virtio_gpo", "usb_storag"])
            .err()
            .unwrap();
        assert_eq!(
            err,
            "not in the kernel's modules.dep: virtio_gpo, usb_storag"
        );
    }

    #[test]
    fn files_of_the_package() {
        let selection = select(&["btrfs"]).unwrap();
        let pack = |path: &str| match selection.pack(Path::new(path)) {
            Pack::File => "file",
            Pack::Text(_) => "text",
            Pack::Skip => "skip",
        };
        assert_eq!(pack("lib/modules/6.18/modules.dep"), "text");
        assert_eq!(pack("lib/modules/6.18/modules.alias"), "text");
        assert_eq!(pack("lib/modules/6.18/modules.order"), "skip");
        assert_eq!(pack("lib/modules/6.18/modules.dep.bin"), "skip");
        assert_eq!(
            pack("lib/modules/6.18/kernel/drivers/usb/storage/uas.ko.gz"),
            "skip"
        );
        assert_eq!(pack("lib/modules/6.18/kernel/fs/btrfs/btrfs.ko.gz"), "file");
        assert_eq!(pack("lib/modules/6.18/kernel-suffix"), "file");
        assert_eq!(pack("lib/modules/6.18/vmlinuz"), "file");
        assert_eq!(pack("usr/share/kernel/virt/kernel.release"), "file");
    }
}
