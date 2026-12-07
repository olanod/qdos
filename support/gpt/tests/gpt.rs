use std::io::Cursor;

use gpt::{Guid, partition_guid};

const ENTRY: usize = 128;
/// Linux filesystem data, `0fc63daf-8483-4772-8e79-3d69d8477de4`.
const LINUX: [u8; 16] = [0xaf, 0x3d, 0xc6, 0x0f, 0x83, 0x84, 0x72, 0x47, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d, 0xe4];
/// The `data` partition of the image written to the A7Z, as U-Boot's `part uuid`
/// printed it: `e3f1553c-8fb3-4836-b77b-24b8e1c48358`.
const DATA: [u8; 16] = [0x3c, 0x55, 0xf1, 0xe3, 0xb3, 0x8f, 0x36, 0x48, 0xb7, 0x7b, 0x24, 0xb8, 0xe1, 0xc4, 0x83, 0x58];
const DATA_TEXT: &str = "e3f1553c-8fb3-4836-b77b-24b8e1c48358";

// The header's fields, by offset.
const HEADER_SIZE: usize = 12;
const HEADER_CRC: usize = 16;
const MY_LBA: usize = 24;
const ENTRIES_LBA: usize = 72;
const COUNT: usize = 80;
const ENTRY_SIZE: usize = 84;
const ENTRIES_CRC: usize = 88;

/// The unique GUID of partition `n` of the disks below: `DATA` for 6, `[n; 16]` for 1
/// to 5, and none from 7.
fn unique(n: u8) -> [u8; 16] {
    if n == 6 { DATA } else { [n; 16] }
}

/// A disk of `sector`-byte sectors with both tables, `count` entries of 128 bytes, six
/// of them used, and the backup's sectors after a gap of eight.
fn disk(sector: usize, count: usize) -> Vec<u8> {
    let entries = (count * ENTRY).div_ceil(sector);
    let last = 2 + entries + 8 + entries;
    let mut disk = vec![0; (last + 1) * sector];
    for (lba, entries_lba) in [(1, 2), (last, last - entries)] {
        for n in 1..=6u8 {
            let at = entries_lba * sector + (usize::from(n) - 1) * ENTRY;
            disk[at..at + 16].copy_from_slice(&LINUX);
            disk[at + 16..at + 32].copy_from_slice(&unique(n));
        }
        let h = lba * sector;
        disk[h..h + 8].copy_from_slice(b"EFI PART");
        put32(&mut disk, h + 8, 0x0001_0000);
        put32(&mut disk, h + HEADER_SIZE, 92);
        put64(&mut disk, h + MY_LBA, lba as u64);
        put64(&mut disk, h + ENTRIES_LBA, entries_lba as u64);
        put32(&mut disk, h + COUNT, count as u32);
        put32(&mut disk, h + ENTRY_SIZE, ENTRY as u32);
        seal(&mut disk, sector, lba);
    }
    disk
}

/// `disk` with the backup header blank, so that only the primary table is read.
fn primary_only(sector: usize) -> Vec<u8> {
    let mut disk = disk(sector, 128);
    let len = disk.len();
    disk[len - sector..].fill(0);
    disk
}

/// Writes the CRCs of the header at `lba` for what its fields say now, where they
/// make sense: the entries' if they are on the disk, the header's if its size fits
/// in the sector.
fn seal(disk: &mut [u8], sector: usize, lba: usize) {
    let h = lba * sector;
    let field = |disk: &[u8], at: usize| u32::from_le_bytes(disk[h + at..h + at + 4].try_into().unwrap()) as u64;
    let entries_lba = u64::from_le_bytes(disk[h + ENTRIES_LBA..h + ENTRIES_LBA + 8].try_into().unwrap());
    let len = field(disk, COUNT) * field(disk, ENTRY_SIZE);
    let range = entries_lba.checked_mul(sector as u64).and_then(|start| Some((start, start.checked_add(len)?)));
    if let Some((start, end)) = range
        && end <= disk.len() as u64
    {
        let crc = crc32fast::hash(&disk[start as usize..end as usize]);
        put32(disk, h + ENTRIES_CRC, crc);
    }
    let size = field(disk, HEADER_SIZE) as usize;
    if (20..=sector).contains(&size) {
        put32(disk, h + HEADER_CRC, 0);
        let crc = crc32fast::hash(&disk[h..h + size]);
        put32(disk, h + HEADER_CRC, crc);
    }
}

fn put32(disk: &mut [u8], at: usize, value: u32) {
    disk[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put64(disk: &mut [u8], at: usize, value: u64) {
    disk[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn guid(disk: &[u8], sector: u32, number: u32) -> Option<String> {
    partition_guid(Cursor::new(disk), sector, number).map(|guid| guid.to_string())
}

/// The primary table of a 512-byte-sector `disk` with `field` set to `value`, resealed.
fn with_field(disk: &[u8], field: usize, value: u32) -> Vec<u8> {
    let mut disk = disk.to_vec();
    put32(&mut disk, 512 + field, value);
    seal(&mut disk, 512, 1);
    disk
}

#[test]
fn each_partition_has_its_guid() {
    for sector in [512, 4096] {
        let disk = disk(sector, 128);
        let sector = sector as u32;
        assert_eq!(guid(&disk, sector, 6).as_deref(), Some(DATA_TEXT));
        assert_eq!(guid(&disk, sector, 1).as_deref(), Some("01010101-0101-0101-0101-010101010101"));
        assert_eq!(guid(&disk, sector, 5), Some(Guid([5; 16]).to_string()));
        // Unused, then past the table, then not a partition number.
        for number in [7, 128, 129, u32::MAX, 0] {
            assert_eq!(guid(&disk, sector, number), None, "{number}");
        }
    }
}

#[test]
fn a_guid_is_written_as_linux_and_u_boot_write_it() {
    assert_eq!(Guid(DATA).to_string(), DATA_TEXT);
    // As the UEFI specification lists "Microsoft basic data" and stores it.
    let basic = [0xa2, 0xa0, 0xd0, 0xeb, 0xe5, 0xb9, 0x33, 0x44, 0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99, 0xc7];
    assert_eq!(Guid(basic).to_string(), "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7");
}

#[test]
fn only_the_disks_own_sector_size_reads() {
    assert_eq!(guid(&disk(512, 128), 4096, 6), None);
    assert_eq!(guid(&disk(4096, 128), 512, 6), None);
    for sector in [0, 1, 256, 513, 1000, 1 << 17, u32::MAX] {
        assert_eq!(guid(&disk(512, 128), sector, 6), None, "{sector}");
    }
}

#[test]
fn the_backup_is_read_when_the_primary_does_not_check() {
    let mut disk = disk(512, 128);
    disk[512] = b'X';
    assert_eq!(guid(&disk, 512, 6).as_deref(), Some(DATA_TEXT));
    let last = disk.len() - 512;
    disk[last] = b'X';
    assert_eq!(guid(&disk, 512, 6), None);
}

#[test]
fn a_header_that_does_not_check_gives_none() {
    let good = primary_only(512);
    assert_eq!(guid(&good, 512, 6).as_deref(), Some(DATA_TEXT));

    let mut signature = good.clone();
    signature[512 + 7] = b't';
    seal(&mut signature, 512, 1);
    let mut crc = good.clone();
    crc[512 + HEADER_CRC] ^= 1;
    let mut my_lba = good.clone();
    put64(&mut my_lba, 512 + MY_LBA, 2);
    seal(&mut my_lba, 512, 1);
    for disk in [signature, crc, my_lba] {
        assert_eq!(guid(&disk, 512, 6), None);
    }
    for size in [0, 19, 20, 91, 513, u32::MAX] {
        assert_eq!(guid(&with_field(&good, HEADER_SIZE, size), 512, 6), None, "{size}");
    }
    // A longer header is read whole: its CRC covers the rest of the sector.
    let whole = with_field(&good, HEADER_SIZE, 512);
    assert_eq!(guid(&whole, 512, 6).as_deref(), Some(DATA_TEXT));
    let mut tail = whole;
    tail[1023] = 1;
    assert_eq!(guid(&tail, 512, 6), None);
}

#[test]
fn entries_that_do_not_check_give_none() {
    let good = primary_only(512);
    let mut entry = good.clone();
    entry[1024 + 5 * ENTRY + 16] ^= 1;
    assert_eq!(guid(&entry, 512, 6), None);
    // Unused, but covered.
    let mut unused = good.clone();
    unused[1024 + 100 * ENTRY] = 1;
    assert_eq!(guid(&unused, 512, 6), None);
    let mut crc = good.clone();
    crc[512 + ENTRIES_CRC] ^= 1;
    seal_header_only(&mut crc);
    assert_eq!(guid(&crc, 512, 6), None);
    let mut type_zero = good;
    type_zero[1024 + 5 * ENTRY..1024 + 5 * ENTRY + 16].fill(0);
    seal(&mut type_zero, 512, 1);
    assert_eq!(guid(&type_zero, 512, 6), None);
}

/// The primary header's CRC, for its fields as they are.
fn seal_header_only(disk: &mut [u8]) {
    put32(disk, 512 + HEADER_CRC, 0);
    let crc = crc32fast::hash(&disk[512..512 + 92]);
    put32(disk, 512 + HEADER_CRC, crc);
}

#[test]
fn entry_sizes_and_counts_are_bounded() {
    let good = primary_only(512);
    for size in [0, 1, 64, 127, 129, 192, 1 << 20, 1 << 21, u32::MAX] {
        assert_eq!(guid(&with_field(&good, ENTRY_SIZE, size), 512, 1), None, "size {size}");
    }
    for count in [0, 8193, 1 << 20, u32::MAX] {
        assert_eq!(guid(&with_field(&good, COUNT, count), 512, 1), None, "count {count}");
    }
    // Five entries cover partition 5 and no further.
    let five = with_field(&good, COUNT, 5);
    assert_eq!(guid(&five, 512, 5), Some(Guid([5; 16]).to_string()));
    assert_eq!(guid(&five, 512, 6), None);
    // Entries of 256 bytes: partition 3 is the fifth 128 bytes.
    let mut wide = with_field(&good, COUNT, 64);
    put32(&mut wide, 512 + ENTRY_SIZE, 256);
    seal(&mut wide, 512, 1);
    assert_eq!(guid(&wide, 512, 3), Some(Guid([5; 16]).to_string()));
}

#[test]
fn the_entries_are_at_most_1_mib() {
    // 8192 entries of 128 bytes are the most read; one more is refused.
    let mut disk = disk(512, 8193);
    assert_eq!(guid(&disk, 512, 6), None);
    let len = disk.len();
    disk[len - 512..].fill(0);
    put32(&mut disk, 512 + COUNT, 8192);
    seal(&mut disk, 512, 1);
    assert_eq!(guid(&disk, 512, 6).as_deref(), Some(DATA_TEXT));
    assert_eq!(guid(&disk, 512, 8193), None);
}

#[test]
fn a_short_disk_gives_none() {
    let good = primary_only(512);
    let entries_end = (2 + 128 * ENTRY / 512) * 512;
    for len in [0, 1, 511, 512, 1023, 1024, 1024 + 100, entries_end - 1] {
        assert_eq!(guid(&good[..len], 512, 6), None, "{len}");
    }
    assert_eq!(guid(&good[..entries_end], 512, 6).as_deref(), Some(DATA_TEXT));
}

/// One byte changed anywhere in the primary table, header or entries, leaves the GUID
/// as it was: the change is outside the CRCs, or the backup is read.
#[test]
fn any_byte_changed_in_the_primary_is_survived() {
    let good = disk(512, 128);
    let entries_end = (2 + 128 * ENTRY / 512) * 512;
    for at in (512..1024).chain((1024..entries_end).step_by(37)) {
        let mut disk = good.clone();
        disk[at] ^= 0x5a;
        assert_eq!(guid(&disk, 512, 6).as_deref(), Some(DATA_TEXT), "{at}");
    }
}

/// Random disks, short and long, read with any sector size: none panics.
#[test]
fn random_bytes_are_survived() {
    let mut rng = Rng(1);
    for _ in 0..2000 {
        let disk = rng.some(24 << 10);
        let sector = [0, 512, 1024, 4096, 513, 1 << 16][rng.below(6)];
        let number = [0, 1, 6, 128, u32::MAX][rng.below(5)];
        let _ = guid(&disk, sector, number);
    }
}

/// Fields set to edge and random values and the tables sealed again, so that the
/// reader gets past the CRCs to the bounds: none panics.
#[test]
fn mutated_and_resealed_tables_are_survived() {
    const FIELDS: [(usize, usize); 6] = [(HEADER_SIZE, 4), (MY_LBA, 8), (ENTRIES_LBA, 8), (COUNT, 4), (ENTRY_SIZE, 4), (ENTRIES_CRC, 4)];
    let mut rng = Rng(2);
    for sector in [512, 4096] {
        let good = disk(sector, 128);
        let last = good.len() / sector - 1;
        let values = [0, 1, 2, 19, 20, 91, 92, 127, 128, 256, sector as u64, last as u64, 1 << 20, u32::MAX as u64, u64::MAX];
        for _ in 0..1500 {
            let mut disk = good.clone();
            let lba = [1, last][rng.below(2)];
            for _ in 0..1 + rng.below(3) {
                if rng.below(4) == 0 {
                    let at = rng.below(disk.len());
                    disk[at] = rng.byte();
                } else {
                    let (field, width) = FIELDS[rng.below(FIELDS.len())];
                    let value = if rng.below(3) == 0 { rng.next() } else { values[rng.below(values.len())] };
                    let at = lba * sector + field;
                    disk[at..at + width].copy_from_slice(&value.to_le_bytes()[..width]);
                }
            }
            seal(&mut disk, sector, lba);
            for number in [0, 1, 6, 7, 128, u32::MAX, rng.next() as u32] {
                let _ = guid(&disk, sector as u32, number);
            }
        }
    }
}

/// splitmix64.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn byte(&mut self) -> u8 {
        self.next() as u8
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// Fewer than `max` bytes.
    fn some(&mut self, max: usize) -> Vec<u8> {
        let n = self.below(max);
        (0..n).map(|_| self.byte()).collect()
    }
}
