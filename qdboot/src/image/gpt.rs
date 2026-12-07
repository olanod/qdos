//! Pure-Rust GPT partition table writer.
//!
//! Writes a protective MBR, the primary GPT header and entries, and the backup copies
//! at the end of the disk. No external tools needed.

use std::io::{self, Seek, SeekFrom, Write};

const SECTOR: u64 = 512;
const GPT_SIGNATURE: &[u8; 8] = b"EFI PART";
const GPT_REVISION: u32 = 0x0001_0000; // 1.0
const GPT_HEADER_SIZE: u32 = 92;
const ENTRY_SIZE: usize = 128;
const NUM_ENTRIES: usize = 128;
const ENTRIES_BYTES: usize = NUM_ENTRIES * ENTRY_SIZE;
/// The sectors the entries take, at each end of the disk.
const ENTRIES_SECTORS: u64 = ENTRIES_BYTES as u64 / SECTOR;

/// "Microsoft basic data", for the FAT partitions. Not the EFI System Partition type:
/// on one of those, U-Boot creates a file at first boot.
pub const BASIC_DATA: [u8; 16] = guid(0xEBD0A0A2, 0xB9E5, 0x4433, 0x87C0, 0x68B6B72699C7);
/// The boot state copies. Our own, so no U-Boot takes them for its environment: the
/// random v4 UUID the boot experiment used.
pub const BOOT_STATE: [u8; 16] = guid(0xA52E0907, 0xA206, 0x405B, 0x8066, 0xC3E3327CDB54);
/// Linux filesystem data.
pub const LINUX: [u8; 16] = guid(0x0FC63DAF, 0x8483, 0x4772, 0x8E79, 0x3D69D8477DE4);

/// A partition, in sectors; `last` is inclusive.
pub struct Partition {
    pub name: &'static str,
    pub kind: [u8; 16],
    pub first: u64,
    pub last: u64,
}

/// The last sector a partition can use on a disk of `disk_size` bytes: the backup
/// entries and header follow it.
pub fn last_usable(disk_size: u64) -> u64 {
    disk_size / SECTOR - 1 - ENTRIES_SECTORS - 1
}

/// Writes the protective MBR, the primary GPT and the backup GPT, which ends at the
/// disk's last sector. Partition GUIDs are drawn at random; returns them in order.
pub fn write(f: &mut (impl Write + Seek), disk_size: u64, partitions: &[Partition]) -> io::Result<Vec<[u8; 16]>> {
    let guids: Vec<_> = partitions.iter().map(|_| gen_guid()).collect();
    let mut entries = vec![0u8; ENTRIES_BYTES];
    for ((p, guid), entry) in partitions.iter().zip(&guids).zip(entries.chunks_mut(ENTRY_SIZE)) {
        entry[0..16].copy_from_slice(&p.kind);
        entry[16..32].copy_from_slice(guid);
        put_u64(entry, 32, p.first);
        put_u64(entry, 40, p.last);
        // UTF-16LE, at most 36 code units.
        for (i, c) in p.name.encode_utf16().take(36).enumerate() {
            entry[56 + 2 * i..58 + 2 * i].copy_from_slice(&c.to_le_bytes());
        }
    }
    let entries_crc = crc32fast::hash(&entries);

    let last_lba = disk_size / SECTOR - 1;
    let backup_entries_lba = last_lba - ENTRIES_SECTORS;
    let disk_guid = gen_guid();
    let header = |my_lba, alternate_lba, entry_lba| {
        build_header(my_lba, alternate_lba, last_usable(disk_size), &disk_guid, entry_lba, entries_crc)
    };

    // A protective MBR: one partition of type 0xEE over the whole disk.
    let mut mbr = [0u8; 512];
    mbr[447..450].copy_from_slice(&[0x00, 0x02, 0x00]); // CHS start
    mbr[450] = 0xEE;
    mbr[451..454].copy_from_slice(&[0xFF; 3]); // CHS end
    put_u32(&mut mbr, 454, 1);
    put_u32(&mut mbr, 458, last_lba.min(0xFFFF_FFFF) as u32);
    mbr[510] = 0x55;
    mbr[511] = 0xAA;

    f.seek(SeekFrom::Start(0))?;
    f.write_all(&mbr)?;
    f.write_all(&header(1, last_lba, 2))?;
    f.write_all(&entries)?;
    f.seek(SeekFrom::Start(backup_entries_lba * SECTOR))?;
    f.write_all(&entries)?;
    f.write_all(&header(last_lba, 1, backup_entries_lba))?;
    Ok(guids)
}

fn build_header(
    my_lba: u64,
    alternate_lba: u64,
    last_usable: u64,
    disk_guid: &[u8; 16],
    entry_lba: u64,
    entries_crc: u32,
) -> [u8; 512] {
    let mut h = [0u8; 512];
    h[0..8].copy_from_slice(GPT_SIGNATURE);
    put_u32(&mut h, 8, GPT_REVISION);
    put_u32(&mut h, 12, GPT_HEADER_SIZE);
    put_u64(&mut h, 24, my_lba);
    put_u64(&mut h, 32, alternate_lba);
    put_u64(&mut h, 40, 2 + ENTRIES_SECTORS); // first usable
    put_u64(&mut h, 48, last_usable);
    h[56..72].copy_from_slice(disk_guid);
    put_u64(&mut h, 72, entry_lba);
    put_u32(&mut h, 80, NUM_ENTRIES as u32);
    put_u32(&mut h, 84, ENTRY_SIZE as u32);
    put_u32(&mut h, 88, entries_crc);
    // Over the header with its own CRC field still zero.
    let crc = crc32fast::hash(&h[..GPT_HEADER_SIZE as usize]);
    put_u32(&mut h, 16, crc);
    h
}

fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn put_u64(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

/// A random version 4 GUID, in GPT's byte order.
fn gen_guid() -> [u8; 16] {
    let mut g = [0u8; 16];
    getrandom::fill(&mut g).expect("rng");
    g[7] = (g[7] & 0x0f) | 0x40;
    g[8] = (g[8] & 0x3f) | 0x80;
    g
}

/// A GUID written `aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee`, in GPT's byte order: the
/// first three groups little-endian, the last two big-endian.
const fn guid(a: u32, b: u16, c: u16, d: u16, e: u64) -> [u8; 16] {
    let (a, b, c, d, e) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes(), d.to_be_bytes(), e.to_be_bytes());
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], e[2], e[3], e[4], e[5], e[6], e[7]]
}

/// `guid`, stored in GPT's byte order, as the kernel lists it: lowercase
/// `aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee`.
pub fn guid_text(guid: &[u8; 16]) -> String {
    let a = u32::from_le_bytes([guid[0], guid[1], guid[2], guid[3]]);
    let b = u16::from_le_bytes([guid[4], guid[5]]);
    let c = u16::from_le_bytes([guid[6], guid[7]]);
    let d = u16::from_be_bytes([guid[8], guid[9]]);
    let e: String = guid[10..].iter().map(|x| format!("{x:02x}")).collect();
    format!("{a:08x}-{b:04x}-{c:04x}-{d:04x}-{e}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_both_tables() {
        let size = 64 << 20;
        let mut buf = vec![0u8; size as usize];
        let parts = [
            Partition { name: "boot", kind: BASIC_DATA, first: 2048, last: 4095 },
            Partition { name: "data", kind: LINUX, first: 4096, last: last_usable(size) },
        ];
        write(&mut io::Cursor::new(&mut buf), size, &parts).unwrap();

        assert_eq!(&buf[510..512], &[0x55, 0xAA]);
        let last = size as usize - 512;
        for (header, entries) in [(512, 1024), (last, last - ENTRIES_BYTES)] {
            assert_eq!(&buf[header..header + 8], GPT_SIGNATURE);
            let entry = &buf[entries + ENTRY_SIZE..entries + 2 * ENTRY_SIZE];
            assert_eq!(&entry[..16], &LINUX);
            assert_eq!(&entry[56..66], b"d\0a\0t\0a\0\0\0");
        }
    }

    /// The daemon's reader finds each GUID written, from either table, as `guid_text`
    /// writes it for `qd.root`.
    #[test]
    fn the_daemon_reads_the_guids() {
        let size = 64 << 20;
        let mut buf = vec![0u8; size as usize];
        let parts = [
            Partition { name: "boot", kind: BASIC_DATA, first: 2048, last: 4095 },
            Partition { name: "state1", kind: BOOT_STATE, first: 4096, last: 6143 },
            Partition { name: "data", kind: LINUX, first: 6144, last: last_usable(size) },
        ];
        let guids = write(&mut io::Cursor::new(&mut buf), size, &parts).unwrap();
        let read = |buf: &[u8], number| ::gpt::partition_guid(io::Cursor::new(buf), 512, number).map(|g| g.to_string());
        for (number, guid) in (1..).zip(&guids) {
            assert_eq!(read(&buf, number), Some(guid_text(guid)));
        }
        assert_eq!(read(&buf, 4), None);
        // The primary header lost: the backup at the disk's end.
        buf[512..1024].fill(0);
        assert_eq!(read(&buf, 3), Some(guid_text(&guids[2])));
    }

    #[test]
    fn guid_byte_order() {
        // EBD0A0A2-B9E5-4433-87C0-68B6B72699C7 as the UEFI specification stores it.
        let bytes = [0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7];
        assert_eq!(BASIC_DATA, bytes);
        assert_eq!(guid_text(&BASIC_DATA), "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7");
    }
}
