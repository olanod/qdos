//! The kernel modules a board loads: the ones its profile lists, each after what it
//! needs according to the package's own `modules.dep`, or, of an extra one that the package
//! hasn't, according to the module itself. They are stored unpacked and without their debug
//! information as `lib/modules/<name>.ko`, with `lib/modules/order` naming them in load
//! order: the daemon loads exactly those, whatever a device plugged in asks for.

use crate::{
    apk::{Entry, Package},
    board::Module,
};
use flate2::read::GzDecoder;
use lzma_rust2::XzReader;
use object::{
    LittleEndian,
    elf::{FileHeader64, SHT_NULL, SectionHeader64},
    pod::bytes_of,
    read::elf::{FileHeader, SectionHeader},
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet},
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

/// What each module needs, by name, and its path in the package, if that has it.
type Deps<'a> = HashMap<String, (Option<&'a str>, Vec<String>)>;

/// The modules to pack of a kernel package, and with it.
pub struct Selection {
    /// `lib/modules/<release>`; the paths below are relative to it.
    dir: PathBuf,
    /// Names, and paths but of the extra ones, in load order.
    modules: Vec<(String, Option<String>)>,
}

impl Selection {
    /// Selects `wanted` in `package` and among `extra`, or None if the package has no
    /// `modules.dep`. Reads the whole package: `modules.dep` comes after the module files it
    /// describes.
    pub fn of(package: &Package, wanted: &[Module], extra: &BTreeMap<&str, Vec<u8>>) -> io::Result<Option<Selection>> {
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
        dir.map(|dir| Selection::new(dir, &dep, wanted, extra).map_err(io::Error::other))
            .transpose()
    }

    /// `wanted` and their dependencies in load order, given the text of `modules.dep` and
    /// the contents of the `extra` modules by name. Fails naming a wanted module or a
    /// dependency that neither has, and an extra module that `modules.dep` has too.
    fn new(dir: PathBuf, dep: &str, wanted: &[Module], extra: &BTreeMap<&str, Vec<u8>>) -> Result<Selection, String> {
        // A module's line lists every dependency, theirs too, but not in load order.
        let mut deps: Deps = dep
            .lines()
            .filter_map(|l| l.split_once(':'))
            .map(|(m, deps)| (module_name(m), (Some(m), deps.split_whitespace().map(module_name).collect())))
            .collect();
        for (&name, ko) in extra {
            let needs = depends(ko).ok_or_else(|| format!("{name} has no `depends=`: it is not a module as the kernel's build makes one"))?;
            if deps.insert(name.to_string(), (None, needs)).is_some() {
                return Err(format!("the kernel's modules.dep has {name}: it is no `extra_module` but a `module_file`"));
            }
        }
        for name in extra.keys() {
            if let Some(need) = deps[*name].1.iter().find(|need| !deps.contains_key(*need)) {
                return Err(format!("{name} needs {need}, which is not in the kernel's modules.dep"));
            }
        }
        let unknown: Vec<&str> = wanted.iter().map(|m| &**m).filter(|m| !deps.contains_key(*m)).collect();
        if !unknown.is_empty() {
            return Err(format!("not in the kernel's modules.dep, nor an `extra_module`: {}", unknown.join(", ")));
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
    fn add(&mut self, deps: &Deps, module: &str, seen: &mut HashSet<String>) {
        let Some((path, needs)) = deps.get(module) else { return };
        if !seen.insert(module.to_string()) {
            return;
        }
        for need in needs {
            self.add(deps, need, seen);
        }
        self.modules.push((module.to_string(), path.map(str::to_string)));
    }

    /// What to pack for the package's file at `path`: below the modules directory,
    /// only the selected modules.
    pub fn pack(&self, path: &Path) -> Pack<'_> {
        let Ok(rel) = path.strip_prefix(&self.dir) else {
            return Pack::File;
        };
        match self.modules.iter().find(|(_, p)| p.as_ref().is_some_and(|p| Path::new(p) == rel)) {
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

/// The module `ko` without its debug information, which nothing on the device reads. A
/// section with it, or with relocations for it, becomes an unused one, which the kernel
/// skips: so every other keeps its number, by which symbols and sections name each other.
/// A module that has none stays as it is, with the signature that may follow its sections. One
/// that has some loses its signature, which would no longer fit.
pub fn without_debug(ko: &[u8]) -> object::Result<Cow<'_, [u8]>> {
    let endian = LittleEndian;
    let mut header = *FileHeader64::parse(ko)?;
    let sections = header.sections(endian, ko)?;
    let mut out = bytes_of(&header).to_vec();
    let mut table = Vec::new();
    let mut found = false;
    for section in sections.iter() {
        let name = sections.section_name(endian, section)?;
        let debug = name.strip_prefix(b".rela").unwrap_or(name).starts_with(b".debug_");
        found |= debug;
        if debug || section.sh_type(endian) == SHT_NULL {
            table.extend([0; size_of::<SectionHeader64<LittleEndian>>()]);
            continue;
        }
        let mut section = *section;
        let data = section.data(endian, ko)?;
        let align = section.sh_addralign(endian).max(1) as usize;
        out.resize(out.len().next_multiple_of(align), 0);
        section.sh_offset.set(endian, out.len() as u64);
        out.extend(data);
        table.extend(bytes_of(&section));
    }
    if !found {
        return Ok(ko.into());
    }
    out.resize(out.len().next_multiple_of(8), 0);
    header.e_shoff.set(endian, out.len() as u64);
    out[..size_of_val(&header)].copy_from_slice(bytes_of(&header));
    out.extend(table);
    Ok(out.into())
}

/// Fails unless `built`, a module built apart, has the `vermagic` of `ko`, a module of the
/// package: the kernel release and options it is for.
pub fn same_vermagic(built: &[u8], ko: &[u8]) -> Result<(), String> {
    match (vermagic(built), vermagic(ko)) {
        (Some(ours), Some(theirs)) if ours == theirs => Ok(()),
        (ours, theirs) => {
            let show = |v: Option<&[u8]>| v.map_or("none".into(), |v| format!("{:?}", String::from_utf8_lossy(v)));
            Err(format!("its vermagic is {}, that of the package's modules {}", show(ours), show(theirs)))
        }
    }
}

/// Fails unless `kernel`, uncompressed, loads modules with the `vermagic` of `ko`: it holds the
/// one it compares theirs with.
pub fn loaded_by(kernel: &[u8], ko: &[u8]) -> Result<(), String> {
    let wanted = vermagic(ko).filter(|v| !v.is_empty()).ok_or("the package's modules have no vermagic")?;
    match kernel.windows(wanted.len()).any(|w| w == wanted) {
        true => Ok(()),
        false => Err(format!("it hasn't the vermagic of the package's modules, {:?}", String::from_utf8_lossy(wanted))),
    }
}

fn vermagic(ko: &[u8]) -> Option<&[u8]> {
    modinfo(ko, b"\0vermagic=")
}

/// The modules that the module `ko` needs. The kernel's build writes the entry into every
/// module, empty if there are none, from the symbols that its `Module.symvers` has.
fn depends(ko: &[u8]) -> Option<Vec<String>> {
    let names = modinfo(ko, b"\0depends=")?.split(|&b| b == b',').filter(|name| !name.is_empty());
    Some(names.map(|name| module_name(&String::from_utf8_lossy(name))).collect())
}

/// The value after `key` in a module's `.modinfo`, whose entries each follow a NUL.
fn modinfo<'a>(ko: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    let at = ko.windows(key.len()).position(|w| w == key)? + key.len();
    ko.get(at..)?.split(|&b| b == 0).next()
}

/// As the kernel names it: `kernel/drivers/usb/storage/usb-storage.ko.gz` is `usb_storage`.
fn module_name(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.split('.').next().unwrap_or_default().replace('-', "_")
}

#[cfg(test)]
pub mod testing {
    use object::{
        LittleEndian,
        elf::{ELFMAG, FileHeader64, SHT_PROGBITS, SectionHeader64},
        pod::from_bytes_mut,
    };

    /// A module of these sections, each with its name and contents, and of one with the
    /// names. Each is linked to the one after it.
    pub fn module(sections: &[(&str, &[u8])]) -> Vec<u8> {
        let names: String = ["", ".shstrtab"].into_iter().chain(sections.iter().map(|s| s.0)).flat_map(|name| [name, "\0"]).collect();
        let (mut out, mut table, mut name_at) = (vec![0; 64], vec![0; 64], 1);
        for (n, (name, data)) in (1..).zip([&[(".shstrtab", names.as_bytes())], sections].concat()) {
            let mut raw = [0; 64];
            let (section, _) = from_bytes_mut::<SectionHeader64<LittleEndian>>(&mut raw).unwrap();
            section.sh_name.set(LittleEndian, name_at);
            section.sh_type.set(LittleEndian, SHT_PROGBITS);
            section.sh_offset.set(LittleEndian, out.len() as u64);
            section.sh_size.set(LittleEndian, data.len() as u64);
            section.sh_link.set(LittleEndian, n + 1);
            section.sh_addralign.set(LittleEndian, 8);
            table.extend(raw);
            out.extend(data);
            out.resize(out.len().next_multiple_of(8), 0);
            name_at += name.len() as u32 + 1;
        }
        let at = out.len() as u64;
        let (header, _) = from_bytes_mut::<FileHeader64<LittleEndian>>(&mut out).unwrap();
        (header.e_ident.magic, header.e_ident.class, header.e_ident.data, header.e_ident.version) = (ELFMAG, 2, 1, 1);
        header.e_shoff.set(LittleEndian, at);
        header.e_shentsize.set(LittleEndian, 64);
        header.e_shnum.set(LittleEndian, sections.len() as u16 + 2);
        header.e_shstrndx.set(LittleEndian, 1);
        [out, table].concat()
    }
}

#[cfg(test)]
mod tests {
    use super::{testing::module, *};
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
        select_with(wanted, &[])
    }

    fn select_with(wanted: &[&str], extra: &[(&'static str, &str)]) -> Result<Selection, String> {
        let extra = extra.iter().map(|(name, ko)| (*name, ko.as_bytes().to_vec())).collect();
        let wanted: Vec<Module> = wanted.iter().map(|m| m.to_string().try_into().unwrap()).collect();
        Selection::new("lib/modules/6.18".into(), DEP, &wanted, &extra)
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

    /// An extra module comes after what it names itself, another extra one or the package's.
    /// It is refused if the package has it, if nobody has what it needs, and if it does not
    /// say what that is.
    #[test]
    fn extra_modules() {
        let wlan = ("wlan", "\0license=GPL\0depends=wlan-fw,usbcore\0");
        let selection = select_with(&["wlan", "wlan_fw"], &[wlan, ("wlan_fw", "\0depends=\0")]).unwrap();
        assert_eq!(Vec::from_iter(selection.names()), ["wlan_fw", "usb_common", "usbcore", "wlan"]);
        for (extra, expected) in [
            (wlan, "wlan needs wlan_fw, which is not in the kernel's modules.dep"),
            (("btrfs", "\0depends=\0"), "the kernel's modules.dep has btrfs: it is no `extra_module` but a `module_file`"),
            (("wlan", "\0license=GPL\0"), "wlan has no `depends=`: it is not a module as the kernel's build makes one"),
        ] {
            assert_eq!(select_with(&["btrfs"], &[extra]).err().unwrap(), expected);
        }
    }

    #[test]
    fn unknown_names() {
        let err = select(&["btrfs", "virtio_gpo", "usb_storag"]).err().unwrap();
        assert_eq!(err, "not in the kernel's modules.dep, nor an `extra_module`: virtio_gpo, usb_storag");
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

    /// The name, contents and link of each section, by number.
    fn sections(ko: &[u8]) -> Vec<(&str, &[u8], u32)> {
        let header = FileHeader64::<LittleEndian>::parse(ko).unwrap();
        let table = header.sections(LittleEndian, ko).unwrap();
        let section = |s: &SectionHeader64<_>| {
            let name = str::from_utf8(table.section_name(LittleEndian, s).unwrap()).unwrap();
            (name, s.data(LittleEndian, ko).unwrap(), s.sh_link(LittleEndian))
        };
        table.iter().map(section).collect()
    }

    /// Only the debug sections go, and the others keep their numbers; a module without any
    /// stays as it is, signature and all.
    #[test]
    fn drops_the_debug_information() {
        let ko = module(&[
            (".debug_info", b"types"),
            (".text", b"code"),
            (".rela.debug_info", b"moves"),
            (".rela.text", b"calls"),
        ]);
        let mut expected = sections(&ko);
        (expected[2], expected[4]) = (expected[0], expected[0]);
        assert_eq!(expected[3], (".text", &b"code"[..], 4));
        let small = without_debug(&ko).unwrap();
        assert_eq!(sections(&small), expected);
        assert!(small.len() < ko.len());

        let mut signed = module(&[(".text", b"code"), (".BTF", b"types")]);
        signed.extend(b"~Module signature appended~\n");
        assert_eq!(without_debug(&signed).unwrap(), signed);
        assert!(without_debug(ELF).is_err());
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
