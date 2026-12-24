//! The partitions of a disk's GUID partition table (UEFI 2.10, 5.3), and the unique GUID
//! of one: Linux lists it in the partition's uevent as `PARTUUID` only since 6.13.
//!
//! The disk can be any drive plugged in: every field is checked before it is used, the
//! entries are read only once their size is known to be at most 1 MiB, and whatever does
//! not check gives no GUID. As Linux does with `gpt` on its command line, the backup
//! table at the disk's last sector is read when the primary one does not check.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::{
    fmt,
    io::{Read, Seek, SeekFrom},
};

const SIGNATURE: &[u8; 8] = b"EFI PART";
/// The header's size in revision 1.0, the least a header can have.
const HEADER_MIN: usize = 92;
/// The most bytes of entries read: 64 times the usual 128 entries of 128 bytes.
const ENTRIES_MAX: u64 = 1 << 20;
/// The largest logical sector read.
const SECTOR_MAX: u64 = 1 << 16;

/// A GUID in GPT's byte order: its first three fields little-endian, the rest as written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Guid(pub [u8; 16]);

impl fmt::Display for Guid {
    /// As Linux and U-Boot write it: lowercase `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`.
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let [a0, a1, a2, a3, b0, b1, c0, c1, d0, d1, e @ ..] = self.0;
        let (a, b, c) = (u32::from_le_bytes([a0, a1, a2, a3]), u16::from_le_bytes([b0, b1]), u16::from_le_bytes([c0, c1]));
        write!(f, "{a:08x}-{b:04x}-{c:04x}-{d0:02x}{d1:02x}-")?;
        e.iter().try_for_each(|x| write!(f, "{x:02x}"))
    }
}

/// The unique GUID of partition `number`, counted from 1 as Linux's `PARTN`, in the GPT
/// of `disk`, whose logical sectors are `sector` bytes. `None` if neither table checks,
/// or if the entry is past the table's end or unused.
pub fn partition_guid(mut disk: impl Read + Seek, sector: u32, number: u32) -> Option<Guid> {
    let sector = u64::from(sector);
    if !sector.is_power_of_two() || !(512..=SECTOR_MAX).contains(&sector) {
        return None;
    }
    let last = (disk.seek(SeekFrom::End(0)).ok()? / sector).checked_sub(1)?;
    let (entries, size) = [1, last].into_iter().find_map(|lba| table(&mut disk, sector, lba))?;
    let entry = entries.chunks_exact(usize::try_from(size).ok()?).nth(usize::try_from(number.checked_sub(1)?).ok()?)?;
    let (kind, rest) = entry.split_first_chunk::<16>()?;
    (*kind != [0; 16]).then_some(Guid(*rest.first_chunk()?))
}

/// A partition; `last` is a sector of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Partition {
    pub kind: Guid,
    pub name: String,
    pub first: u64,
    pub last: u64,
}

/// The partitions of a disk that qdboot laid out, with sectors of 512 bytes, from the
/// primary table or, if a write of that was cut short, from the backup whose header is at
/// one of `backups`. A disk whose first sector is not a GPT's own (a protective MBR) has
/// none: another tool laid it out since, which can leave a backup behind.
pub fn partitions(mut disk: impl Read + Seek, backups: &[u64]) -> Option<Vec<Partition>> {
    const PROTECTIVE: u8 = 0xEE;
    let mbr = read_at(&mut disk, 0, 512)?;
    if *mbr.get(450)? != PROTECTIVE || mbr.get(510..)? != [0x55, 0xAA] {
        return None;
    }
    let mut headers = [1].iter().chain(backups);
    let (entries, size) = headers.find_map(|&lba| table(&mut disk, 512, lba))?;
    let used = entries.chunks_exact(usize::try_from(size).ok()?).filter(|entry| !entry.starts_with(&[0; 16]));
    used.map(|entry| {
        let units = entry.get(56..128)?.chunks_exact(2).map_while(|unit| match unit {
            [0, 0] => None,
            [low, high] => Some(u16::from_le_bytes([*low, *high])),
            _ => None,
        });
        Some(Partition {
            kind: Guid(*entry.first_chunk()?),
            name: char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect(),
            first: le64(entry, 32)?,
            last: le64(entry, 40)?,
        })
    })
    .collect()
}

/// The entries of the table whose header is at `lba`, and the size of one, if the header
/// and the entries check.
fn table(disk: &mut (impl Read + Seek), sector: u64, lba: u64) -> Option<(Vec<u8>, u32)> {
    let header = read_at(disk, lba.checked_mul(sector)?, sector)?;
    let size = usize::try_from(le32(&header, 12)?).ok()?;
    // Over `size` bytes, its own CRC taken as zero; a size past the sector has no range.
    let crc = crc32(header.get(..16)?.iter().chain(&[0; 4]).chain(header.get(20..size)?));
    let (count, entry) = (le32(&header, 80)?, le32(&header, 84)?);
    let len = u64::from(count) * u64::from(entry);
    let valid = header.get(..8)? == SIGNATURE
        && size >= HEADER_MIN
        && crc == le32(&header, 16)?
        && le64(&header, 24)? == lba
        && entry >= 128
        && entry % 128 == 0
        && len <= ENTRIES_MAX;
    if !valid {
        return None;
    }
    let entries = read_at(disk, le64(&header, 72)?.checked_mul(sector)?, len)?;
    (crc32(&entries) == le32(&header, 88)?).then_some((entries, entry))
}

fn read_at(disk: &mut (impl Read + Seek), at: u64, len: u64) -> Option<Vec<u8>> {
    disk.seek(SeekFrom::Start(at)).ok()?;
    let mut bytes = vec![0; usize::try_from(len).ok()?];
    disk.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

fn le64(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

/// CRC-32 (IEEE): reflected, polynomial `0xEDB88320`. Bitwise: a table is a few KiB.
fn crc32<'a>(bytes: impl IntoIterator<Item = &'a u8>) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}
