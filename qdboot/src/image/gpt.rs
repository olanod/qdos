//! Pure-Rust GPT partition table writer.
//!
//! Writes a protective MBR, primary GPT header + entries, and backup copies
//! at the end of the disk. No external tools needed.

use std::io::{self, Seek, SeekFrom, Write};

const SECTOR: u64 = 512;
const GPT_SIGNATURE: &[u8; 8] = b"EFI PART";
const GPT_REVISION: u32 = 0x0001_0000; // 1.0
const GPT_HEADER_SIZE: u32 = 92;
const ENTRY_SIZE: u32 = 128;
const NUM_ENTRIES: u32 = 128;
const ENTRIES_BYTES: u64 = NUM_ENTRIES as u64 * ENTRY_SIZE as u64; // 16384

/// EFI System Partition type GUID (for boot partition).
const ESP_TYPE: [u8; 16] = guid(0xC12A7328, 0xF81F, 0x11D2, 0xBA4B, 0x00A0C93EC93B);
/// Linux filesystem type GUID.
const LINUX_TYPE: [u8; 16] = guid(0x0FC63DAF, 0x8483, 0x4772, 0x8E79, 0x3D69D8477DE4);

/// Partition layout for the disk.
pub struct GptLayout {
    pub disk_size: u64,
    pub boot_start_lba: u64,
    pub boot_size_bytes: u64,
    pub data_start_lba: u64,
}

impl GptLayout {
    /// Create a layout from target parameters.
    pub fn new(disk_size: u64, boot_part_start_lba: u64, boot_size_bytes: u64) -> Self {
        let boot_end_lba = boot_part_start_lba + boot_size_bytes / SECTOR - 1;
        let data_start_lba = boot_end_lba + 1;
        Self { disk_size, boot_start_lba: boot_part_start_lba, boot_size_bytes, data_start_lba }
    }

    /// Last usable LBA (before backup GPT entries).
    fn last_usable_lba(&self) -> u64 {
        self.disk_size / SECTOR - 1 - 32 - 1
    }

    /// Byte offset and size of the data partition (partition 2).
    pub fn data_range(&self) -> (u64, u64) {
        let start = self.data_start_lba * SECTOR;
        (start, (self.last_usable_lba() + 1) * SECTOR - start)
    }

    /// Write protective MBR + primary GPT + backup GPT.
    pub fn write(&self, f: &mut (impl Write + Seek)) -> io::Result<()> {
        let disk_guid = gen_guid();
        let boot_guid = gen_guid();
        let data_guid = gen_guid();

        let last_usable = self.last_usable_lba();
        let data_end_lba = last_usable;

        // ── Partition entries ──────────────────────────
        let mut entries = vec![0u8; ENTRIES_BYTES as usize];

        // Entry 0: boot (EFI System Partition / FAT32)
        write_entry(&mut entries, 0, &ESP_TYPE, &boot_guid,
            self.boot_start_lba,
            self.boot_start_lba + self.boot_size_bytes / SECTOR - 1,
            b"boot");

        // Entry 1: qdos root (Linux filesystem data, btrfs)
        write_entry(&mut entries, 1, &LINUX_TYPE, &data_guid,
            self.data_start_lba,
            data_end_lba,
            b"qdos");

        let entries_crc = crc32fast::hash(&entries);

        // ── Primary GPT header (LBA 1) ───────────────
        let primary = build_header(
            1,                        // my_lba
            self.disk_size / SECTOR - 1, // alternate_lba (backup at end)
            34,                       // first_usable_lba
            last_usable,
            &disk_guid,
            2,                        // partition_entry_lba
            entries_crc,
        );

        // ── Backup GPT header (last LBA) ─────────────
        let backup_entries_lba = self.disk_size / SECTOR - 1 - 32;
        let backup = build_header(
            self.disk_size / SECTOR - 1, // my_lba
            1,                            // alternate_lba (primary)
            34,
            last_usable,
            &disk_guid,
            backup_entries_lba,
            entries_crc,
        );

        // ── Protective MBR (LBA 0) ───────────────────
        let mut mbr = [0u8; 512];
        // Partition entry 1 (offset 446): type 0xEE (GPT protective)
        mbr[446] = 0x00; // status
        mbr[447] = 0x00; mbr[448] = 0x02; mbr[449] = 0x00; // CHS start
        mbr[450] = 0xEE; // type = GPT protective
        mbr[451] = 0xFF; mbr[452] = 0xFF; mbr[453] = 0xFF; // CHS end
        put_u32(&mut mbr, 454, 1); // LBA start
        let mbr_size = ((self.disk_size / SECTOR).min(0xFFFF_FFFF)) as u32;
        put_u32(&mut mbr, 458, mbr_size - 1); // LBA count
        mbr[510] = 0x55;
        mbr[511] = 0xAA;

        // ── Write everything ─────────────────────────
        f.seek(SeekFrom::Start(0))?;
        f.write_all(&mbr)?;                          // LBA 0
        f.write_all(&primary)?;                      // LBA 1
        f.write_all(&entries)?;                      // LBA 2..33

        // Backup entries + header at end of disk
        f.seek(SeekFrom::Start(backup_entries_lba * SECTOR))?;
        f.write_all(&entries)?;
        f.write_all(&backup)?;

        Ok(())
    }
}

fn build_header(
    my_lba: u64,
    alternate_lba: u64,
    first_usable: u64,
    last_usable: u64,
    disk_guid: &[u8; 16],
    entry_lba: u64,
    entries_crc: u32,
) -> [u8; 512] {
    let mut h = [0u8; 512];
    h[0..8].copy_from_slice(GPT_SIGNATURE);
    put_u32(&mut h, 8, GPT_REVISION);
    put_u32(&mut h, 12, GPT_HEADER_SIZE);
    // header_crc at 16 — filled last
    // reserved at 20
    put_u64(&mut h, 24, my_lba);
    put_u64(&mut h, 32, alternate_lba);
    put_u64(&mut h, 40, first_usable);
    put_u64(&mut h, 48, last_usable);
    h[56..72].copy_from_slice(disk_guid);
    put_u64(&mut h, 72, entry_lba);
    put_u32(&mut h, 80, NUM_ENTRIES);
    put_u32(&mut h, 84, ENTRY_SIZE);
    put_u32(&mut h, 88, entries_crc);

    // CRC32 of header bytes [0..92], with crc field zeroed
    let crc = crc32fast::hash(&h[..GPT_HEADER_SIZE as usize]);
    put_u32(&mut h, 16, crc);
    h
}

fn write_entry(
    buf: &mut [u8], index: usize,
    type_guid: &[u8; 16], unique_guid: &[u8; 16],
    start_lba: u64, end_lba: u64,
    name: &[u8],
) {
    let off = index * ENTRY_SIZE as usize;
    buf[off..off + 16].copy_from_slice(type_guid);
    buf[off + 16..off + 32].copy_from_slice(unique_guid);
    put_u64(&mut buf[off..], 32, start_lba);
    put_u64(&mut buf[off..], 40, end_lba);
    put_u64(&mut buf[off..], 48, 0); // attributes
    // Name: UTF-16LE, max 36 chars (72 bytes at offset 56)
    for (i, &b) in name.iter().enumerate().take(36) {
        buf[off + 56 + i * 2] = b;
    }
}

fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn put_u64(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

/// Generate a random GUID in mixed-endian format (as GPT uses).
fn gen_guid() -> [u8; 16] {
    let mut g = [0u8; 16];
    getrandom::fill(&mut g).expect("rng");
    // Set version 4 and variant bits.
    g[6] = (g[6] & 0x0f) | 0x40;
    g[8] = (g[8] & 0x3f) | 0x80;
    g
}

/// Compile-time GUID from the standard `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` form
/// into the GPT mixed-endian 16-byte format.
const fn guid(a: u32, b: u16, c: u16, d: u16, e: u64) -> [u8; 16] {
    let a = a.to_le_bytes();
    let b = b.to_le_bytes();
    let c = c.to_le_bytes();
    let d = d.to_be_bytes(); // d and e are big-endian in GPT
    let e = (e as u64).to_be_bytes();
    [
        a[0], a[1], a[2], a[3],
        b[0], b[1],
        c[0], c[1],
        d[0], d[1],
        e[2], e[3], e[4], e[5], e[6], e[7],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpt_layout_writes_valid_header() {
        let layout = GptLayout::new(
            1024 * 1024 * 1024, // 1GB
            2048,               // boot starts at 1MB
            256 * 1024 * 1024,  // 256MB boot
        );
        let mut buf = vec![0u8; 1024 * 1024 * 1024];
        let mut cursor = io::Cursor::new(&mut buf);
        layout.write(&mut cursor).unwrap();

        // Check MBR signature
        assert_eq!(buf[510], 0x55);
        assert_eq!(buf[511], 0xAA);
        // Check GPT signature at LBA 1
        assert_eq!(&buf[512..520], b"EFI PART");
        // Check backup GPT at last sector
        let last = 1024 * 1024 * 1024 - 512;
        assert_eq!(&buf[last..last + 8], b"EFI PART");
    }
}
