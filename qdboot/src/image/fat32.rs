//! Pure-Rust FAT32 filesystem writer.
//!
//! Creates a minimal FAT32 partition with files. Supports:
//! - Subdirectories
//! - VFAT long filenames (LFN)
//! - Cluster chains for large files and directories
//!
//! Only writing — no read/modify support needed.

use std::io::{self, Seek, SeekFrom, Write};

const SECTOR: u32 = 512;
const RESERVED_SECTORS: u16 = 32;
const NUM_FATS: u8 = 2;
const FAT_ENTRY_SIZE: u32 = 4; // FAT32 uses 32-bit entries
const FIRST_DATA_CLUSTER: u32 = 2;
/// Fewer clusters than this make readers take the volume for FAT12/16.
const MIN_CLUSTERS: u32 = 65525;
const LABEL: &[u8; 11] = b"QDOS       ";

// FAT special values
const FAT_EOC: u32 = 0x0FFF_FFF8; // end of cluster chain
const FAT_FREE: u32 = 0x0000_0000;

// Directory entry constants
const ATTR_VOLUME_ID: u8 = 0x08;
const ATTR_DIRECTORY: u8 = 0x10;
const ATTR_LFN: u8 = 0x0F;

/// A FAT32 filesystem builder. Collects files and directories in memory,
/// then writes the complete filesystem in one pass. Its bytes do not depend on
/// where the partition sits, so one volume can be written at several offsets.
pub struct Fat32Writer {
    partition_sectors: u32,  // total sectors in the partition
    cluster_size: u32,
    fat_sectors: u32,        // sectors of one FAT copy
    fat: Vec<u32>,           // in-memory FAT table, one entry per data cluster + 2
    next_cluster: u32,       // next free cluster
    /// Directories; the root is first.
    dirs: Vec<Dir>,
    /// File contents and the clusters that hold them.
    files: Vec<(Vec<u32>, Vec<u8>)>,
}

struct Dir {
    /// Path from the root, `""` for the root itself.
    path: String,
    clusters: Vec<u32>,
    entries: Vec<u8>,
    short_names: Vec<[u8; 11]>,
}

impl Fat32Writer {
    pub fn new(partition_size: u64) -> io::Result<Self> {
        let partition_sectors = u32::try_from(partition_size / SECTOR as u64)
            .map_err(|_| io::Error::other("partition too large for FAT32"))?;
        // The cluster sizes `mkfs.fat -F 32` picks.
        let cluster_size: u32 = match partition_size.div_ceil(1 << 20) {
            0..=260 => 512,
            261..=8192 => 4096,
            8193..=16384 => 8192,
            16385..=32768 => 16384,
            _ => 32768,
        };
        let sectors_per_cluster = cluster_size / SECTOR;
        // Sized as if the FATs took no room, which leaves a few entries spare.
        let data_sectors = partition_sectors.saturating_sub(RESERVED_SECTORS as u32);
        let fat_entries = data_sectors / sectors_per_cluster + 2;
        let fat_sectors = (fat_entries * FAT_ENTRY_SIZE).div_ceil(SECTOR);
        let clusters = data_sectors.saturating_sub(NUM_FATS as u32 * fat_sectors) / sectors_per_cluster;
        if clusters < MIN_CLUSTERS {
            return Err(io::Error::other(format!(
                "a {} MiB partition is too small for FAT32: {clusters} clusters of {cluster_size} \
                 bytes, at least {MIN_CLUSTERS} needed",
                partition_size >> 20
            )));
        }

        let mut fat = vec![FAT_FREE; clusters as usize + 2]; // +2 for reserved entries
        fat[0] = 0x0FFF_FF00 | 0xF8; // media descriptor
        fat[1] = FAT_EOC;            // end-of-chain marker
        // Root directory is cluster 2
        fat[2] = FAT_EOC;

        let mut label = [0u8; 32];
        label[..11].copy_from_slice(LABEL);
        label[11] = ATTR_VOLUME_ID;
        let root = Dir {
            path: String::new(),
            clusters: vec![FIRST_DATA_CLUSTER],
            entries: label.to_vec(),
            short_names: Vec::new(),
        };

        Ok(Self {
            partition_sectors,
            cluster_size,
            fat_sectors,
            fat,
            next_cluster: 3, // cluster 2 is root dir
            dirs: vec![root],
            files: Vec::new(),
        })
    }

    /// Add a file at the given path. Path components are separated by `/`.
    /// Parent directories are created automatically. Fails when the partition is full.
    pub fn add_file(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
        let (dir, name) = match path.rsplit_once('/') {
            Some((dir, name)) => (self.ensure_dir(dir)?, name),
            None => (0, path),
        };
        let cluster = self.allocate_data(data)?;
        self.add_entry(dir, name, false, cluster, data.len() as u32)
    }

    /// Ensure a directory path exists. Returns the index of the deepest dir.
    fn ensure_dir(&mut self, path: &str) -> io::Result<usize> {
        let mut parent = 0;
        let mut end = 0;
        for part in path.split('/') {
            end += part.len();
            let prefix = &path[..end];
            end += 1; // the `/`
            if let Some(dir) = self.dirs.iter().position(|d| d.path == prefix) {
                parent = dir;
                continue;
            }

            let cluster = self.alloc_cluster()?;
            self.fat[cluster as usize] = FAT_EOC;
            self.add_entry(parent, part, true, cluster, 0)?;

            // `..` of a directory in the root points at cluster 0.
            let parent_cluster = if parent == 0 { 0 } else { self.dirs[parent].clusters[0] };
            let mut entries = Vec::new();
            entries.extend_from_slice(&make_dot_entry(b".          ", cluster));
            entries.extend_from_slice(&make_dot_entry(b"..         ", parent_cluster));
            self.dirs.push(Dir {
                path: prefix.to_owned(),
                clusters: vec![cluster],
                entries,
                short_names: Vec::new(),
            });
            parent = self.dirs.len() - 1;
        }
        Ok(parent)
    }

    /// Appends the entries for `name` to directory `dir`, growing its cluster chain as needed.
    fn add_entry(&mut self, dir: usize, name: &str, is_dir: bool, cluster: u32, size: u32) -> io::Result<()> {
        let sfn = unique_short_name(name, &self.dirs[dir].short_names);
        self.dirs[dir].short_names.push(sfn);
        let entries = make_dir_entries(name, &sfn, is_dir, cluster, size);
        self.dirs[dir].entries.extend_from_slice(&entries);
        while self.dirs[dir].entries.len() > self.dirs[dir].clusters.len() * self.cluster_size as usize {
            let next = self.alloc_cluster()?;
            let last = *self.dirs[dir].clusters.last().unwrap();
            self.fat[last as usize] = next;
            self.fat[next as usize] = FAT_EOC;
            self.dirs[dir].clusters.push(next);
        }
        Ok(())
    }

    /// Allocate clusters for file data and store it. Returns first cluster.
    fn allocate_data(&mut self, data: &[u8]) -> io::Result<u32> {
        if data.is_empty() {
            return Ok(0);
        }
        let clusters: Vec<u32> = (0..data.len().div_ceil(self.cluster_size as usize))
            .map(|_| self.alloc_cluster())
            .collect::<io::Result<_>>()?;
        for pair in clusters.windows(2) {
            self.fat[pair[0] as usize] = pair[1];
        }
        self.fat[*clusters.last().unwrap() as usize] = FAT_EOC;
        let first = clusters[0];
        self.files.push((clusters, data.to_vec()));
        Ok(first)
    }

    fn alloc_cluster(&mut self) -> io::Result<u32> {
        let cluster = self.next_cluster;
        if cluster as usize >= self.fat.len() {
            return Err(io::Error::other(format!(
                "the files do not fit the {} MiB FAT32 partition",
                self.partition_sectors as u64 * SECTOR as u64 >> 20
            )));
        }
        self.next_cluster += 1;
        Ok(cluster)
    }

    /// The bytes [`Self::write`] covers: everything after them stays as it was.
    pub fn used(&self) -> u64 {
        self.cluster_offset(self.next_cluster)
    }

    /// Byte offset for a given cluster number relative to partition start.
    fn cluster_offset(&self, cluster: u32) -> u64 {
        let data_region = (RESERVED_SECTORS as u64 + NUM_FATS as u64 * self.fat_sectors as u64)
            * SECTOR as u64;
        data_region + (cluster as u64 - 2) * self.cluster_size as u64
    }

    /// Writes `data` to `clusters`, zero-filling the rest of the last one.
    fn write_chain(&self, f: &mut (impl Write + Seek), base: u64, clusters: &[u32], data: &[u8]) -> io::Result<()> {
        let mut buf = vec![0u8; self.cluster_size as usize];
        let chunks = data.chunks(buf.len()).chain(std::iter::repeat(&[][..]));
        for (&cluster, chunk) in clusters.iter().zip(chunks) {
            buf[..chunk.len()].copy_from_slice(chunk);
            buf[chunk.len()..].fill(0);
            f.seek(SeekFrom::Start(base + self.cluster_offset(cluster)))?;
            f.write_all(&buf)?;
        }
        Ok(())
    }

    /// Writes the complete filesystem to `f`, starting at byte `base`.
    pub fn write(&self, f: &mut (impl Write + Seek), base: u64) -> io::Result<()> {
        // ── BPB (Boot Parameter Block) ──────────────
        let mut bpb = [0u8; 512];
        bpb[0] = 0xEB; bpb[1] = 0x58; bpb[2] = 0x90; // jump + nop
        bpb[3..11].copy_from_slice(b"MSWIN4.1"); // OEM name
        put_u16(&mut bpb, 11, SECTOR as u16); // bytes per sector
        bpb[13] = (self.cluster_size / SECTOR) as u8;
        put_u16(&mut bpb, 14, RESERVED_SECTORS);
        bpb[16] = NUM_FATS;
        // root_entry_count = 0 for FAT32
        // total_sectors_16 = 0 for FAT32
        bpb[21] = 0xF8; // media type (hard disk)
        // fat_size_16 = 0 for FAT32
        put_u16(&mut bpb, 24, 63); // sectors per track
        put_u16(&mut bpb, 26, 255); // num heads
        put_u32(&mut bpb, 32, self.partition_sectors); // total sectors 32
        put_u32(&mut bpb, 36, self.fat_sectors); // fat_size_32
        // ext_flags at 40 = 0 (mirroring)
        put_u16(&mut bpb, 42, 0); // fs_version
        put_u32(&mut bpb, 44, FIRST_DATA_CLUSTER); // root_cluster
        put_u16(&mut bpb, 48, 1); // fs_info sector
        put_u16(&mut bpb, 50, 6); // backup boot sector
        // reserved at 52..64
        bpb[64] = 0x80; // drive number
        bpb[66] = 0x29; // ext boot sig
        put_u32(&mut bpb, 67, 0x12345678); // volume serial
        bpb[71..82].copy_from_slice(LABEL);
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
        put_u32(&mut fsinfo, 508, 0xAA550000); // trail sig

        f.seek(SeekFrom::Start(base + SECTOR as u64))?;
        f.write_all(&fsinfo)?;

        // ── Backup BPB at sector 6 ──────────────────
        f.seek(SeekFrom::Start(base + 6 * SECTOR as u64))?;
        f.write_all(&bpb)?;
        f.seek(SeekFrom::Start(base + 7 * SECTOR as u64))?;
        f.write_all(&fsinfo)?;

        // ── FAT tables ──────────────────────────────
        let mut fat_bytes: Vec<u8> = self.fat.iter()
            .flat_map(|e| e.to_le_bytes())
            .collect();
        fat_bytes.resize((self.fat_sectors * SECTOR) as usize, 0);
        for i in 0..NUM_FATS as u64 {
            f.seek(SeekFrom::Start(base + (RESERVED_SECTORS as u64 + i * self.fat_sectors as u64) * SECTOR as u64))?;
            f.write_all(&fat_bytes)?;
        }

        for dir in &self.dirs {
            self.write_chain(f, base, &dir.clusters, &dir.entries)?;
        }
        for (clusters, data) in &self.files {
            self.write_chain(f, base, clusters, data)?;
        }
        Ok(())
    }
}

// ── Directory entry builders ────────────────────────────────────────

/// Create directory entries for a file or subdirectory.
/// Returns a Vec containing optional LFN entries + the SFN entry.
fn make_dir_entries(name: &str, sfn: &[u8; 11], is_dir: bool, cluster: u32, size: u32) -> Vec<u8> {
    let need_lfn = !matches_short_name(name, sfn);

    let mut entries = Vec::new();

    if need_lfn {
        let checksum = lfn_checksum(sfn);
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
    sfn_entry[0..11].copy_from_slice(sfn);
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

/// The 8.3 short name for `name`, with a `~N` tail if another entry in the
/// directory already has it.
fn unique_short_name(name: &str, taken: &[[u8; 11]]) -> [u8; 11] {
    let plain = make_short_name(name);
    let base_len = plain[..8].iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
    let tailed = (1..).map(|n| {
        let tail = format!("~{n}");
        let mut sfn = plain;
        let at = base_len.min(8 - tail.len());
        sfn[at..8].fill(b' ');
        sfn[at..at + tail.len()].copy_from_slice(tail.as_bytes());
        sfn
    });
    std::iter::once(plain)
        .chain(tailed)
        .find(|sfn| !taken.contains(sfn))
        .unwrap()
}

/// Generate an 8.3 short filename from a long name: upper case, `_` for every
/// character but letters and digits, cut to eight and three.
fn make_short_name(name: &str) -> [u8; 11] {
    let clean = |part: &str| part.to_ascii_uppercase().replace(|c: char| !c.is_ascii_alphanumeric(), "_");
    let (base, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let mut sfn = [b' '; 11];
    for (slot, b) in sfn[..8].iter_mut().zip(clean(base).bytes()) {
        *slot = b;
    }
    for (slot, b) in sfn[8..].iter_mut().zip(clean(ext).bytes()) {
        *slot = b;
    }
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
    use std::{fs::File, io::Read, path::Path, process::Command};

    #[test]
    fn short_name_generation() {
        assert_eq!(make_short_name("VMLINUZ"), *b"VMLINUZ    ");
        assert_eq!(make_short_name("vmlinuz-virt"), *b"VMLINUZ_   ");
        assert_eq!(make_short_name("naïve.d+b"), *b"NA_VE   D_B");
        // extlinux.conf → EXTLINU~.CON or similar
        let sfn = make_short_name("extlinux.conf");
        assert_eq!(&sfn[8..11], b"CON");
    }

    #[test]
    fn short_name_collisions_get_a_tail() {
        let first = unique_short_name("imx8mq-librem5-r3.dtb", &[]);
        assert_eq!(&first, b"IMX8MQ_LDTB");
        let mut taken = vec![first];
        for n in 1..=10 {
            let sfn = unique_short_name("imx8mq-librem5-r4.dtb", &taken);
            assert!(!taken.contains(&sfn));
            taken.push(sfn);
            assert_eq!(&sfn[8..], b"DTB", "{n}");
        }
        assert_eq!(&taken[1], b"IMX8MQ~1DTB");
        assert_eq!(&taken[10], b"IMX8M~10DTB");
    }

    #[test]
    fn fat32_roundtrip() {
        // Create a 64MB partition image
        let size: u64 = 64 * 1024 * 1024;
        let mut buf = vec![0u8; size as usize];
        let mut fat = Fat32Writer::new(size).unwrap();

        fat.add_file("vmlinuz", &[0x42; 1024]).unwrap();
        fat.add_file("initrd.cpio", &[0x43; 8192]).unwrap();
        fat.add_file("extlinux/extlinux.conf", b"DEFAULT qdos\nLABEL qdos\n  KERNEL /vmlinuz\n  INITRD /initrd.cpio\n").unwrap();

        let mut cursor = io::Cursor::new(&mut buf);
        fat.write(&mut cursor, 0).unwrap();

        // Verify BPB
        assert_eq!(buf[510], 0x55);
        assert_eq!(buf[511], 0xAA);
        assert_eq!(&buf[82..90], b"FAT32   ");
    }

    #[test]
    fn too_small_for_fat32() {
        assert!(Fat32Writer::new(0).is_err());
        assert!(Fat32Writer::new(32 << 20).is_err());
        assert!(Fat32Writer::new(33 << 20).is_ok());
    }

    #[test]
    fn a_full_partition_is_an_error() {
        let mut fat = Fat32Writer::new(33 << 20).unwrap();
        fat.add_file("fits", &vec![0; 16 << 20]).unwrap();
        let full = fat.add_file("dir/too-much", &vec![0; 17 << 20]).unwrap_err();
        assert_eq!(full.to_string(), "the files do not fit the 33 MiB FAT32 partition");
    }

    /// Writes a boot partition of `mib` MiB and checks it with `fsck.fat`.
    fn check_volume(mib: u64) {
        let size = mib << 20;
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../target/fat32-{mib}mib.img"));
        let file = File::create(&path).unwrap();
        file.set_len(size).unwrap();

        let mut fat = Fat32Writer::new(size).unwrap();
        let kernel: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        fat.add_file("vmlinuz-virt", &kernel).unwrap();
        fat.add_file("initrd.cpio", &[0x43; 8192]).unwrap();
        fat.add_file("extlinux/extlinux.conf", b"DEFAULT qdos\n").unwrap();
        // More entries than a 512-byte directory cluster holds, with colliding short names.
        for n in 0..40 {
            fat.add_file(&format!("dtbs-lts/freescale/imx8mq-librem5-r{n}.dtb"), &[n; 100]).unwrap();
        }
        let mut out = io::BufWriter::new(file);
        fat.write(&mut out, 0).unwrap();
        out.flush().unwrap();

        let mut bpb = [0u8; 512];
        File::open(&path).unwrap().read_exact(&mut bpb).unwrap();
        let u16_at = |o: usize| u16::from_le_bytes([bpb[o], bpb[o + 1]]) as u32;
        let u32_at = |o: usize| u32::from_le_bytes(bpb[o..o + 4].try_into().unwrap());
        let spc = bpb[13] as u32;
        let clusters = (u32_at(32) - u16_at(14) - bpb[16] as u32 * u32_at(36)) / spc;
        println!("{mib} MiB: {clusters} clusters of {} bytes", spc * SECTOR);
        assert!(clusters >= MIN_CLUSTERS, "{mib} MiB: only {clusters} clusters");

        match Command::new("/usr/bin/fsck.fat").arg("-n").arg(&path).output() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => println!("SKIP: no /usr/bin/fsck.fat"),
            result => {
                let fsck = result.unwrap();
                let report = String::from_utf8_lossy(&fsck.stdout);
                println!("{report}");
                assert!(fsck.status.success(), "fsck.fat on {mib} MiB: {report}");
            }
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn fsck_64_mib() {
        check_volume(64);
    }

    #[test]
    fn fsck_256_mib() {
        check_volume(256);
    }

    #[test]
    fn fsck_512_mib() {
        check_volume(512);
    }

    #[test]
    fn fsck_2_gib() {
        check_volume(2048);
    }
}
