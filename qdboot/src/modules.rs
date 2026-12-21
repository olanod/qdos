//! The kernel modules a board loads: the ones its profile lists, each after what it
//! needs according to the package's own `modules.dep`. They are stored unpacked as
//! `lib/modules/<name>.ko`, with `lib/modules/order` naming them in load order: the
//! daemon loads exactly those, whatever a device plugged in asks for.

use crate::{
    apk::{Entry, Package},
    board::Module,
};
use flate2::read::GzDecoder;
use lzma_rust2::XzReader;
use std::{
    collections::{HashMap, HashSet},
    io::{self, Read},
    path::{Path, PathBuf},
};

/// What to pack for a file of the kernel package.
pub enum Pack<'a> {
    /// The file as the package has it.
    File,
    /// The module of this name, unpacked.
    Module(&'a str),
    Skip,
}

/// The modules of a kernel package to pack.
pub struct Selection {
    /// `lib/modules/<release>`; the paths below are relative to it.
    dir: PathBuf,
    /// Names and paths, in load order.
    modules: Vec<(String, String)>,
}

impl Selection {
    /// Selects `wanted` in `package`, or None if it has no `modules.dep`. Reads the
    /// whole package: `modules.dep` comes after the module files it describes.
    pub fn of(package: &Package, wanted: &[Module]) -> io::Result<Option<Selection>> {
        let (mut dir, mut dep) = (None, String::new());
        package.process_entries(|path, entry| {
            if let Entry::File(mut file) = entry
                && path.file_name().is_some_and(|n| n == "modules.dep")
                && let Some(parent) = path.parent().filter(|p| p.parent() == Some(Path::new("lib/modules")))
            {
                dir = Some(parent.to_path_buf());
                file.read_to_string(&mut dep)?;
            }
            Ok(())
        })?;
        dir.map(|dir| Selection::new(dir, &dep, wanted).map_err(io::Error::other))
            .transpose()
    }

    /// `wanted` and their dependencies in load order, given the text of
    /// `modules.dep`. Fails naming the wanted modules it does not have.
    fn new(dir: PathBuf, dep: &str, wanted: &[Module]) -> Result<Selection, String> {
        // A module's line lists every dependency, theirs too, but not in load order.
        let deps: HashMap<String, (&str, Vec<&str>)> = dep
            .lines()
            .filter_map(|l| l.split_once(':'))
            .map(|(m, deps)| (module_name(m), (m, deps.split_whitespace().collect())))
            .collect();
        let unknown: Vec<&str> = wanted.iter().map(|m| &**m).filter(|m| !deps.contains_key(*m)).collect();
        if !unknown.is_empty() {
            return Err(format!("not in the kernel's modules.dep: {}", unknown.join(", ")));
        }
        let mut selection = Selection { dir, modules: Vec::new() };
        let mut seen = HashSet::new();
        for module in wanted {
            selection.add(&deps, module, &mut seen);
        }
        Ok(selection)
    }

    /// Adds `module` after its dependencies, unless `seen` has it: marked before
    /// they are visited, so a cycle ends.
    fn add(&mut self, deps: &HashMap<String, (&str, Vec<&str>)>, module: &str, seen: &mut HashSet<String>) {
        let Some((path, needs)) = deps.get(module) else { return };
        if !seen.insert(module.to_string()) {
            return;
        }
        for need in needs {
            self.add(deps, &module_name(need), seen);
        }
        self.modules.push((module.to_string(), path.to_string()));
    }

    /// What to pack for the package's file at `path`: below the modules directory,
    /// only the selected modules.
    pub fn pack(&self, path: &Path) -> Pack<'_> {
        let Ok(rel) = path.strip_prefix(&self.dir) else {
            return Pack::File;
        };
        match self.modules.iter().find(|(_, p)| Path::new(p) == rel) {
            Some((name, _)) => Pack::Module(name),
            None => Pack::Skip,
        }
    }

    /// The names, in load order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.modules.iter().map(|(name, _)| name.as_str())
    }
}

/// The module file at `path`, unpacked: neither kernel can decompress a module
/// itself. Fails on a compression it does not know and on what is not ELF.
pub fn unpack(path: &Path, mut file: impl Read) -> io::Result<Vec<u8>> {
    let mut ko = Vec::new();
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    match name.rsplit_once(".ko").map(|(_, ext)| ext) {
        Some("") => file.read_to_end(&mut ko)?,
        Some(".gz") => GzDecoder::new(file).read_to_end(&mut ko)?,
        Some(".xz") => XzReader::new(file, false).read_to_end(&mut ko)?,
        _ => return Err(io::Error::other(format!("{}: not a module file qdboot can unpack", path.display()))),
    };
    if !ko.starts_with(b"\x7fELF") {
        return Err(io::Error::other(format!("{}: not an ELF file once unpacked", path.display())));
    }
    Ok(ko)
}

/// Fails unless `built`, a module built apart, has the `vermagic` of `ko`, the
/// package's module it goes in place of: the kernel release and options it is for.
pub fn same_vermagic(built: &[u8], ko: &[u8]) -> Result<(), String> {
    match (vermagic(built), vermagic(ko)) {
        (Some(ours), Some(theirs)) if ours == theirs => Ok(()),
        (ours, theirs) => {
            let show = |v: Option<&[u8]>| v.map_or("none".into(), |v| format!("{:?}", String::from_utf8_lossy(v)));
            Err(format!("its vermagic is {}, the package's module's {}", show(ours), show(theirs)))
        }
    }
}

/// The value of `vermagic=` in a module's `.modinfo`, whose entries each follow a NUL.
fn vermagic(ko: &[u8]) -> Option<&[u8]> {
    const KEY: &[u8] = b"\0vermagic=";
    let at = ko.windows(KEY.len()).position(|w| w == KEY)? + KEY.len();
    ko.get(at..)?.split(|&b| b == 0).next()
}

/// As the kernel names it: `kernel/drivers/usb/storage/usb-storage.ko.gz` is `usb_storage`.
fn module_name(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.split('.').next().unwrap_or_default().replace('-', "_")
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use lzma_rust2::{XzOptions, XzWriter};
    use std::io::Write;

    // As depmod writes it: the dependencies of a line are not in load order.
    const DEP: &str = "\
kernel/fs/btrfs/btrfs.ko.gz: kernel/crypto/xor.ko.gz kernel/lib/raid6/raid6_pq.ko.gz
kernel/crypto/xor.ko.gz:
kernel/lib/raid6/raid6_pq.ko.gz:
kernel/crypto/crc32c-cryptoapi.ko.gz:
kernel/drivers/usb/common/usb-common.ko.gz:
kernel/drivers/usb/core/usbcore.ko.gz: kernel/drivers/usb/common/usb-common.ko.gz
kernel/drivers/usb/storage/usb-storage.ko.gz: kernel/drivers/usb/core/usbcore.ko.gz kernel/drivers/usb/common/usb-common.ko.gz
kernel/drivers/usb/storage/uas.ko.gz: kernel/drivers/usb/storage/usb-storage.ko.gz kernel/drivers/usb/core/usbcore.ko.gz kernel/drivers/usb/common/usb-common.ko.gz
kernel/a.ko.gz: kernel/b.ko.gz
kernel/b.ko.gz: kernel/a.ko.gz
";

    fn select(wanted: &[&str]) -> Result<Selection, String> {
        let wanted: Vec<Module> = wanted.iter().map(|m| m.to_string().try_into().unwrap()).collect();
        Selection::new("lib/modules/6.18".into(), DEP, &wanted)
    }

    fn order(wanted: &[&str]) -> Vec<String> {
        select(wanted).unwrap().names().map(str::to_string).collect()
    }

    /// Dependencies come first, the profile's order otherwise, and a cycle ends.
    #[test]
    fn dependencies_first_profile_order_otherwise() {
        assert_eq!(
            order(&["uas", "crc32c_cryptoapi", "btrfs", "usb-storage"]),
            ["usb_common", "usbcore", "usb_storage", "uas", "crc32c_cryptoapi", "xor", "raid6_pq", "btrfs"]
        );
        assert_eq!(order(&["a"]), ["b", "a"]);
    }

    #[test]
    fn unknown_names() {
        let err = select(&["btrfs", "virtio_gpo", "usb_storag"]).err().unwrap();
        assert_eq!(err, "not in the kernel's modules.dep: virtio_gpo, usb_storag");
    }

    #[test]
    fn files_of_the_package() {
        let selection = select(&["btrfs"]).unwrap();
        let pack = |path: &str| match selection.pack(Path::new(path)) {
            Pack::File => "file".to_string(),
            Pack::Module(name) => name.to_string(),
            Pack::Skip => "skip".to_string(),
        };
        assert_eq!(pack("lib/modules/6.18/kernel/fs/btrfs/btrfs.ko.gz"), "btrfs");
        assert_eq!(pack("lib/modules/6.18/kernel/crypto/xor.ko.gz"), "xor");
        for skipped in ["modules.dep", "modules.alias", "kernel/drivers/usb/storage/uas.ko.gz", "kernel-suffix", "vmlinuz"] {
            assert_eq!(pack(&format!("lib/modules/6.18/{skipped}")), "skip", "{skipped}");
        }
        assert_eq!((pack("usr/share/kernel/virt/kernel.release"), pack("boot/vmlinuz-virt")), ("file".into(), "file".into()));
    }

    const ELF: &[u8] = b"\x7fELF\x02\x01\x01 a module";

    /// A module is unpacked from each compression a kernel package uses, and must be
    /// ELF.
    #[test]
    fn unpacks_each_compression() {
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(ELF).unwrap();
        let mut xz = XzWriter::new(Vec::new(), XzOptions::default()).unwrap();
        xz.write_all(ELF).unwrap();
        for (name, bytes) in [("a.ko", ELF), ("a.ko.gz", &gz.finish().unwrap()), ("a.ko.xz", &xz.finish().unwrap())] {
            assert_eq!(unpack(Path::new(name), bytes).unwrap(), ELF, "{name}");
        }
        for (name, bytes, expected) in [("a.ko.zst", ELF, "not a module file"), ("a.ko", b"\x7fELG", "not an ELF file")] {
            let err = unpack(Path::new(name), bytes).unwrap_err().to_string();
            assert!(err.contains(expected), "{err}");
        }
    }

    /// Every module of the locked Pi kernel, which ships them xz-compressed, unpacks
    /// to ELF. Needs the package in qdboot's cache, which `just install rpi-zero2w`
    /// fills.
    #[test]
    #[ignore = "reads the cached linux-rpi package"]
    fn unpacks_the_pi_kernel() {
        use crate::{board::Board, lock::{ALPINE, Lock, Mirror}};
        let profile = Path::new(env!("CARGO_MANIFEST_DIR")).join("../boards/rpi-zero2w.toml");
        let board = Board::load(&profile).unwrap();
        let lock = Lock::load(&profile, &board).unwrap();
        let package = Mirror::default().package(&lock, &"linux-rpi".to_string().try_into().unwrap(), ALPINE).unwrap();
        let mut count = 0;
        package
            .process_entries(|path, entry| {
                if let Entry::File(file) = entry
                    && path.to_str().is_some_and(|p| p.ends_with(".ko.xz"))
                {
                    unpack(&path, file)?;
                    count += 1;
                }
                Ok(())
            })
            .unwrap();
        println!("{count} modules unpacked");
        assert!(count > 1000, "{count}");
    }
}
