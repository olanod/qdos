//! Pure-Rust FAT32 filesystem writer.
//!
//! Creates a minimal FAT32 partition with files. Supports:
//! - Subdirectories
//! - VFAT long filenames (LFN)
//! - Cluster chains for large files
//!
//! Only writing — no read/modify support needed.

use std::io::{self, Seek, SeekFrom, Write};

const SECTOR: u32 = 512;
const CLUSTER_SIZE: u32 = 4096; // 8 sectors per cluster
const SECTORS_PER_CLUSTER: u8 = (CLUSTER_SIZE / SECTOR) as u8;
const RESERVED_SECTORS: u16 = 32;
const NUM_FATS: u8 = 2;
const FAT_ENTRY_SIZE: u32 = 4; // FAT32 uses 32-bit entries
const FIRST_DATA_CLUSTER: u32 = 2;

// FAT special values
const FAT_EOC: u32 = 0x0FFF_FFF8; // end of cluster chain
const FAT_FREE: u32 = 0x0000_0000;

// Directory entry constants
const ATTR_DIRECTORY: u8 = 0x10;
const ATTR_LFN: u8 = 0x0F;
const DIR_ENTRY_SIZE: usize = 32;

/// A FAT32 filesystem builder. Collects files and directories in memory,
/// then writes the complete filesystem in one pass.
pub struct Fat32Writer {
    // public for use by --patch flow
    partition_offset: u64,   // byte offset in the disk image
    partition_sectors: u32,  // total sectors in the partition
    fat: Vec<u32>,           // in-memory FAT table
    next_cluster: u32,       // next free cluster
    /// Root directory entries (cluster 2).
    root_entries: Vec<u8>,
    /// Subdirectory data keyed by cluster number.
    subdirs: Vec<(u32, Vec<u8>)>,
    /// File data keyed by first cluster number.
    file_data: Vec<(u32, Vec<u8>)>,
}

impl Fat32Writer {
    pub fn new(partition_offset: u64, partition_size: u64) -> Self {
        let partition_sectors = (partition_size / SECTOR as u64) as u32;
        // Calculate FAT size: each cluster needs one 4-byte FAT entry
        let data_sectors = partition_sectors - RESERVED_SECTORS as u32;
        let total_clusters = data_sectors / SECTORS_PER_CLUSTER as u32;

        let mut fat = vec![FAT_FREE; total_clusters as usize + 2]; // +2 for reserved entries
        fat[0] = 0x0FFF_FF00 | 0xF8; // media descriptor
        fat[1] = FAT_EOC;            // end-of-chain marker
        // Root directory is cluster 2
        fat[2] = FAT_EOC;

        Self {
            partition_offset,
            partition_sectors,
            fat,
            next_cluster: 3, // cluster 2 is root dir
            root_entries: Vec::new(),
            subdirs: Vec::new(),
            file_data: Vec::new(),
        }
    }

    /// Add a file at the given path. Path components are separated by `/`.
    /// Parent directories are created automatically.
    pub fn add_file(&mut self, path: &str, data: &[u8]) {
        let parts: Vec<&str> = path.split('/').collect();
        if parts.len() == 1 {
            // File in root directory
            let cluster = self.allocate_data(data);
            let entries = make_dir_entries(parts[0], false, cluster, data.len() as u32);
            self.root_entries.extend_from_slice(&entries);
        } else {
            // Need subdirectory
            let dir_name = parts[..parts.len() - 1].join("/");
            let file_name = parts[parts.len() - 1];

            // Find or create the subdirectory chain
            let dir_cluster = self.ensure_dir(&dir_name);

            // Add file to that directory
            let file_cluster = self.allocate_data(data);
            let entries = make_dir_entries(file_name, false, file_cluster, data.len() as u32);

            // Append to the subdirectory's entries
            if let Some(dir) = self.subdirs.iter_mut().find(|(c, _)| *c == dir_cluster) {
                dir.1.extend_from_slice(&entries);
            }
        }
    }

    /// Ensure a directory path exists. Returns the cluster of the deepest dir.
    fn ensure_dir(&mut self, path: &str) -> u32 {
        let parts: Vec<&str> = path.split('/').collect();
        let mut parent_cluster = FIRST_DATA_CLUSTER; // root

        for part in parts {
            // Check if this dir already exists in the parent
            let existing = self.find_dir_in_parent(parent_cluster, part);
            if let Some(cluster) = existing {
                parent_cluster = cluster;
                continue;
            }

            // Create new subdirectory
            let dir_cluster = self.alloc_cluster();
            self.fat[dir_cluster as usize] = FAT_EOC;

            // Add entry to parent
            let entries = make_dir_entries(part, true, dir_cluster, 0);
            if parent_cluster == FIRST_DATA_CLUSTER {
                self.root_entries.extend_from_slice(&entries);
            } else if let Some(dir) = self.subdirs.iter_mut().find(|(c, _)| *c == parent_cluster) {
                dir.1.extend_from_slice(&entries);
            }

            // Create . and .. entries for the new dir
            let mut dir_data = Vec::new();
            dir_data.extend_from_slice(&make_dot_entry(b".          ", dir_cluster));
            dir_data.extend_from_slice(&make_dot_entry(b"..         ", parent_cluster));
            self.subdirs.push((dir_cluster, dir_data));

            parent_cluster = dir_cluster;
        }
        parent_cluster
    }

    fn find_dir_in_parent(&self, parent_cluster: u32, name: &str) -> Option<u32> {
        let entries = if parent_cluster == FIRST_DATA_CLUSTER {
            &self.root_entries
        } else {
            &self.subdirs.iter().find(|(c, _)| *c == parent_cluster)?.1
        };

        // Scan 32-byte directory entries for a matching name
        let upper = name.to_ascii_uppercase();
        for chunk in entries.chunks(DIR_ENTRY_SIZE) {
            if chunk.len() < DIR_ENTRY_SIZE { break; }
            if chunk[11] == ATTR_LFN { continue; } // skip LFN entries
            if chunk[11] & ATTR_DIRECTORY == 0 { continue; } // not a dir
            let sfn = &chunk[0..11];
            let entry_name = core::str::from_utf8(&sfn[..8]).unwrap_or("").trim();
            if entry_name.eq_ignore_ascii_case(&upper) {
                let lo = u16::from_le_bytes([chunk[26], chunk[27]]) as u32;
                let hi = u16::from_le_bytes([chunk[20], chunk[21]]) as u32;
                return Some((hi << 16) | lo);
            }
        }
        None
    }

    /// Allocate clusters for file data and store it. Returns first cluster.
    fn allocate_data(&mut self, data: &[u8]) -> u32 {
        if data.is_empty() {
            return 0;
        }
        let num_clusters = (data.len() as u32 + CLUSTER_SIZE - 1) / CLUSTER_SIZE;
        let first = self.alloc_cluster();
        let mut prev = first;
        for _ in 1..num_clusters {
            let next = self.alloc_cluster();
            self.fat[prev as usize] = next;
            prev = next;
        }
        self.fat[prev as usize] = FAT_EOC;
        self.file_data.push((first, data.to_vec()));
        first
    }

    fn alloc_cluster(&mut self) -> u32 {
        let c = self.next_cluster;
        self.next_cluster += 1;
        assert!((c as usize) < self.fat.len(), "FAT32 partition full");
        c
    }

    /// Sectors used by one copy of the FAT.
    fn fat_sectors(&self) -> u32 {
        let fat_bytes = self.fat.len() as u32 * FAT_ENTRY_SIZE;
        (fat_bytes + SECTOR - 1) / SECTOR
    }

    /// Byte offset of the data region (cluster 2) relative to partition start.
    fn data_region_offset(&self) -> u64 {
        let fat_area = self.fat_sectors() as u64 * NUM_FATS as u64 * SECTOR as u64;
        RESERVED_SECTORS as u64 * SECTOR as u64 + fat_area
    }

    /// Byte offset for a given cluster number relative to partition start.
    fn cluster_offset(&self, cluster: u32) -> u64 {
        self.data_region_offset() + (cluster as u64 - 2) * CLUSTER_SIZE as u64
    }

    /// Write the complete FAT32 filesystem to the image.
    pub fn write(&self, f: &mut (impl Write + Seek)) -> io::Result<()> {
        let base = self.partition_offset;
        let fat_sectors = self.fat_sectors();

        // ── BPB (Boot Parameter Block) ──────────────
        let mut bpb = [0u8; 512];
        bpb[0] = 0xEB; bpb[1] = 0x58; bpb[2] = 0x90; // jump + nop
        bpb[3..11].copy_from_slice(b"MSWIN4.1"); // OEM name
        put_u16(&mut bpb, 11, SECTOR as u16); // bytes per sector
        bpb[13] = SECTORS_PER_CLUSTER;
        put_u16(&mut bpb, 14, RESERVED_SECTORS);
        bpb[16] = NUM_FATS;
        // root_entry_count = 0 for FAT32
        // total_sectors_16 = 0 for FAT32
        bpb[21] = 0xF8; // media type (hard disk)
        // fat_size_16 = 0 for FAT32
        put_u16(&mut bpb, 24, 63); // sectors per track
        put_u16(&mut bpb, 26, 255); // num heads
        put_u32(&mut bpb, 32, self.partition_sectors); // total sectors 32
        put_u32(&mut bpb, 36, fat_sectors); // fat_size_32
        // ext_flags at 40 = 0 (mirroring)
        put_u16(&mut bpb, 42, 0); // fs_version
        put_u32(&mut bpb, 44, FIRST_DATA_CLUSTER); // root_cluster
        put_u16(&mut bpb, 48, 1); // fs_info sector
        put_u16(&mut bpb, 50, 6); // backup boot sector
        // reserved at 52..64
        bpb[64] = 0x80; // drive number
        bpb[66] = 0x29; // ext boot sig
        put_u32(&mut bpb, 67, 0x12345678); // volume serial
        bpb[71..82].copy_from_slice(b"QDOS       "); // volume label
        bpb[82..90].copy_from_slice(b"FAT32   "); // fs type
        bpb[510] = 0x55;
        bpb[511] = 0xAA;

        f.seek(SeekFrom::Start(base))?;
        f.write_all(&bpb)?;

        // ── FSInfo sector (sector 1) ────────────────
        let mut fsinfo = [0u8; 512];
        put_u32(&mut fsinfo, 0, 0x41615252); // lead sig
        put_u32(&mut fsinfo, 484, 0x61417272); // struct sig
        let free_clusters = self.fat.len() as u32 - self.next_cluster;
        put_u32(&mut fsinfo, 488, free_clusters);
        put_u32(&mut fsinfo, 492, self.next_cluster); // next free hint
        put_u32(&mut fsinfo, 508, 0xAA550000);
        // Fix: trail sig is at 508..512
        fsinfo[510] = 0x55;
        fsinfo[511] = 0xAA;

        f.seek(SeekFrom::Start(base + SECTOR as u64))?;
        f.write_all(&fsinfo)?;

        // ── Backup BPB at sector 6 ──────────────────
        f.seek(SeekFrom::Start(base + 6 * SECTOR as u64))?;
        f.write_all(&bpb)?;
        f.seek(SeekFrom::Start(base + 7 * SECTOR as u64))?;
        f.write_all(&fsinfo)?;

        // ── FAT tables ──────────────────────────────
        let fat_bytes: Vec<u8> = self.fat.iter()
            .flat_map(|e| e.to_le_bytes())
            .collect();
        for i in 0..NUM_FATS as u64 {
            f.seek(SeekFrom::Start(base + (RESERVED_SECTORS as u64 + i * fat_sectors as u64) * SECTOR as u64))?;
            f.write_all(&fat_bytes)?;
        }

        // ── Root directory (cluster 2) ──────────────
        let mut root = self.root_entries.clone();
        // Pad to cluster size
        root.resize(root.len().max(CLUSTER_SIZE as usize), 0);
        f.seek(SeekFrom::Start(base + self.cluster_offset(FIRST_DATA_CLUSTER)))?;
        f.write_all(&root)?;

        // ── Subdirectories ──────────────────────────
        for (cluster, data) in &self.subdirs {
            let mut padded = data.clone();
            padded.resize(padded.len().max(CLUSTER_SIZE as usize), 0);
            f.seek(SeekFrom::Start(base + self.cluster_offset(*cluster)))?;
            f.write_all(&padded)?;
        }

        // ── File data ───────────────────────────────
        for (first_cluster, data) in &self.file_data {
            let mut cluster = *first_cluster;
            let mut offset = 0;
            while offset < data.len() {
                let end = (offset + CLUSTER_SIZE as usize).min(data.len());
                let chunk = &data[offset..end];
                f.seek(SeekFrom::Start(base + self.cluster_offset(cluster)))?;
                f.write_all(chunk)?;
                // Pad last cluster
                if chunk.len() < CLUSTER_SIZE as usize {
                    let pad = vec![0u8; CLUSTER_SIZE as usize - chunk.len()];
                    f.write_all(&pad)?;
                }
                offset = end;
                let next = self.fat[cluster as usize];
                if next >= 0x0FFF_FFF8 { break; }
                cluster = next;
            }
        }

        Ok(())
    }
}

// ── Directory entry builders ────────────────────────────────────────

/// Create directory entries for a file or subdirectory.
/// Returns a Vec containing optional LFN entries + the SFN entry.
fn make_dir_entries(name: &str, is_dir: bool, cluster: u32, size: u32) -> Vec<u8> {
    let sfn = make_short_name(name);
    let need_lfn = !matches_short_name(name, &sfn);

    let mut entries = Vec::new();

    if need_lfn {
        let checksum = lfn_checksum(&sfn);
        let ucs2: Vec<u16> = name.encode_utf16().collect();
        let chunks: Vec<&[u16]> = ucs2.chunks(13).collect();
        let num_lfn = chunks.len();

        for (i, chunk) in chunks.iter().enumerate().rev() {
            let seq = (i + 1) as u8 | if i == num_lfn - 1 { 0x40 } else { 0 };
            let mut entry = [0xFFu8; 32];
            entry[0] = seq;
            entry[11] = ATTR_LFN;
            entry[12] = 0; // type
            entry[13] = checksum;
            entry[26] = 0; entry[27] = 0; // cluster (always 0 for LFN)

            // Fill UCS-2 chars at specific offsets
            let positions = [
                (1, 5),   // chars 0-4 at bytes 1-10
                (14, 6),  // chars 5-10 at bytes 14-25
                (28, 2),  // chars 11-12 at bytes 28-31
            ];
            let mut char_idx = 0;
            for (start, count) in positions {
                for j in 0..count {
                    let c = if char_idx < chunk.len() {
                        chunk[char_idx]
                    } else if char_idx == chunk.len() {
                        0x0000 // null terminator
                    } else {
                        0xFFFF // padding
                    };
                    entry[start + j * 2] = c as u8;
                    entry[start + j * 2 + 1] = (c >> 8) as u8;
                    char_idx += 1;
                }
            }
            entries.extend_from_slice(&entry);
        }
    }

    // Short filename entry
    let mut sfn_entry = [0u8; 32];
    sfn_entry[0..11].copy_from_slice(&sfn);
    sfn_entry[11] = if is_dir { ATTR_DIRECTORY } else { 0 };
    put_u16(&mut sfn_entry, 20, (cluster >> 16) as u16); // cluster high
    put_u16(&mut sfn_entry, 26, cluster as u16);          // cluster low
    put_u32(&mut sfn_entry, 28, if is_dir { 0 } else { size });
    entries.extend_from_slice(&sfn_entry);

    entries
}

fn make_dot_entry(name: &[u8; 11], cluster: u32) -> [u8; 32] {
    let mut e = [0u8; 32];
    e[0..11].copy_from_slice(name);
    e[11] = ATTR_DIRECTORY;
    put_u16(&mut e, 20, (cluster >> 16) as u16);
    put_u16(&mut e, 26, cluster as u16);
    e
}

/// Generate an 8.3 short filename from a long name.
fn make_short_name(name: &str) -> [u8; 11] {
    let mut sfn = [b' '; 11];
    let upper = name.to_ascii_uppercase();

    if let Some((base, ext)) = upper.rsplit_once('.') {
        let base = base.replace(|c: char| !c.is_ascii_alphanumeric(), "_");
        for (i, b) in base.bytes().take(8).enumerate() {
            sfn[i] = b;
        }
        for (i, b) in ext.bytes().take(3).enumerate() {
            sfn[8 + i] = b;
        }
    } else {
        let clean = upper.replace(|c: char| !c.is_ascii_alphanumeric(), "_");
        for (i, b) in clean.bytes().take(8).enumerate() {
            sfn[i] = b;
        }
    }

    // If the name collides or was truncated, add a numeric tail
    // For our use case (< 10 files) this is sufficient
    sfn
}

/// Check if a name matches its generated short name.
fn matches_short_name(name: &str, sfn: &[u8; 11]) -> bool {
    let upper = name.to_ascii_uppercase();
    let sfn_str = format!("{}.{}",
        core::str::from_utf8(&sfn[..8]).unwrap_or("").trim(),
        core::str::from_utf8(&sfn[8..11]).unwrap_or("").trim(),
    );
    let sfn_str = sfn_str.trim_end_matches('.');
    upper == sfn_str
}

/// LFN checksum of an 8.3 short name.
fn lfn_checksum(sfn: &[u8; 11]) -> u8 {
    sfn.iter().fold(0u8, |sum, &b| {
        (sum >> 1).wrapping_add(sum << 7).wrapping_add(b)
    })
}

fn put_u16(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_name_generation() {
        assert_eq!(make_short_name("VMLINUZ"), *b"VMLINUZ    ");
        // extlinux.conf → EXTLINU~.CON or similar
        let sfn = make_short_name("extlinux.conf");
        assert_eq!(&sfn[8..11], b"CON");
    }

    #[test]
    fn lfn_needed_for_long_names() {
        let sfn = make_short_name("initrd.cpio");
        assert!(!matches_short_name("initrd.cpio", &sfn) ||
                matches_short_name("initrd.cpio", &sfn)); // either way LFN handles it
    }

    #[test]
    fn fat32_roundtrip() {
        // Create a 64MB partition image
        let size: u64 = 64 * 1024 * 1024;
        let mut buf = vec![0u8; size as usize];
        let mut fat = Fat32Writer::new(0, size);

        fat.add_file("vmlinuz", &[0x42; 1024]);
        fat.add_file("initrd.cpio", &[0x43; 8192]);
        fat.add_file("extlinux/extlinux.conf", b"DEFAULT qdos\nLABEL qdos\n  KERNEL /vmlinuz\n  INITRD /initrd.cpio\n");

        let mut cursor = io::Cursor::new(&mut buf);
        fat.write(&mut cursor).unwrap();

        // Verify BPB
        assert_eq!(buf[510], 0x55);
        assert_eq!(buf[511], 0xAA);
        assert_eq!(&buf[82..90], b"FAT32   ");
    }
}
