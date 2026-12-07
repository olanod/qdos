//! Disk image builder: a GPT image laid out as in `docs/boot-updates.md`, "Layout".
//!
//! | # | name | content |
//! |---|---|---|
//! | 1 | `boot` | FAT32 holding `boot.scr`, and `uboot.env` on a board with one |
//! | 2, 3 | `state1`, `state2` | the two copies of the boot state |
//! | 4, 5 | `slot-a`, `slot-b` | FAT32 holding `Image`, `initrd`, `cmdline` and maybe `dtb` |
//! | 6 | `data` | btrfs labelled `qdos`, empty: the root, which `qd.root` names by partition UUID |
//!
//! The output is a single `.img` file that can be flashed to an SD card or booted in
//! QEMU. No external tools needed.

mod fat32;
pub mod fdt;
mod gpt;
pub mod kernel;
pub mod uboot_env;

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Cursor, Seek, SeekFrom, Write};
use std::path::Path;

use bootstate::{Copies, Position, env};
use fat32::Fat32Writer;
use gpt::{BASIC_DATA, BOOT_STATE, LINUX, Partition};

const SECTOR: u64 = 512;
const MIB: u64 = 1 << 20;
/// The protective MBR, the GPT header and its entries take the first 34 sectors.
const TABLE_END: u64 = 34 * SECTOR;
const DISK_SIZE: u64 = 1 << 30;
const SLOT_SIZE: u64 = 256 * MIB;
/// The partitions before `data`, which takes the rest, in table order. Their sizes are
/// whole MiB, so all stay aligned when the first is. A state copy is one 4 KiB blob in
/// a partition of that alignment.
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
        let mut fat = Fat32Writer::new(SLOT_SIZE)?;
        for (name, data) in files {
            fat.add_file(name, data)?;
        }
        Ok(Self(fat))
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

/// Writes a new image at `path`: the partition table, `firmware` (bytes and their
/// offset) before the first partition, `boot` (names and bytes) in the boot partition,
/// the factory state, `slot` in both slots and an empty `data`. Returns the partition
/// UUID of `data`.
pub fn create(
    path: &Path,
    first_partition: u64,
    slot: &SlotImage,
    firmware: Option<(Vec<u8>, u64)>,
    boot: &[(&str, Vec<u8>)],
) -> io::Result<String> {
    let at = offsets(first_partition);
    let last = gpt::last_usable(DISK_SIZE);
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

    let file = File::create(path)?;
    file.set_len(DISK_SIZE)?;
    let mut f = BufWriter::with_capacity(MIB as usize, file);
    let guids = gpt::write(&mut f, DISK_SIZE, &partitions)?;

    if let Some((data, offset)) = firmware {
        f.seek(SeekFrom::Start(offset))?;
        f.write_all(&data)?;
    }

    let mut fat = Fat32Writer::new(PARTITIONS[BOOT].2)?;
    for (name, data) in boot {
        fat.add_file(name, data)?;
    }
    fat.write(&mut f, at[BOOT])?;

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

/// Rewrites both slots of the image at `path`, made by [`create`] with the same
/// `first_partition`. Nothing else in it changes.
pub fn write_slots(path: &Path, first_partition: u64, slot: &SlotImage) -> io::Result<()> {
    let mut f = BufWriter::with_capacity(MIB as usize, OpenOptions::new().write(true).open(path)?);
    slot.write_both(&mut f, &offsets(first_partition))?;
    f.flush()
}

/// `boot.cmd` as U-Boot's `source` takes it, and as `mkimage -A arm64 -O linux -T script
/// -C none` would write it: a 64-byte legacy image header (`include/image.h`, all
/// fields big-endian), then the script's length, a zero ending the list of lengths, and
/// the script, padded to 4 bytes. The time is 0, so builds are reproducible. A line
/// before the script sets the board's `before_booti` command, which the script runs, or
/// clears it, so a value saved in U-Boot's environment is never run.
pub fn boot_scr(before_booti: Option<&str>) -> Vec<u8> {
    const MAGIC: u32 = 0x2705_1956;
    const OS_LINUX: u8 = 5;
    const ARCH_ARM64: u8 = 22;
    const TYPE_SCRIPT: u8 = 6;
    const COMP_NONE: u8 = 0;
    let mut script = match before_booti {
        Some(c) => format!("setenv qd_before_booti \"{c}\"\n"),
        None => "setenv qd_before_booti\n".to_owned(),
    }
    .into_bytes();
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

    #[test]
    fn boot_scr_header() {
        let scr = boot_scr(None);
        let be32 = |at: usize| u32::from_be_bytes(scr[at..at + 4].try_into().unwrap());
        let mut header = scr[..64].to_vec();
        header[4..8].fill(0);
        assert_eq!(be32(4), crc32fast::hash(&header));
        assert_eq!(be32(12) as usize, scr.len() - 64);
        assert_eq!(be32(24), crc32fast::hash(&scr[64..]));
        let line = b"setenv qd_before_booti\n";
        assert_eq!(be32(64) as usize, line.len() + include_bytes!("boot.cmd").len());
        assert_eq!(&scr[72..72 + line.len() + 6], [&line[..], b"# qdOS"].concat());
    }

    /// A board's command is set in one line before the script, which is otherwise the same.
    #[test]
    fn boot_scr_sets_the_board_command() {
        let scr = boot_scr(Some("sunxi_boot_arisc"));
        let len = u32::from_be_bytes(scr[64..68].try_into().unwrap()) as usize;
        let script = &scr[72..72 + len];
        let line = b"setenv qd_before_booti \"sunxi_boot_arisc\"\n";
        assert_eq!(&script[..line.len()], line);
        assert_eq!(&script[line.len()..], include_bytes!("boot.cmd"));
        assert_eq!(u32::from_be_bytes(scr[24..28].try_into().unwrap()), crc32fast::hash(&scr[64..]));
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
    /// partition is refused before anything is written.
    #[test]
    fn firmware_overlapping_the_table_or_a_partition() {
        let dir = std::env::current_exe().unwrap().with_file_name("qdboot-tests");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("firmware-overlap.img");
        let slot = SlotImage::new(&[("Image", b"x")]).unwrap();
        // The A7Z's U-Boot: 1,496,221 bytes at 128 KiB, which ends past 1 MiB.
        let u_boot = vec![0x55; 1_496_221];
        for (first_partition, offset, len) in [(2048, 131072, u_boot.len()), (32768, 8192, 16), (32768, 0, 1), (32768, (16 << 20) - 1, 2)] {
            let _ = std::fs::remove_file(&path);
            let err = create(&path, first_partition, &slot, Some((u_boot[..len].to_vec(), offset)), &[]).unwrap_err();
            assert!(err.to_string().contains("does not fit between the partition table"), "{err}");
            assert!(!path.exists(), "written before the refusal");
        }
        create(&path, 32768, &slot, Some((u_boot.clone(), 131072)), &[]).unwrap();
        let mut image = Vec::new();
        io::Read::read_to_end(&mut io::Read::take(File::open(&path).unwrap(), 2 * MIB), &mut image).unwrap();
        assert!(image[131072..131072 + u_boot.len()] == u_boot[..]);
        assert!(image[TABLE_END as usize..131072].iter().all(|&b| b == 0));
        std::fs::remove_file(&path).unwrap();
    }

    /// Each file given for the boot partition is in it whole.
    #[test]
    fn boot_files_are_in_the_boot_partition() {
        let dir = std::env::current_exe().unwrap().with_file_name("qdboot-tests");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("boot-files.img");
        let slot = SlotImage::new(&[("Image", b"x")]).unwrap();
        let env: Vec<u8> = (0..0x10000u32).map(|i| (i % 253) as u8 | 0x80).collect();
        create(&path, 2048, &slot, None, &[("boot.scr", boot_scr(None)), ("uboot.env", env.clone())]).unwrap();
        let at = offsets(2048);
        let mut boot = vec![0; (at[STATE1] - at[BOOT]) as usize];
        let mut f = File::open(&path).unwrap();
        f.seek(SeekFrom::Start(at[BOOT])).unwrap();
        io::Read::read_exact(&mut f, &mut boot).unwrap();
        for (name, data) in [("boot.scr", boot_scr(None)), ("uboot.env", env)] {
            assert!(boot.windows(data.len()).any(|w| w == data), "{name}");
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn partitions_are_aligned() {
        let at = offsets(2048);
        assert!(at.iter().all(|a| a % MIB == 0), "{at:?}");
        assert_eq!(at[DATA], (1 + 64 + 2 + 512) * MIB);
    }
}
