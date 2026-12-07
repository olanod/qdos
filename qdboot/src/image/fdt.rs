//! Flattened device trees, as the Devicetree Specification's chapter 5 lays them
//! out: properties removed in place.

use std::{fmt::Display, io, ops::Range};

const MAGIC: u32 = 0xd00d_feed;
/// The version read here, the first whose header has the structure block's size.
const VERSION: u32 = 17;
const BEGIN_NODE: u32 = 1;
const END_NODE: u32 = 2;
const PROP: u32 = 3;
const NOP: u32 = 4;
const END: u32 = 9;

/// Removes the properties at `paths`, each its node's full path then its name, such
/// as `/soc@3000000/sdmmc@4020000/sd-uhs-sdr50`, by overwriting its token, header and
/// value with NOP tokens: no offset, size or header field changes. A path the tree
/// lacks is an error, and the tree is then left as it was.
pub fn remove_properties(blob: &mut [u8], paths: &[String]) -> io::Result<()> {
    let found: Vec<_> = properties(blob)?.into_iter().filter(|(path, _)| paths.contains(path)).collect();
    if let Some(missing) = paths.iter().find(|&path| !found.iter().any(|(p, _)| p == path)) {
        return Err(io::Error::other(format!("the device tree has no property {missing}")));
    }
    for (_, at) in found {
        for word in blob[at].chunks_exact_mut(4) {
            word.copy_from_slice(&NOP.to_be_bytes());
        }
    }
    Ok(())
}

/// Each property's full path, and the bytes of `blob` it takes: its token, its
/// header and its value padded to 4 bytes.
fn properties(blob: &[u8]) -> io::Result<Vec<(String, Range<usize>)>> {
    // Ten big-endian u32: magic, total size, the structure block's offset, the
    // strings block's, the reserved memory map's, version, last compatible version,
    // boot CPU, the strings block's size, the structure block's.
    let header: Vec<_> = (0..10).map(|field| be32(blob, 4 * field)).collect::<Option<_>>().ok_or_else(|| malformed("shorter than its header"))?;
    if header[0] != MAGIC {
        return Err(malformed("no magic number"));
    }
    let (version, compatible) = (header[5], header[6]);
    if version < VERSION || compatible > VERSION {
        return Err(malformed(format_args!("version {version}, compatible with {compatible}; {VERSION} is read")));
    }
    let size = header[1] as usize;
    if size > blob.len() {
        return Err(malformed(format_args!("a size of {size} bytes in a file of {}", blob.len())));
    }
    let block = |offset: usize, len: usize, name: &str| {
        let start = header[offset] as usize;
        let end = start.checked_add(header[len] as usize).filter(|&end| end <= size);
        end.map(|end| start..end).ok_or_else(|| malformed(format_args!("the {name} block is past its end")))
    };
    let structure = block(2, 9, "structure")?;
    let strings = &blob[block(3, 8, "strings")?];
    if structure.start % 4 != 0 {
        return Err(malformed("the structure block is not 4-byte aligned"));
    }
    let base = structure.start;
    let structure = &blob[structure];

    // The names of the nodes the walk is in, the root's empty, so that joined with
    // `/` they are the path.
    let mut nodes = Vec::new();
    let mut found = Vec::new();
    let mut at = 0;
    loop {
        let token = be32(structure, at).ok_or_else(|| malformed("no end token"))?;
        match token {
            BEGIN_NODE => {
                let name = name(structure, at + 4).ok_or_else(|| malformed("a node name runs past its block"))?;
                if nodes.is_empty() != name.is_empty() {
                    return Err(malformed("a root node with a name, or a node without one"));
                }
                nodes.push(name);
                at = (at + 4 + name.len() + 1).next_multiple_of(4);
            }
            END_NODE => {
                nodes.pop().ok_or_else(|| malformed("a node ends that did not begin"))?;
                at += 4;
            }
            PROP => {
                let (len, name_at) = be32(structure, at + 4).zip(be32(structure, at + 8)).ok_or_else(|| malformed("a property's header runs past its block"))?;
                let end = (at + 12).checked_add(len as usize).map(|end| end.next_multiple_of(4));
                let end = end.filter(|&end| end <= structure.len()).ok_or_else(|| malformed("a property's value runs past its block"))?;
                let name = name(strings, name_at as usize).ok_or_else(|| malformed("a property's name is not in the strings block"))?;
                if nodes.is_empty() {
                    return Err(malformed("a property outside any node"));
                }
                found.push((format!("{}/{name}", nodes.join("/")), base + at..base + end));
                at = end;
            }
            NOP => at += 4,
            END if nodes.is_empty() => return Ok(found),
            END => return Err(malformed("the tree ends inside a node")),
            other => return Err(malformed(format_args!("unknown token {other:#x}"))),
        }
    }
}

/// The big-endian u32 at `at` in `bytes`.
fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// The text at `at` in `block` up to a zero byte, which must be in the block.
fn name(block: &[u8], at: usize) -> Option<&str> {
    let rest = block.get(at..)?;
    let len = rest.iter().position(|&b| b == 0)?;
    str::from_utf8(&rest[..len]).ok()
}

fn malformed(what: impl Display) -> io::Error {
    io::Error::other(format!("not a flattened device tree: {what}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A node of a tree to build: its name, its properties and its children.
    struct Node(&'static str, &'static [(&'static str, &'static [u8])], Vec<Node>);

    /// `root` as a version 17 blob, with no reserved memory.
    fn build(root: &Node) -> Vec<u8> {
        fn put(node: &Node, structure: &mut Vec<u8>, strings: &mut Vec<u8>) {
            let Node(name, properties, children) = node;
            structure.extend(BEGIN_NODE.to_be_bytes());
            structure.extend(name.bytes().chain([0]));
            structure.resize(structure.len().next_multiple_of(4), 0);
            for (name, value) in *properties {
                structure.extend(PROP.to_be_bytes());
                structure.extend((value.len() as u32).to_be_bytes());
                structure.extend((strings.len() as u32).to_be_bytes());
                structure.extend(*value);
                structure.resize(structure.len().next_multiple_of(4), 0);
                strings.extend(name.bytes().chain([0]));
            }
            for child in children {
                put(child, structure, strings);
            }
            structure.extend(END_NODE.to_be_bytes());
        }
        let (mut structure, mut strings) = (Vec::new(), Vec::new());
        put(root, &mut structure, &mut strings);
        structure.extend(END.to_be_bytes());
        // The header, then an empty reserved-memory map.
        let reserved = 40;
        let at = reserved + 16;
        let header = [
            MAGIC,
            (at + structure.len() + strings.len()) as u32,
            at as u32,
            (at + structure.len()) as u32,
            reserved as u32,
            VERSION,
            16,
            0,
            strings.len() as u32,
            structure.len() as u32,
        ];
        let mut blob: Vec<u8> = header.iter().flat_map(|field| field.to_be_bytes()).collect();
        blob.extend([0; 16]);
        blob.extend(structure);
        blob.extend(strings);
        blob
    }

    fn tree() -> Node {
        Node("", &[("compatible", b"test\0")], vec![
            Node("soc@1000", &[("ranges", b"")], vec![
                // A value of 5 bytes, padded to 8.
                Node("mmc@2000", &[("cap", b""), ("odd", b"12345"), ("uhs", b""), ("bus-width", &[0, 0, 0, 4])], vec![]),
                Node("mmc@3000", &[("odd", b"12345"), ("uhs", b"")], vec![]),
            ]),
            Node("mmc@2000", &[("uhs", b"")], vec![]),
        ])
    }

    fn paths(remove: &[&str]) -> Vec<String> {
        remove.iter().map(|path| path.to_string()).collect()
    }

    fn names(blob: &[u8]) -> Vec<String> {
        properties(blob).unwrap().into_iter().map(|(path, _)| path).collect()
    }

    #[test]
    fn lists_every_property_by_its_path() {
        let all = [
            "/compatible",
            "/soc@1000/ranges",
            "/soc@1000/mmc@2000/cap",
            "/soc@1000/mmc@2000/odd",
            "/soc@1000/mmc@2000/uhs",
            "/soc@1000/mmc@2000/bus-width",
            "/soc@1000/mmc@3000/odd",
            "/soc@1000/mmc@3000/uhs",
            "/mmc@2000/uhs",
        ];
        assert_eq!(names(&build(&tree())), all);
    }

    /// The properties named are NOP tokens, from their token to the end of their
    /// padded value, and nothing else changes: not the size, nor any other byte.
    #[test]
    fn removes_the_properties_named_and_nothing_else() {
        let original = build(&tree());
        let mut blob = original.clone();
        let remove = paths(&["/soc@1000/mmc@2000/odd", "/soc@1000/mmc@2000/uhs"]);
        remove_properties(&mut blob, &remove).unwrap();

        assert_eq!(blob.len(), original.len());
        let kept = names(&blob);
        assert_eq!(names(&original).into_iter().filter(|path| !remove.contains(path)).collect::<Vec<_>>(), kept);
        let removed: Vec<_> = properties(&original).unwrap().into_iter().filter(|(path, _)| remove.contains(path)).collect();
        // A token, the length and the name's offset, and 5 bytes padded to 8; then 12.
        assert_eq!(removed.iter().map(|(_, at)| at.len()).collect::<Vec<_>>(), [20, 12]);
        let mut expected = original.clone();
        for (_, at) in removed {
            let nops = NOP.to_be_bytes().repeat(at.len() / 4);
            expected[at].copy_from_slice(&nops);
        }
        assert!(blob == expected, "bytes other than the removed properties' changed");
        // What follows a removed property still reads: the next property's value.
        let width = properties(&blob).unwrap().into_iter().find(|(path, _)| path.ends_with("/bus-width")).unwrap().1;
        assert_eq!(blob[width.end - 4..width.end], [0, 0, 0, 4]);
    }

    /// A path the tree lacks fails, whether its node or only its property is
    /// missing, and leaves the tree as it was, even when other paths were found.
    #[test]
    fn a_path_the_tree_lacks_fails_and_changes_nothing() {
        let original = build(&tree());
        for missing in ["/soc@1000/mmc@2000/sd-uhs-sdr50", "/soc@1000/mmc@4000/uhs", "/soc/mmc@2000/uhs", "/mmc@2000/odd", "soc@1000/mmc@2000/uhs", "/soc@1000/mmc@2000"] {
            let mut blob = original.clone();
            let err = remove_properties(&mut blob, &paths(&["/soc@1000/mmc@2000/uhs", missing])).unwrap_err().to_string();
            assert_eq!(err, format!("the device tree has no property {missing}"));
            assert!(blob == original, "{missing}: the tree changed");
        }
    }

    /// Each malformed blob is refused with its reason, untouched.
    #[test]
    fn a_malformed_tree_is_refused() {
        let good = build(&tree());
        let set = |at: usize, value: u32| {
            let mut blob = good.clone();
            blob[at..at + 4].copy_from_slice(&value.to_be_bytes());
            blob
        };
        let structure = be32(&good, 8).unwrap() as usize;
        let struct_size = be32(&good, 36).unwrap() as usize;
        let truncated = format!("a size of {} bytes in a file of {}", good.len(), good.len() - 1);
        let cases = [
            (good[..39].to_vec(), "shorter than its header"),
            (set(0, 0xedfe0dd0), "no magic number"),
            (set(20, 16), "version 16, compatible with 16"),
            (set(24, 18), "version 17, compatible with 18"),
            (good[..good.len() - 1].to_vec(), truncated.as_str()),
            (set(4, structure as u32 + 4), "the structure block is past its end"),
            (set(36, u32::MAX), "the structure block is past its end"),
            (set(32, 1 << 20), "the strings block is past its end"),
            (set(8, structure as u32 + 2), "not 4-byte aligned"),
            (set(36, struct_size as u32 - 4), "no end token"),
            // The root's name, padded, then its first property: token, length, name.
            (set(structure + 4, 0x50000000), "a root node with a name"),
            (set(structure + 8, 7), "unknown token 0x7"),
            (set(structure + 12, 1 << 20), "a property's value runs past its block"),
            (set(structure + 16, 1 << 20), "a property's name is not in the strings block"),
            (set(structure, END_NODE), "a node ends that did not begin"),
            (set(structure, PROP), "a property outside any node"),
            (set(structure + struct_size - 8, NOP), "the tree ends inside a node"),
        ];
        for (blob, expected) in cases {
            let mut copy = blob.clone();
            let err = remove_properties(&mut copy, &paths(&["/compatible"])).unwrap_err().to_string();
            assert!(err.starts_with("not a flattened device tree: ") && err.contains(expected), "{expected}: {err}");
            assert!(copy == blob);
        }
    }

    /// The A7Z's device tree, from the locked kernel package, loses the properties its
    /// profile names and nothing else. Needs the package in qdboot's cache, which
    /// `just install a7z` fills.
    #[test]
    #[ignore = "reads the cached A7Z kernel package"]
    fn the_a7z_tree_loses_its_uhs_modes() {
        use crate::{
            apk::Entry,
            lock::{DEBIAN, Lock, Mirror},
            board::Board,
        };
        use std::{io::Read, path::Path};
        let profile = Path::new(env!("CARGO_MANIFEST_DIR")).join("../boards/a7z.toml");
        let board = Board::load(&profile).unwrap();
        let lock = Lock::load(&profile, &board).unwrap();
        let boot = board.boot.as_ref().unwrap();
        let dtb = &boot.dtb.as_ref().unwrap().0;
        let kernel = board.debian.as_ref().unwrap().packages.iter().find(|p| p.starts_with("linux-image-")).unwrap();
        let mut original = Vec::new();
        Mirror::default()
            .package(&lock, kernel, DEBIAN)
            .unwrap()
            .process_entries(|path, entry| match entry {
                Entry::File(mut file) if path == *dtb => file.read_to_end(&mut original).map(drop),
                _ => Ok(()),
            })
            .unwrap();
        let mut blob = original.clone();
        remove_properties(&mut blob, &boot.dtb_remove).unwrap();

        assert_eq!(boot.dtb_remove.len(), 3);
        assert_eq!(blob.len(), original.len());
        let before = properties(&original).unwrap();
        let removed: Vec<_> = before.iter().filter(|(path, _)| boot.dtb_remove.contains(path)).collect();
        assert_eq!(removed.len(), 3);
        let kept: Vec<_> = before.iter().map(|(path, _)| path.clone()).filter(|path| !boot.dtb_remove.contains(path)).collect();
        assert_eq!(names(&blob), kept);
        assert!(kept.contains(&"/soc@3000000/sdmmc@4020000/cap-sd-highspeed".to_string()));
        let changed: Vec<_> = (0..blob.len()).filter(|&at| blob[at] != original[at]).collect();
        let nops = |(_, at): &&(String, Range<usize>)| blob[at.clone()].chunks(4).all(|word| word == NOP.to_be_bytes());
        assert!(removed.iter().all(nops), "a removed property is not all NOP tokens");
        assert!(changed.iter().all(|at| removed.iter().any(|(_, range)| range.contains(at))), "a byte outside them changed");
        println!("{} properties, {} removed, {} bytes changed", before.len(), removed.len(), changed.len());
    }

    /// No byte of a tree, whatever its value, makes the walk panic or loop.
    #[test]
    fn any_byte_changed_is_survived() {
        let good = build(&tree());
        for at in 0..good.len() {
            for value in [0, 1, 2, 3, 4, 9, 0x7f, 0xff] {
                let mut blob = good.clone();
                blob[at] = value;
                let _ = remove_properties(&mut blob, &paths(&["/soc@1000/mmc@3000/odd"]));
            }
        }
    }
}
