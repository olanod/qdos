//! Disk image builder: a GPT image laid out as in `docs/how-it-works.md`, "The image".
//!
//! | # | name | content |
//! |---|---|---|
//! | 1 | `boot` | FAT32 holding `boot.scr`, and `uboot.env` on a board with one |
//! | 2, 3 | `state1`, `state2` | the two copies of the boot state |
//! | 4, 5 | `slot-a`, `slot-b` | FAT32 holding `Image`, `initrd`, `cmdline` and maybe `dtb` |
//! | 6 | `data` | btrfs labelled `qdos`, empty: the root, which `qd.root` names by partition UUID |
//! | 7 | `models` | FAT32 holding the models of a distro that has some |
//!
//! The output is a single `.img` file that can be flashed to an SD card or booted in
//! QEMU. No external tools needed.

mod fat32;
pub mod gpt;
pub mod kernel;
pub mod uboot_env;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufWriter, Cursor, Seek, SeekFrom, Write};
use std::path::Path;

use bootstate::{Copies, Position, env};
use fat32::Fat32Writer;
use gpt::{BASIC_DATA, BOOT_STATE, LINUX, Partition};

pub const SECTOR: u64 = 512;
const MIB: u64 = 1 << 20;
/// The protective MBR, the GPT header and its entries take the first 34 sectors.
pub const TABLE_END: u64 = 34 * SECTOR;
/// Of an image without models. With them it is larger by the partition they are in, and all else
/// lies where it does without: a card can get them and keep its `data`.
pub const DISK_SIZE: u64 = 1 << 30;
pub const MODELS_SIZE: u64 = 512 * MIB;
const SLOT_SIZE: u64 = 256 * MIB;
/// The partitions before `data`, which takes the rest of [`DISK_SIZE`], in table order.
/// Their sizes are whole MiB, so all stay aligned when the first is. A state copy is one
/// 4 KiB blob in a partition of that alignment.
const PARTITIONS: [(&str, [u8; 16], u64); 5] = [
    ("boot", BASIC_DATA, 64 * MIB),
    ("state1", BOOT_STATE, MIB),
    ("state2", BOOT_STATE, MIB),
    ("slot-a", BASIC_DATA, SLOT_SIZE),
    ("slot-b", BASIC_DATA, SLOT_SIZE),
];
const BOOT: usize = 0;
const STATE1: usize = 1;
const STATE2: usize = 2;
const SLOT_A: usize = 3;
const SLOT_B: usize = 4;
const DATA: usize = 5;
/// The root filesystem's label, for people: the daemon goes by the partition UUID.
const ROOT_LABEL: &str = "qdos";

/// The byte offset of each partition of [`PARTITIONS`], then of `data`.
fn offsets(first_partition: u64) -> [u64; 6] {
    let mut at = [first_partition * SECTOR; 6];
    for (i, (_, _, size)) in PARTITIONS.iter().enumerate() {
        at[i + 1] = at[i] + size;
    }
    at
}

/// The filesystem of a slot. It is built once and written to both slots, and its bytes
/// do not depend on where it is written: an update writes the same bytes up to the last
/// used block, [`SlotImage::payload`].
pub struct SlotImage(Fat32Writer);

impl SlotImage {
    pub fn new(files: &[(&str, &[u8])]) -> io::Result<Self> {
        volume(SLOT_SIZE, files.iter().copied()).map(Self)
    }

    /// The slot's bytes up to its last used block, which is what an update carries: in
    /// a fresh image, only zeros follow.
    pub fn payload(&self) -> io::Result<Vec<u8>> {
        let len = self.0.used().next_multiple_of(bundle::BLOCK) as usize;
        let mut out = Cursor::new(vec![0; len]);
        self.0.write(&mut out, 0)?;
        let out = out.into_inner();
        match out.len() == len {
            true => Ok(out),
            false => Err(io::Error::other("the slot's filesystem writes past its last used block")),
        }
    }

    fn write_both(&self, f: &mut (impl Write + Seek), at: &[u64; 6]) -> io::Result<()> {
        self.0.write(f, at[SLOT_A])?;
        self.0.write(f, at[SLOT_B])
    }
}

/// A FAT32 filesystem of `size` bytes that holds `files`, each by its path.
fn volume<P: AsRef<str>, D: Into<Vec<u8>>>(
    size: u64,
    files: impl IntoIterator<Item = (P, D)>,
) -> io::Result<Fat32Writer> {
    let mut fat = Fat32Writer::new(size)?;
    for (path, data) in files {
        fat.add_file(path.as_ref(), data.into())?;
    }
    Ok(fat)
}

/// Writes a new image at `path`: the partition table, `firmware` (bytes and their
/// offset) before the first partition, `boot` (names and bytes) in the boot partition,
/// the factory state, `slot` in both slots, `models` (paths and bytes), if there are any, in a
/// partition of their own, and an empty `data`. Returns the partition UUID of `data`.
pub fn create(
    path: &Path,
    first_partition: u64,
    slot: &SlotImage,
    firmware: Option<(Vec<u8>, u64)>,
    boot: Vec<(&str, Vec<u8>)>,
    models: BTreeMap<String, Vec<u8>>,
) -> io::Result<String> {
    let at = offsets(first_partition);
    let last = gpt::last_usable(DISK_SIZE);
    let disk_size = if models.is_empty() { DISK_SIZE } else { DISK_SIZE + MODELS_SIZE };
    if at[BOOT] < TABLE_END || at[DATA] / SECTOR >= last {
        return Err(io::Error::other(format!(
            "partitions from sector {first_partition} do not fit between the partition tables"
        )));
    }
    if let Some((data, offset)) = &firmware {
        let end = offset.checked_add(data.len() as u64);
        if *offset < TABLE_END || end.is_none_or(|end| end > at[BOOT]) {
            return Err(io::Error::other(format!(
                "firmware of {} bytes at offset {offset} does not fit between the partition \
                 table, which ends at {TABLE_END}, and the first partition, at {}",
                data.len(),
                at[BOOT]
            )));
        }
    }
    let mut partitions: Vec<_> = PARTITIONS
        .iter()
        .zip(at.windows(2))
        .map(|(&(name, kind, _), at)| Partition { name, kind, first: at[0] / SECTOR, last: at[1] / SECTOR - 1 })
        .collect();
    partitions.push(Partition { name: "data", kind: LINUX, first: at[DATA] / SECTOR, last });
    if !models.is_empty() {
        let (first, last) = (DISK_SIZE / SECTOR, gpt::last_usable(disk_size));
        partitions.push(Partition { name: "models", kind: BASIC_DATA, first, last });
    }

    // Before the file is there: what doesn't fit leaves nothing at `path`.
    let boot = volume(PARTITIONS[BOOT].2, boot)?;
    // The table's copy takes the end of the disk.
    let models = (!models.is_empty()).then(|| volume(MODELS_SIZE - MIB, models)).transpose()?;

    let file = File::create(path)?;
    file.set_len(disk_size)?;
    let mut f = BufWriter::with_capacity(MIB as usize, file);
    let guids = gpt::write(&mut f, disk_size, &partitions)?;

    if let Some((data, offset)) = firmware {
        f.seek(SeekFrom::Start(offset))?;
        f.write_all(&data)?;
    }

    boot.write(&mut f, at[BOOT])?;
    if let Some(models) = models {
        models.write(&mut f, DISK_SIZE)?;
    }

    // As any writer finding no state would write it: committed A, nothing pending, in
    // the first copy. The second stays blank, which the script reads as invalid.
    let blank = [0; env::SIZE];
    let factory = Copies::read(&blank, &blank)
        .write(bootstate::Slot::A, bootstate::Slot::A)
        .expect("a fresh seq");
    let copy = match factory.position {
        Position::First => STATE1,
        Position::Second => STATE2,
    };
    f.seek(SeekFrom::Start(at[copy]))?;
    f.write_all(&factory.blob)?;

    slot.write_both(&mut f, &at)?;
    f.flush()?;
    btrfs::format(f.get_ref(), at[DATA], (last + 1) * SECTOR - at[DATA], ROOT_LABEL)?;
    Ok(gpt::guid_text(&guids[DATA]))
}

/// `boot.cmd` as U-Boot's `source` takes it, and as `mkimage -A arm64 -O linux -T script
/// -C none` would write it: a 64-byte legacy image header (`include/image.h`, all
/// fields big-endian), then the script's length, a zero ending the list of lengths, and
/// the script, padded to 4 bytes. The time is 0, so builds are reproducible. Lines
/// before the script set the board's `after_dev` and `before_booti` commands, which the
/// script runs, or clear them, so a value saved in U-Boot's environment is never run.
pub fn boot_scr(after_dev: Option<&str>, before_booti: Option<&str>) -> Vec<u8> {
    const MAGIC: u32 = 0x2705_1956;
    const OS_LINUX: u8 = 5;
    const ARCH_ARM64: u8 = 22;
    const TYPE_SCRIPT: u8 = 6;
    const COMP_NONE: u8 = 0;
    let set = |name: &str, command: Option<&str>| match command {
        Some(c) => format!("setenv {name} \"{c}\"\n"),
        None => format!("setenv {name}\n"),
    };
    let mut script = [set("qd_after_dev", after_dev), set("qd_before_booti", before_booti)].concat().into_bytes();
    script.extend_from_slice(include_bytes!("boot.cmd"));
    let mut payload = [(script.len() as u32).to_be_bytes(), [0; 4]].concat();
    payload.extend_from_slice(&script);
    payload.resize(payload.len().next_multiple_of(4), 0);

    let mut header = [0u8; 64];
    header[0..4].copy_from_slice(&MAGIC.to_be_bytes());
    header[12..16].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    header[24..28].copy_from_slice(&crc32fast::hash(&payload).to_be_bytes());
    header[28..32].copy_from_slice(&[OS_LINUX, ARCH_ARM64, TYPE_SCRIPT, COMP_NONE]);
    header[32..41].copy_from_slice(b"qdos boot");
    let crc = crc32fast::hash(&header);
    header[4..8].copy_from_slice(&crc.to_be_bytes());
    [&header[..], &payload].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `boot.scr` is the script in a legacy image with valid CRCs: the lines that set
    /// the board's commands, if any, then `boot.cmd` unchanged.
    #[test]
    fn boot_scr_sets_the_board_commands() {
        for (after_dev, before_booti, lines) in [
            (None, None, "setenv qd_after_dev\nsetenv qd_before_booti\n"),
            (Some("mw 0x1 2"), Some("arisc"), "setenv qd_after_dev \"mw 0x1 2\"\nsetenv qd_before_booti \"arisc\"\n"),
        ] {
            let scr = boot_scr(after_dev, before_booti);
            let be32 = |at: usize| u32::from_be_bytes(scr[at..at + 4].try_into().unwrap());
            let mut header = scr[..64].to_vec();
            header[4..8].fill(0);
            assert_eq!(be32(4), crc32fast::hash(&header));
            assert_eq!(be32(12) as usize, scr.len() - 64);
            assert_eq!(be32(24), crc32fast::hash(&scr[64..]));
            let script = &scr[72..72 + be32(64) as usize];
            assert_eq!(script, [lines.as_bytes(), include_bytes!("boot.cmd")].concat());
        }
    }

    /// An update carries a slot cut after its last used block, so the slot's filesystem
    /// must be those bytes followed by nothing but zeros.
    #[test]
    fn a_slot_is_its_payload_then_zeros() {
        // No zero bytes, and the last file ends on a cluster, so a cut one byte short or
        // anything written further on shows.
        let kernel: Vec<u8> = (0..3_000_001u32).map(|i| (i % 251) as u8 | 1).collect();
        let initrd = vec![0x43; 512 * 999];
        let files: [(&str, &[u8]); 3] = [("Image", &kernel), ("cmdline", b"bootargs=x\n"), ("initrd", &initrd)];
        let slot = SlotImage::new(&files).unwrap();
        let mut disk = Cursor::new(vec![0; SLOT_SIZE as usize]);
        slot.0.write(&mut disk, 0).unwrap();
        let disk = disk.into_inner();
        let payload = slot.payload().unwrap();
        println!("payload: {} of {} bytes", payload.len(), disk.len());

        assert_eq!(disk.len() as u64, SLOT_SIZE, "written past the slot");
        assert_eq!(payload.len() as u64 % bundle::BLOCK, 0);
        assert!(disk[..payload.len()] == payload[..], "the payload is not the slot's start");
        assert!(disk[payload.len()..].iter().all(|&b| b == 0), "the slot has bytes after its payload");
        let last = disk.iter().rposition(|&b| b != 0).unwrap();
        assert_eq!(last / 4096, payload.len() / 4096 - 1, "the payload ends in a block of zeros");
    }

    /// A firmware blob that would overwrite the partition table or the first
    /// partition is refused before anything is written. One that fits is written at
    /// its offset, and each file given for the boot partition is in it whole.
    #[test]
    fn firmware_and_boot_files_are_written_only_where_they_fit() {
        let dir = std::env::current_exe().unwrap().with_file_name("qdboot-tests");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("firmware-overlap.img");
        let slot = SlotImage::new(&[("Image", b"x")]).unwrap();
        // The A7Z's U-Boot: 1,496,221 bytes at 128 KiB, which ends past 1 MiB.
        let u_boot = vec![0x55; 1_496_221];
        for (first_partition, offset, len) in [(2048, 131072, u_boot.len()), (32768, 8192, 16), (32768, 0, 1), (32768, (16 << 20) - 1, 2)] {
            let _ = std::fs::remove_file(&path);
            let firmware = Some((u_boot[..len].to_vec(), offset));
            let err = create(&path, first_partition, &slot, firmware, vec![], BTreeMap::new()).unwrap_err();
            assert!(err.to_string().contains("does not fit between the partition table"), "{err}");
            assert!(!path.exists(), "written before the refusal");
        }
        let env: Vec<u8> = (0..0x10000u32).map(|i| (i % 253) as u8 | 0x80).collect();
        let files = [("boot.scr", boot_scr(None, None)), ("uboot.env", env)];
        create(&path, 32768, &slot, Some((u_boot.clone(), 131072)), files.to_vec(), BTreeMap::new()).unwrap();
        let mut f = File::open(&path).unwrap();
        let mut read = |at: u64, len: u64| {
            let mut bytes = vec![0; len as usize];
            f.seek(SeekFrom::Start(at)).unwrap();
            io::Read::read_exact(&mut f, &mut bytes).unwrap();
            bytes
        };
        let image = read(0, 2 * MIB);
        assert!(image[131072..131072 + u_boot.len()] == u_boot[..]);
        assert!(image[TABLE_END as usize..131072].iter().all(|&b| b == 0));
        let at = offsets(32768);
        let boot = read(at[BOOT], at[STATE1] - at[BOOT]);
        for (name, data) in files {
            assert!(boot.windows(data.len()).any(|w| w == data), "{name}");
        }
        std::fs::remove_file(&path).unwrap();
    }

    /// Models get a partition of their own, by which the image is larger. All else is as it is
    /// without them.
    #[test]
    fn models_have_a_partition_of_their_own() {
        assert!(offsets(2048).iter().all(|at| at % MIB == 0));
        let slot = SlotImage::new(&[("Image", b"x")]).unwrap();
        let path = std::env::current_exe().unwrap().with_file_name("models.img");
        let too_large = BTreeMap::from([("a/weights".to_owned(), vec![0; MODELS_SIZE as usize])]);
        let err = create(&path, 2048, &slot, None, vec![], too_large).unwrap_err();
        assert!(err.to_string().contains("do not fit"), "{err}");
        assert!(!path.exists(), "written before the refusal");
        let table = |models: &[(&str, &[u8])]| {
            let models = models.iter().map(|&(path, data)| (path.to_owned(), data.to_vec())).collect();
            create(&path, 2048, &slot, None, vec![], models).unwrap();
            let mut f = File::open(&path).unwrap();
            let mut read = |at: u64, len: usize| {
                let mut bytes = vec![0; len];
                f.seek(SeekFrom::Start(at)).unwrap();
                io::Read::read_exact(&mut f, &mut bytes).unwrap();
                bytes
            };
            let lba = |entry: &[u8], at: usize| u64::from_le_bytes(entry[at..at + 8].try_into().unwrap());
            let entries = read(2 * SECTOR, 7 * 128);
            let entries = entries.chunks(128).filter(|entry| entry[..16] != [0; 16]);
            let entries: Vec<_> = entries
                .map(|entry| {
                    let name: String = entry[56..].iter().filter(|&&b| b != 0).map(|&b| b as char).collect();
                    (name, lba(entry, 32) * SECTOR / MIB, lba(entry, 40) * SECTOR / MIB)
                })
                .collect();
            let start = read(entries.last().unwrap().1 * MIB, 6 * MIB as usize);
            (entries, std::fs::metadata(&path).unwrap().len() / MIB, start)
        };
        let (without, size, _) = table(&[]);
        let names = ["boot", "state1", "state2", "slot-a", "slot-b", "data"];
        let firsts = [1, 65, 66, 67, 323, 579];
        let first = |entries: &[(String, u64, u64)]| entries.iter().map(|e| (e.0.clone(), e.1)).collect::<Vec<_>>();
        assert_eq!(first(&without), names.iter().map(|n| n.to_string()).zip(firsts).collect::<Vec<_>>());
        assert_eq!((without[DATA].2, size), (1023, 1024));

        let (with, size, start) = table(&[("a.LICENSE", b"the licence"), ("small/weights", b"the weights")]);
        assert_eq!(with[..=DATA], without);
        assert_eq!((&with[DATA + 1..], size), (&[("models".into(), 1024, 1535)][..], 1536));
        assert_eq!(&start[82..87], b"FAT32");
        for data in [&b"the licence"[..], b"the weights"] {
            assert!(start.windows(data.len()).any(|w| w == data));
        }
        std::fs::remove_file(&path).unwrap();
    }
}
