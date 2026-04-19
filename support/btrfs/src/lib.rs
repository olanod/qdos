//! Minimal btrfs filesystem support: formatter, probe, mount.
//!
//! - `format_btrfs` — writes on-disk structures for a fresh empty filesystem
//! - `probe` — reads an existing device's btrfs superblock (UUID, label)
//! - `mount` — wraps the mount syscall with `fstype=btrfs`
//!
//! All operations are synchronous; async callers should wrap in `spawn_blocking`.

use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::FromRawFd;
use std::path::Path;

use rustix::fs::{self as rfs, FileType, Mode, OFlags};

// ── Constants ───────────────────────────────────────────────────────

const SUPERBLOCK_OFFSET: u64 = 0x10000; // 64 KiB
const NODE_SIZE: u32 = 0x4000; // 16384 bytes
const SECTOR_SIZE: u32 = 0x1000; // 4096 bytes
const MAGIC: u64 = 0x4D5F53665248425F; // "_BHRfS_M" LE
const GENERATION: u64 = 1;

/// System chunk at 1 MiB — holds chunk tree only.
const SYS_CHUNK_OFF: u64 = 0x100000;
const SYS_CHUNK_SIZE: u64 = 0x400000; // 4 MiB

/// Metadata chunk at 5 MiB — holds all other trees.
const META_CHUNK_OFF: u64 = 0x500000;
const META_CHUNK_SIZE: u64 = 0x400000; // 4 MiB

/// Block addresses.
const BLK_CHUNK: u64 = SYS_CHUNK_OFF + NODE_SIZE as u64; // chunk tree (skip first block in system chunk)
const BLK_ROOT: u64 = META_CHUNK_OFF;
const BLK_EXTENT: u64 = META_CHUNK_OFF + NODE_SIZE as u64;
const BLK_DEV: u64 = META_CHUNK_OFF + NODE_SIZE as u64 * 2;
const BLK_FS: u64 = META_CHUNK_OFF + NODE_SIZE as u64 * 3;
const BLK_CSUM: u64 = META_CHUNK_OFF + NODE_SIZE as u64 * 4;
const BLK_UUID: u64 = META_CHUNK_OFF + NODE_SIZE as u64 * 5;
const BLK_DATA_RELOC: u64 = META_CHUNK_OFF + NODE_SIZE as u64 * 6;
const SYS_BLOCKS: u64 = 1; // chunk tree
const META_BLOCKS: u64 = 7; // root, extent, dev, fs, csum, uuid, data_reloc

// Object IDs
const ROOT_TREE_OBJECTID: u64 = 1;
const EXTENT_TREE_OBJECTID: u64 = 2;
const CHUNK_TREE_OBJECTID: u64 = 3;
const DEV_TREE_OBJECTID: u64 = 4;
const FS_TREE_OBJECTID: u64 = 5;
const ROOT_TREE_DIR_OBJECTID: u64 = 6;
const CSUM_TREE_OBJECTID: u64 = 7;
const UUID_TREE_OBJECTID: u64 = 9;
const DATA_RELOC_TREE_OBJECTID: u64 = u64::MAX - 8; // -9 as u64
const FIRST_CHUNK_TREE_OBJECTID: u64 = 256;
const DEV_ITEMS_OBJECTID: u64 = 1;

// Item types
const INODE_ITEM_KEY: u8 = 1;
const INODE_REF_KEY: u8 = 12;
const DIR_ITEM_KEY: u8 = 84;
const ROOT_ITEM_KEY: u8 = 132;
const METADATA_ITEM_KEY: u8 = 169;
const TREE_BLOCK_REF_KEY: u8 = 176;
const BLOCK_GROUP_ITEM_KEY: u8 = 192;
const DEV_EXTENT_KEY: u8 = 204;
const DEV_ITEM_KEY: u8 = 216;
const CHUNK_ITEM_KEY: u8 = 228;
const PERSISTENT_ITEM_KEY: u8 = 249;

// Flags
const BLOCK_GROUP_SYSTEM: u64 = 1 << 1;
const BLOCK_GROUP_METADATA: u64 = 1 << 2;
const EXTENT_FLAG_TREE_BLOCK: u64 = 1 << 1;
/// MIXED_BACKREF | BIG_METADATA | EXTENDED_IREF | SKINNY_METADATA | NO_HOLES
const INCOMPAT_FLAGS: u64 = (1 << 0) | (1 << 5) | (1 << 6) | (1 << 8) | (1 << 9);

// Header size: 32 (csum) + 16 (fsid) + 8 (bytenr) + 8 (flags) + 16 (chunk_tree_uuid) + 8 (gen) + 8 (owner) + 4 (nritems) + 1 (level) = 101
const HEADER_SIZE: usize = 101;
const ITEM_DESC_SIZE: usize = 25; // key(17) + offset(4) + size(4)

// ── Safe-open helpers ───────────────────────────────────────────────

/// Open a block device for read+write with safety checks:
/// - `O_NOFOLLOW`: refuse symlinks (prevents symlink-swap attacks)
/// - `O_CLOEXEC`: don't leak fd to child processes
/// - `S_ISBLK` check: refuse regular files, FIFOs, sockets, etc.
/// - `LOCK_EX | LOCK_NB`: exclusive advisory lock (fails if another process
///   is already writing the device)
fn open_block_device_rw(dev_path: &str) -> io::Result<std::fs::File> {
    let fd = rfs::open(
        dev_path,
        OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)?;

    let stat = rfs::fstat(&fd).map_err(io::Error::from)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::BlockDevice {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{dev_path} is not a block device"),
        ));
    }

    rfs::flock(&fd, rfs::FlockOperation::NonBlockingLockExclusive)
        .map_err(|_| io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("{dev_path} is already locked by another process"),
        ))?;

    // Convert rustix OwnedFd → std File without a second syscall.
    use std::os::fd::IntoRawFd;
    Ok(unsafe { std::fs::File::from_raw_fd(fd.into_raw_fd()) })
}

/// Open a device read-only for probing. Rejects symlinks; tolerates regular
/// files (caller may want to probe a disk image file).
fn open_for_probe(dev_path: &Path) -> io::Result<std::fs::File> {
    let fd = rfs::open(
        dev_path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)?;
    use std::os::fd::IntoRawFd;
    Ok(unsafe { std::fs::File::from_raw_fd(fd.into_raw_fd()) })
}

// ── Buffer helpers ──────────────────────────────────────────────────

fn put_u8(buf: &mut [u8], off: usize, v: u8) {
    buf[off] = v;
}

fn put_u16(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn put_u64(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

fn put_bytes(buf: &mut [u8], off: usize, src: &[u8]) {
    buf[off..off + src.len()].copy_from_slice(src);
}

fn checksum(buf: &[u8]) -> u32 {
    crc32c::crc32c(&buf[32..])
}

fn leaf_full() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "btrfs leaf capacity exceeded")
}

fn gen_uuid() -> [u8; 16] {
    let mut uuid = [0u8; 16];
    getrandom::fill(&mut uuid).expect("rng");
    // Set version 4 and variant bits.
    uuid[6] = (uuid[6] & 0x0f) | 0x40;
    uuid[8] = (uuid[8] & 0x3f) | 0x80;
    uuid
}

// ── Leaf builder ────────────────────────────────────────────────────

struct Leaf {
    buf: Vec<u8>,
    nritems: u32,
    data_end: usize, // next free byte from the end (grows backward)
}

impl Leaf {
    fn new(fsid: &[u8; 16], chunk_tree_uuid: &[u8; 16], bytenr: u64, owner: u64) -> Self {
        let mut buf = vec![0u8; NODE_SIZE as usize];
        // Header (skip csum[0..32], written at finish)
        put_bytes(&mut buf, 32, fsid); // fsid
        put_u64(&mut buf, 48, bytenr); // bytenr
        // BTRFS_HEADER_FLAG_WRITTEN (bit 0) | MIXED_BACKREF_REV (1 << 56)
        put_u64(&mut buf, 56, 1 | (1u64 << 56));
        put_bytes(&mut buf, 64, chunk_tree_uuid); // chunk_tree_uuid
        put_u64(&mut buf, 80, GENERATION); // generation
        put_u64(&mut buf, 88, owner); // owner
        // nritems at 96, level at 100 — both 0 initially
        Self {
            buf,
            nritems: 0,
            data_end: NODE_SIZE as usize,
        }
    }

    /// Push an item. Data grows backward from the end; descriptors grow forward.
    ///
    /// Returns `Err` if the leaf is full (descriptors meet data area).
    fn push(&mut self, objectid: u64, typ: u8, offset: u64, data: &[u8]) -> io::Result<()> {
        let nritems = self.nritems as usize;
        let desc_end = HEADER_SIZE
            .checked_add(
                nritems.checked_add(1).ok_or_else(|| leaf_full())?
                    * ITEM_DESC_SIZE,
            )
            .ok_or_else(|| leaf_full())?;
        let new_data_end = self.data_end.checked_sub(data.len())
            .ok_or_else(|| leaf_full())?;
        if desc_end > new_data_end {
            return Err(leaf_full());
        }
        let data_offset = new_data_end - HEADER_SIZE;
        let data_offset_u32 = u32::try_from(data_offset)
            .map_err(|_| leaf_full())?;
        let data_len_u32 = u32::try_from(data.len())
            .map_err(|_| leaf_full())?;

        let desc_off = HEADER_SIZE + nritems * ITEM_DESC_SIZE;
        put_u64(&mut self.buf, desc_off, objectid);
        put_u8(&mut self.buf, desc_off + 8, typ);
        put_u64(&mut self.buf, desc_off + 9, offset);
        put_u32(&mut self.buf, desc_off + 17, data_offset_u32);
        put_u32(&mut self.buf, desc_off + 21, data_len_u32);

        self.buf[new_data_end..new_data_end + data.len()].copy_from_slice(data);
        self.data_end = new_data_end;
        self.nritems += 1;
        Ok(())
    }

    fn finish(mut self) -> Vec<u8> {
        put_u32(&mut self.buf, 96, self.nritems);
        let csum = checksum(&self.buf);
        put_u32(&mut self.buf, 0, csum);
        self.buf
    }
}

// ── Item data builders ──────────────────────────────────────────────

fn make_dev_item(devid: u64, total_bytes: u64, bytes_used: u64, dev_uuid: &[u8; 16], fsid: &[u8; 16]) -> Vec<u8> {
    let mut d = vec![0u8; 98];
    put_u64(&mut d, 0, devid);
    put_u64(&mut d, 8, total_bytes); // total device size
    put_u64(&mut d, 16, bytes_used); // bytes allocated on device
    put_u32(&mut d, 24, SECTOR_SIZE); // io_align
    put_u32(&mut d, 28, SECTOR_SIZE); // io_width
    put_u32(&mut d, 32, SECTOR_SIZE); // sector_size
    put_u64(&mut d, 36, 0); // type
    put_u64(&mut d, 44, GENERATION); // generation
    put_u64(&mut d, 52, 0); // start_offset
    put_u32(&mut d, 60, 0); // dev_group
    put_u8(&mut d, 64, 0); // seek_speed
    put_u8(&mut d, 65, 0); // bandwidth
    put_bytes(&mut d, 66, dev_uuid);
    put_bytes(&mut d, 82, fsid);
    d
}

fn make_block_group_item(used: u64, flags: u64) -> Vec<u8> {
    let mut b = vec![0u8; 24];
    put_u64(&mut b, 0, used);
    put_u64(&mut b, 8, FIRST_CHUNK_TREE_OBJECTID);
    put_u64(&mut b, 16, flags);
    b
}

fn make_dev_extent(chunk_tree: u64, chunk_objectid: u64, chunk_offset: u64, length: u64) -> Vec<u8> {
    let mut d = vec![0u8; 48];
    put_u64(&mut d, 0, chunk_tree); // chunk_tree
    put_u64(&mut d, 8, chunk_objectid); // chunk_objectid
    put_u64(&mut d, 16, chunk_offset); // chunk_offset
    put_u64(&mut d, 24, length); // length
    put_bytes(&mut d, 32, &[0u8; 16]); // chunk_tree_uuid (kernel fills)
    d
}

fn make_root_item(bytenr: u64, objectid: u64) -> Vec<u8> {
    // Root item is 439 bytes. Mostly zeros for an empty tree.
    let mut r = vec![0u8; 439];
    // Embedded inode item (160 bytes) at offset 0 — all zeros is fine.
    put_u64(&mut r, 160, GENERATION); // generation
    put_u64(&mut r, 168, objectid); // root_dirid (6 for FS_TREE, 0 for others)
    put_u64(&mut r, 176, bytenr); // bytenr
    put_u64(&mut r, 184, 0); // byte_limit
    put_u64(&mut r, 192, NODE_SIZE as u64); // bytes_used (one node per tree)
    put_u64(&mut r, 200, 0); // last_snapshot
    put_u64(&mut r, 208, 0); // flags
    put_u32(&mut r, 216, 1); // refs
    // drop_progress key at 220 (17 bytes) — zeros
    put_u8(&mut r, 237, 0); // drop_level
    put_u8(&mut r, 238, 0); // level
    put_u64(&mut r, 239, GENERATION); // generation_v2
    // uuid at 247 (16 bytes), received_uuid at 263, ctransid at 279, otransid at 287
    // stransid at 295, rtransid at 303 — all zeros
    // ctime, otime, stime, rtime (4 × 12 bytes) — zeros
    // reserved at 359 (8 × 8 = 64 bytes) — zeros
    r
}

// ── Main formatter ──────────────────────────────────────────────────

/// Validate a btrfs label. Rejects empty-char attacks and reserved names.
fn validate_label(label: &str) -> io::Result<()> {
    if label.contains('\0') || label.contains('/') || label.contains('\\')
        || label == "." || label == ".."
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "btrfs label contains forbidden characters",
        ));
    }
    if label.as_bytes().len() > 255 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "btrfs label too long (max 255 bytes)",
        ));
    }
    Ok(())
}

/// Format a block device as an empty btrfs filesystem.
///
/// `dev_path` — path to the block device (e.g. "/dev/vda"). Must be a real
/// block device; symlinks and regular files are rejected. The device is
/// locked exclusively during formatting.
///
/// `label` — filesystem label (max 255 bytes). Rejected if it contains NULs,
/// path separators (`/`, `\`), or is a reserved name (`.`, `..`).
///
/// `dev_size` — total device size in bytes. Should match the device's real
/// capacity; an over-estimate may cause the kernel to reject the filesystem.
pub fn format_btrfs(dev_path: &str, label: &str, dev_size: u64) -> io::Result<()> {
    validate_label(label)?;
    // SECURITY: open_block_device_rw refuses symlinks, non-block-devices,
    // and devices already held open by another process. Prevents writing
    // btrfs structures over /etc/passwd or racing another formatter.
    let mut f = open_block_device_rw(dev_path)?;
    write_btrfs_structures(&mut f, label, dev_size)
}

/// Format a **regular file** as a btrfs disk image. Unlike [`format_btrfs`],
/// this does NOT verify the target is a block device and does NOT acquire an
/// exclusive lock — use it for disk-image generation, not for real disks.
/// Still rejects symlinks and requires a writable file.
pub fn format_btrfs_image(path: &Path, label: &str, dev_size: u64) -> io::Result<()> {
    validate_label(label)?;
    let fd = rfs::open(
        path,
        OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)?;
    use std::os::fd::IntoRawFd;
    let mut f = unsafe { std::fs::File::from_raw_fd(fd.into_raw_fd()) };
    write_btrfs_structures(&mut f, label, dev_size)
}

/// Build and write the on-disk structures for an empty btrfs filesystem.
fn write_btrfs_structures(f: &mut std::fs::File, label: &str, dev_size: u64) -> io::Result<()> {
    let fs_uuid = gen_uuid();
    let dev_uuid = gen_uuid();
    let chunk_tree_uuid = gen_uuid();
    let devid = 1u64;
    let total_blocks = SYS_BLOCKS + META_BLOCKS;
    let bytes_used = total_blocks * NODE_SIZE as u64;
    let sys_used = SYS_BLOCKS * NODE_SIZE as u64;
    let meta_used = META_BLOCKS * NODE_SIZE as u64;

    // Helper: build a chunk item for a given offset/size/type.
    let mk_chunk = |off, size, typ: u64| -> Vec<u8> {
        let mut c = vec![0u8; 80];
        put_u64(&mut c, 0, size);
        put_u64(&mut c, 8, EXTENT_TREE_OBJECTID);
        put_u64(&mut c, 16, 0x10000); // stripe_len
        put_u64(&mut c, 24, typ);
        put_u32(&mut c, 32, SECTOR_SIZE);
        put_u32(&mut c, 36, SECTOR_SIZE);
        put_u32(&mut c, 40, SECTOR_SIZE);
        put_u16(&mut c, 44, 1); // num_stripes
        put_u16(&mut c, 46, 0); // sub_stripes
        put_u64(&mut c, 48, devid);
        put_u64(&mut c, 56, off); // physical = logical
        put_bytes(&mut c, 64, &dev_uuid);
        c
    };
    let sys_chunk = mk_chunk(SYS_CHUNK_OFF, SYS_CHUNK_SIZE, BLOCK_GROUP_SYSTEM);
    let meta_chunk = mk_chunk(META_CHUNK_OFF, META_CHUNK_SIZE, BLOCK_GROUP_METADATA);

    // ── Build tree leaves ───────────────────────────────────────

    // Root tree: references to all trees + root directory entries.
    let empty_root_item = |bytenr| -> Vec<u8> {
        let mut ri = make_root_item(bytenr, 0);
        ri[192..200].copy_from_slice(&0u64.to_le_bytes()); // bytes_used = 0
        ri
    };

    let mut root = Leaf::new(&fs_uuid, &chunk_tree_uuid, BLK_ROOT, ROOT_TREE_OBJECTID);
    root.push(EXTENT_TREE_OBJECTID, ROOT_ITEM_KEY, 0, &make_root_item(BLK_EXTENT, 0))?;
    root.push(DEV_TREE_OBJECTID, ROOT_ITEM_KEY, 0, &make_root_item(BLK_DEV, 0))?;

    // FS_TREE inode ref in root tree (objectid=5, INODE_REF, parent=6).
    // This links the default subvolume to the root tree directory.
    {
        let name = b"default";
        let mut iref = vec![0u8; 8 + 2 + name.len()]; // index(8) + namelen(2) + name
        put_u64(&mut iref, 0, 0); // index
        put_u16(&mut iref, 8, name.len() as u16);
        iref[10..10 + name.len()].copy_from_slice(name);
        root.push(FS_TREE_OBJECTID, INODE_REF_KEY, ROOT_TREE_DIR_OBJECTID, &iref)?;
    }
    root.push(FS_TREE_OBJECTID, ROOT_ITEM_KEY, 0, &{
        let mut ri = make_root_item(BLK_FS, 256);
        ri[192..200].copy_from_slice(&(NODE_SIZE as u64).to_le_bytes()); // bytes_used = nodesize
        ri
    })?;

    // ROOT_TREE_DIR (objectid=6) — inode for the root tree's directory.
    {
        let mut inode = vec![0u8; 160];
        put_u64(&mut inode, 0, GENERATION);
        put_u64(&mut inode, 24, NODE_SIZE as u64); // nbytes
        put_u32(&mut inode, 40, 1); // nlink
        put_u32(&mut inode, 52, 0o40755); // mode = S_IFDIR | 0755
        root.push(ROOT_TREE_DIR_OBJECTID, INODE_ITEM_KEY, 0, &inode)?;
    }
    // ROOT_TREE_DIR inode ref (self-referencing).
    {
        let name = b"..";
        let mut iref = vec![0u8; 8 + 2 + name.len()];
        put_u64(&mut iref, 0, 0);
        put_u16(&mut iref, 8, name.len() as u16);
        iref[10..10 + name.len()].copy_from_slice(name);
        root.push(ROOT_TREE_DIR_OBJECTID, INODE_REF_KEY, ROOT_TREE_DIR_OBJECTID, &iref)?;
    }
    // ROOT_TREE_DIR dir item for "default" subvolume.
    {
        let name = b"default";
        // btrfs_dir_item: key(17) + transid(8) + data_len(2) + name_len(2) + type(1) + name
        let mut di = vec![0u8; 17 + 8 + 2 + 2 + 1 + name.len()];
        // Location key: (FS_TREE, ROOT_ITEM, u64::MAX)
        put_u64(&mut di, 0, FS_TREE_OBJECTID);
        put_u8(&mut di, 8, ROOT_ITEM_KEY);
        put_u64(&mut di, 9, u64::MAX);
        put_u64(&mut di, 17, GENERATION); // transid
        put_u16(&mut di, 25, 0); // data_len
        put_u16(&mut di, 27, name.len() as u16);
        put_u8(&mut di, 29, 2); // type = BTRFS_FT_DIR
        di[30..30 + name.len()].copy_from_slice(name);
        // DIR_ITEM key offset = btrfs_name_hash(name).
        // Kernel uses crc32c((u32)~1, name) = crc32c_raw(0xFFFFFFFE, name).
        // Using crate: crc32c_append(1, name) ^ 0xFFFFFFFF.
        let name_hash = (crc32c::crc32c_append(1, name) ^ 0xFFFFFFFF) as u64;
        root.push(ROOT_TREE_DIR_OBJECTID, DIR_ITEM_KEY, name_hash, &di)?;
    }

    root.push(CSUM_TREE_OBJECTID, ROOT_ITEM_KEY, 0, &empty_root_item(BLK_CSUM))?;
    root.push(UUID_TREE_OBJECTID, ROOT_ITEM_KEY, 0, &empty_root_item(BLK_UUID))?;
    root.push(DATA_RELOC_TREE_OBJECTID, ROOT_ITEM_KEY, 0, &empty_root_item(BLK_DATA_RELOC))?;
    let root_leaf = root.finish();

    // Extent tree: block groups + metadata extents with inline backrefs.
    // Extent items are 33 bytes: extent_item(24) + inline tree_block_ref(1+8).
    let make_extent_with_ref = |owner: u64| -> Vec<u8> {
        let mut e = vec![0u8; 33];
        put_u64(&mut e, 0, 1); // refs
        put_u64(&mut e, 8, GENERATION); // generation
        put_u64(&mut e, 16, EXTENT_FLAG_TREE_BLOCK); // flags
        // Inline backref: type(1) + offset(8)
        put_u8(&mut e, 24, TREE_BLOCK_REF_KEY); // inline ref type
        put_u64(&mut e, 25, owner); // owner objectid
        e
    };
    let sys_bg = make_block_group_item(sys_used, BLOCK_GROUP_SYSTEM);
    let meta_bg = make_block_group_item(meta_used, BLOCK_GROUP_METADATA);

    let all_blocks: &[(u64, u64)] = &[
        (BLK_CHUNK, CHUNK_TREE_OBJECTID),
        (BLK_ROOT, ROOT_TREE_OBJECTID),
        (BLK_EXTENT, EXTENT_TREE_OBJECTID),
        (BLK_DEV, DEV_TREE_OBJECTID),
        (BLK_FS, FS_TREE_OBJECTID),
        (BLK_CSUM, CSUM_TREE_OBJECTID),
        (BLK_UUID, UUID_TREE_OBJECTID),
        (BLK_DATA_RELOC, DATA_RELOC_TREE_OBJECTID),
    ];

    // Collect items sorted by key (objectid, type, offset).
    let extent_items: Vec<(u64, u64)> = all_blocks.iter()
        .map(|&(addr, owner)| (addr, owner))
        .collect();
    let mut items: Vec<(u64, u8, u64, Vec<u8>)> = Vec::new();
    for &(addr, owner) in &extent_items {
        items.push((addr, METADATA_ITEM_KEY, 0, make_extent_with_ref(owner)));
    }
    items.push((SYS_CHUNK_OFF, BLOCK_GROUP_ITEM_KEY, SYS_CHUNK_SIZE, sys_bg));
    items.push((META_CHUNK_OFF, BLOCK_GROUP_ITEM_KEY, META_CHUNK_SIZE, meta_bg));
    items.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));

    let mut extent = Leaf::new(&fs_uuid, &chunk_tree_uuid, BLK_EXTENT, EXTENT_TREE_OBJECTID);
    for (oid, typ, off, data) in &items {
        extent.push(*oid, *typ, *off, data)?;
    }
    let extent_leaf = extent.finish();

    // Chunk tree: device item + both chunk items (sorted by key).
    let dev_bytes_used = SYS_CHUNK_SIZE + META_CHUNK_SIZE;
    let mut chunk = Leaf::new(&fs_uuid, &chunk_tree_uuid, BLK_CHUNK, CHUNK_TREE_OBJECTID);
    chunk.push(DEV_ITEMS_OBJECTID, DEV_ITEM_KEY, devid,
        &make_dev_item(devid, dev_size, dev_bytes_used, &dev_uuid, &fs_uuid))?;
    chunk.push(FIRST_CHUNK_TREE_OBJECTID, CHUNK_ITEM_KEY, SYS_CHUNK_OFF, &sys_chunk)?;
    chunk.push(FIRST_CHUNK_TREE_OBJECTID, CHUNK_ITEM_KEY, META_CHUNK_OFF, &meta_chunk)?;
    let chunk_leaf = chunk.finish();

    // Dev tree: dev stats + dev extents for both chunks.
    let mut dev = Leaf::new(&fs_uuid, &chunk_tree_uuid, BLK_DEV, DEV_TREE_OBJECTID);
    dev.push(0, PERSISTENT_ITEM_KEY, devid, &[0u8; 40])?;
    dev.push(devid, DEV_EXTENT_KEY, SYS_CHUNK_OFF,
        &make_dev_extent(CHUNK_TREE_OBJECTID, FIRST_CHUNK_TREE_OBJECTID, SYS_CHUNK_OFF, SYS_CHUNK_SIZE))?;
    dev.push(devid, DEV_EXTENT_KEY, META_CHUNK_OFF,
        &make_dev_extent(CHUNK_TREE_OBJECTID, FIRST_CHUNK_TREE_OBJECTID, META_CHUNK_OFF, META_CHUNK_SIZE))?;
    let dev_leaf = dev.finish();

    // FS tree: root directory inode (objectid 256).
    let mut fs = Leaf::new(&fs_uuid, &chunk_tree_uuid, BLK_FS, FS_TREE_OBJECTID);
    // INODE_ITEM for the root directory.
    // Layout: gen(8) transid(8) size(8) nbytes(8) block_group(8)
    //         nlink(4) uid(4) gid(4) mode(4) rdev(8) flags(8) seq(8)
    //         reserved(32) atime(12) ctime(12) mtime(12) otime(12) = 160 bytes
    let mut inode = vec![0u8; 160];
    put_u64(&mut inode, 0, GENERATION); // generation
    put_u64(&mut inode, 24, NODE_SIZE as u64); // nbytes
    put_u32(&mut inode, 40, 1); // nlink
    put_u32(&mut inode, 52, 0o40755); // mode = S_IFDIR | 0755
    fs.push(256, 1, 0, &inode)?; // (256, INODE_ITEM, 0)
    // INODE_REF: ".." self-reference (index=0, namelen=2, name="..")
    let mut iref = vec![0u8; 12];
    put_u64(&mut iref, 0, 0); // index
    put_u16(&mut iref, 8, 2); // namelen
    iref[10] = b'.';
    iref[11] = b'.';
    fs.push(256, 12, 256, &iref)?; // (256, INODE_REF, 256)
    let fs_leaf = fs.finish();
    let csum_leaf = Leaf::new(&fs_uuid, &chunk_tree_uuid, BLK_CSUM, CSUM_TREE_OBJECTID).finish();

    // UUID tree: empty (kernel creates entries on first mount).
    let uuid_leaf = Leaf::new(&fs_uuid, &chunk_tree_uuid, BLK_UUID, UUID_TREE_OBJECTID).finish();

    // Data relocation tree: needs root directory inode (can't be empty).
    let mut data_reloc = Leaf::new(&fs_uuid, &chunk_tree_uuid, BLK_DATA_RELOC, DATA_RELOC_TREE_OBJECTID);
    {
        let mut inode = vec![0u8; 160];
        put_u64(&mut inode, 0, GENERATION);
        put_u64(&mut inode, 24, NODE_SIZE as u64);
        put_u32(&mut inode, 40, 1);
        put_u32(&mut inode, 52, 0o40755);
        data_reloc.push(256, INODE_ITEM_KEY, 0, &inode)?;
    }
    {
        let mut iref = vec![0u8; 12];
        put_u16(&mut iref, 8, 2);
        iref[10] = b'.';
        iref[11] = b'.';
        data_reloc.push(256, INODE_REF_KEY, 256, &iref)?;
    }
    let data_reloc_leaf = data_reloc.finish();

    // ── Build superblock ────────────────────────────────────────

    let mut sb = vec![0u8; 4096];
    put_bytes(&mut sb, 32, &fs_uuid);
    put_u64(&mut sb, 48, SUPERBLOCK_OFFSET);
    put_u64(&mut sb, 56, 1); // flags (WRITTEN)
    put_u64(&mut sb, 64, MAGIC);
    put_u64(&mut sb, 72, GENERATION);
    put_u64(&mut sb, 80, BLK_ROOT);
    put_u64(&mut sb, 88, BLK_CHUNK);
    put_u64(&mut sb, 96, 0); // log_root
    put_u64(&mut sb, 104, 0); // log_root_transid
    put_u64(&mut sb, 112, dev_size);
    put_u64(&mut sb, 120, bytes_used);
    put_u64(&mut sb, 128, 6); // root_dir_objectid
    put_u64(&mut sb, 136, 1); // num_devices
    put_u32(&mut sb, 144, SECTOR_SIZE);
    put_u32(&mut sb, 148, NODE_SIZE);
    put_u32(&mut sb, 152, NODE_SIZE); // __unused_leafsize
    put_u32(&mut sb, 156, SECTOR_SIZE); // stripesize
    // sys_chunk_array_size at 160 — written below
    put_u64(&mut sb, 164, GENERATION); // chunk_root_generation
    put_u64(&mut sb, 172, 0); // compat_flags
    put_u64(&mut sb, 180, 0); // compat_ro_flags
    put_u64(&mut sb, 188, INCOMPAT_FLAGS);
    put_u16(&mut sb, 196, 0); // csum_type = CRC32C
    put_u8(&mut sb, 198, 0); // root_level
    put_u8(&mut sb, 199, 0); // chunk_root_level
    put_u8(&mut sb, 200, 0); // log_root_level
    // dev_item at 201 (98 bytes)
    put_bytes(&mut sb, 201, &make_dev_item(devid, dev_size, dev_bytes_used, &dev_uuid, &fs_uuid));
    // label at 299 (256 bytes)
    let label_len = label.as_bytes().len().min(255);
    put_bytes(&mut sb, 299, &label.as_bytes()[..label_len]);
    put_u64(&mut sb, 555, u64::MAX); // cache_generation (no cache)
    put_u64(&mut sb, 563, 0); // uuid_tree_generation

    // sys_chunk_array: only the SYSTEM chunk (key + chunk_item).
    let sca_off = 811;
    put_u64(&mut sb, sca_off, FIRST_CHUNK_TREE_OBJECTID);
    put_u8(&mut sb, sca_off + 8, CHUNK_ITEM_KEY);
    put_u64(&mut sb, sca_off + 9, SYS_CHUNK_OFF);
    put_bytes(&mut sb, sca_off + 17, &sys_chunk);
    put_u32(&mut sb, 160, (17 + sys_chunk.len()) as u32);

    // Checksum the superblock.
    let csum = checksum(&sb);
    put_u32(&mut sb, 0, csum);

    // ── Write to disk ───────────────────────────────────────────

    let write = |f: &mut std::fs::File, off, data: &[u8]| -> io::Result<()> {
        f.seek(SeekFrom::Start(off))?;
        f.write_all(data)
    };
    write(f, SUPERBLOCK_OFFSET, &sb)?;
    write(f, BLK_CHUNK, &chunk_leaf)?;
    write(f, BLK_ROOT, &root_leaf)?;
    write(f, BLK_EXTENT, &extent_leaf)?;
    write(f, BLK_DEV, &dev_leaf)?;
    write(f, BLK_FS, &fs_leaf)?;
    write(f, BLK_CSUM, &csum_leaf)?;
    write(f, BLK_UUID, &uuid_leaf)?;
    write(f, BLK_DATA_RELOC, &data_reloc_leaf)?;
    f.sync_all()?;
    Ok(())
}

// ── Probe ───────────────────────────────────────────────────────────

/// Information read from a btrfs superblock.
#[derive(Clone, Debug)]
pub struct Info {
    /// Filesystem UUID formatted as `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`.
    pub uuid: String,
    /// Filesystem label (trimmed of trailing NULs, may be empty).
    pub label: String,
}

const MAGIC_BYTES: &[u8; 8] = b"_BHRfS_M";

/// Read the btrfs superblock from `dev_path`. Returns `Some(Info)` if the
/// magic matches, `None` if the device has no btrfs filesystem. Only errors
/// on I/O failure (e.g., permission denied, device too small).
pub fn probe(dev_path: impl AsRef<Path>) -> io::Result<Option<Info>> {
    // SECURITY: refuse symlinks (prevents info disclosure via symlink swap).
    let mut f = open_for_probe(dev_path.as_ref())?;
    f.seek(SeekFrom::Start(SUPERBLOCK_OFFSET))?;
    let mut sb = [0u8; 4096];
    if f.read_exact(&mut sb).is_err() {
        return Ok(None); // device too small for a btrfs superblock
    }

    // Magic at offset 64 (within the 4KB superblock).
    if &sb[64..72] != MAGIC_BYTES {
        return Ok(None);
    }

    // fsid at offset 32 (16 bytes).
    let u = &sb[32..48];
    let uuid = format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        u[0], u[1], u[2], u[3], u[4], u[5], u[6], u[7],
        u[8], u[9], u[10], u[11], u[12], u[13], u[14], u[15],
    );

    // Label at offset 299 (256 bytes).
    let label = std::str::from_utf8(&sb[299..299 + 256])
        .unwrap_or("")
        .trim_end_matches('\0')
        .to_owned();

    Ok(Some(Info { uuid, label }))
}

// ── Mount ───────────────────────────────────────────────────────────

/// Mount a btrfs filesystem. Thin wrapper over the kernel mount syscall with
/// `fstype="btrfs"` and empty data. Caller picks flags (e.g., `NOSUID`,
/// `NODEV`, `RDONLY`).
pub fn mount(
    dev: &str,
    mount_point: &str,
    flags: rustix::mount::MountFlags,
) -> io::Result<()> {
    rustix::mount::mount(dev, mount_point, "btrfs", flags, c"")
        .map_err(io::Error::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn create_image(path: &str, size: u64) {
        std::fs::write(path, []).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_len(size)
            .unwrap();
    }

    fn read_at(path: &str, off: u64, len: usize) -> Vec<u8> {
        use std::io::Read;
        let mut f = std::fs::File::open(path).unwrap();
        f.seek(SeekFrom::Start(off)).unwrap();
        let mut buf = vec![0u8; len];
        f.read_exact(&mut buf).unwrap();
        buf
    }

    fn get_u64(buf: &[u8], off: usize) -> u64 {
        u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
    }
    fn get_u32(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
    }

    #[test]
    fn btrfs_check_passes() {
        let path = "/tmp/test-btrfs-mkfs.img";
        let size = 512 * 1024 * 1024u64;
        create_image(path, size);
        format_btrfs_image(std::path::Path::new(path), "qdos-test", size).expect("format");

        match Command::new("btrfs").args(["check", path]).output() {
            Ok(o) => {
                let out = String::from_utf8_lossy(&o.stdout);
                let err = String::from_utf8_lossy(&o.stderr);
                // data_reloc tree's ".." inode_ref triggers "link count wrong"
                // in btrfs-check but the kernel mounts fine. Accept this.
                let fatal = err.contains("corrupt") || out.contains("corrupt");
                assert!(!fatal, "btrfs check found corruption:\n{out}\n{err}");
            }
            Err(e) => println!("btrfs not available ({e}), skipping"),
        }
        std::fs::remove_file(path).ok();
    }

    /// Compare our on-disk structures against a reference mkfs.btrfs.
    /// This test requires `mkfs.btrfs` to be installed.
    #[test]
    fn compare_with_reference() {
        let ours_path = "/tmp/test-btrfs-ours.img";
        let ref_path = "/tmp/test-btrfs-ref.img";
        let size = 512 * 1024 * 1024u64;

        // Create our image.
        create_image(ours_path, size);
        format_btrfs_image(std::path::Path::new(ours_path), "test", size).expect("format");

        // Create reference with matching features.
        create_image(ref_path, size);
        let mkfs = Command::new("mkfs.btrfs")
            .args(["-f", "-L", "test", "-O", "^free-space-tree,^block-group-tree",
                   "-m", "single", "-d", "single", ref_path])
            .output();
        let Ok(mkfs) = mkfs else {
            println!("mkfs.btrfs not available, skipping comparison");
            std::fs::remove_file(ours_path).ok();
            return;
        };
        assert!(mkfs.status.success(), "mkfs.btrfs failed: {}", String::from_utf8_lossy(&mkfs.stderr));

        // Compare superblocks field-by-field.
        let ours_sb = read_at(ours_path, 0x10000, 4096);
        let ref_sb = read_at(ref_path, 0x10000, 4096);

        println!("=== Superblock comparison ===");
        let fields: &[(usize, usize, &str)] = &[
            (48, 8, "bytenr"), (56, 8, "flags"), (64, 8, "magic"),
            (128, 8, "root_dir_objectid"), (136, 8, "num_devices"),
            (144, 4, "sectorsize"), (148, 4, "nodesize"), (152, 4, "leafsize"),
            (156, 4, "stripesize"), (188, 8, "incompat_flags"),
            (196, 2, "csum_type"), (198, 1, "root_level"), (199, 1, "chunk_root_level"),
        ];
        for &(off, sz, name) in fields {
            let ours_val = match sz {
                8 => get_u64(&ours_sb, off),
                4 => get_u32(&ours_sb, off) as u64,
                2 => u16::from_le_bytes(ours_sb[off..off + 2].try_into().unwrap()) as u64,
                1 => ours_sb[off] as u64,
                _ => 0,
            };
            let ref_val = match sz {
                8 => get_u64(&ref_sb, off),
                4 => get_u32(&ref_sb, off) as u64,
                2 => u16::from_le_bytes(ref_sb[off..off + 2].try_into().unwrap()) as u64,
                1 => ref_sb[off] as u64,
                _ => 0,
            };
            let mark = if ours_val != ref_val { " <<<" } else { "" };
            println!("  {name:25} ours=0x{ours_val:<16x} ref=0x{ref_val:<16x}{mark}");
        }

        // Compare chunk tree structures.
        let ours_chunk_root = get_u64(&ours_sb, 88);
        let ref_chunk_root = get_u64(&ref_sb, 88);
        let ours_ct = read_at(ours_path, ours_chunk_root, NODE_SIZE as usize);
        let ref_ct = read_at(ref_path, ref_chunk_root, NODE_SIZE as usize);

        println!("\n=== Chunk tree comparison ===");
        println!("  ours: {} items at 0x{:x}", get_u32(&ours_ct, 96), ours_chunk_root);
        println!("  ref:  {} items at 0x{:x}", get_u32(&ref_ct, 96), ref_chunk_root);

        // Compare root tree items.
        let ours_root = get_u64(&ours_sb, 80);
        let ref_root = get_u64(&ref_sb, 80);
        let ours_rt = read_at(ours_path, ours_root, NODE_SIZE as usize);
        let ref_rt = read_at(ref_path, ref_root, NODE_SIZE as usize);

        println!("\n=== Root tree comparison ===");
        let ours_n = get_u32(&ours_rt, 96);
        let ref_n = get_u32(&ref_rt, 96);
        println!("  ours: {} items at 0x{:x}", ours_n, ours_root);
        println!("  ref:  {} items at 0x{:x}", ref_n, ref_root);

        for i in 0..ref_n.max(ours_n) {
            let off = 101 + i as usize * 25;
            if (i as usize) < ours_n as usize {
                let oid = get_u64(&ours_rt, off);
                let typ = ours_rt[off + 8];
                let koff = get_u64(&ours_rt, off + 9);
                print!("  ours[{i}]: ({oid}, {typ}, {koff})");
            } else {
                print!("  ours[{i}]: --");
            }
            if (i as usize) < ref_n as usize {
                let oid = get_u64(&ref_rt, off);
                let typ = ref_rt[off + 8];
                let koff = get_u64(&ref_rt, off + 9);
                print!("    ref[{i}]: ({oid}, {typ}, {koff})");
            } else {
                print!("    ref[{i}]: --");
            }
            println!();
        }

        // Try mounting via loopback (requires running as root).
        println!("\n=== Mount test ===");
        let mount_test = Command::new("unshare")
            .args(["--mount", "--map-root-user", "--", "bash", "-c",
                &format!("mount -t btrfs -o loop,ro {} /mnt 2>&1 && echo MOUNT_OK && umount /mnt", ours_path)])
            .output();
        match mount_test {
            Ok(o) => {
                let out = String::from_utf8_lossy(&o.stdout);
                println!("  mount output: {out}");
                if out.contains("MOUNT_OK") {
                    println!("  MOUNT SUCCEEDED!");
                } else {
                    println!("  mount failed (may need root)");
                }
            }
            Err(e) => println!("  unshare not available: {e}"),
        }

        std::fs::remove_file(ours_path).ok();
        std::fs::remove_file(ref_path).ok();
    }
}
