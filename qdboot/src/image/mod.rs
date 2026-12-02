//! Disk image builder: assembles a GPT-partitioned raw image with a FAT32
//! boot partition containing the kernel, initrd, and device trees, and an
//! empty btrfs root partition.
//!
//! The output is a single `.img` file that can be:
//! - Flashed to an SD card: `dd if=qdos.img of=/dev/sdX bs=4M`
//! - Booted in QEMU: `qemu-system-aarch64 -drive file=qdos.img,if=virtio,format=raw`
//! - Used as a container rootfs (OCI bundle)

mod fat32;
mod gpt;

use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use crate::target::Target;
use gpt::GptLayout;
use fat32::Fat32Writer;

const SECTOR: u64 = 512;
const DEFAULT_DISK_SIZE: u64 = 1024 * 1024 * 1024; // 1 GB
const BOOT_PARTITION_SIZE: u64 = 512 * 1024 * 1024; // 512 MB (fits ~300MB initrd + kernel + dtbs)
/// The label the daemon mounts as the root filesystem (`ROOT_LABEL` in `system/src/hw/storage.rs`).
const ROOT_LABEL: &str = "qdos";

/// A disk image under construction.
pub struct DiskImage {
    file: BufWriter<File>,
    gpt: GptLayout,
    fat: Fat32Writer,

}

impl DiskImage {
    /// Create a new disk image file at `path`.
    pub fn create(path: &Path, target: &Target, size: Option<u64>) -> io::Result<Self> {
        let disk_size = size.unwrap_or(DEFAULT_DISK_SIZE);
        let boot_start_lba = target.boot_part_start();

        let gpt = GptLayout::new(disk_size, boot_start_lba, BOOT_PARTITION_SIZE);
        let fat = Fat32Writer::new(
            boot_start_lba * SECTOR,
            BOOT_PARTITION_SIZE,
        );

        // Create the image file, pre-sized
        let file = File::create(path)?;
        file.set_len(disk_size)?;
        let file = BufWriter::with_capacity(1024 * 1024, file);

        Ok(Self { file, gpt, fat })
    }

    /// Add a file to the boot partition.
    pub fn add_boot_file(&mut self, path: &str, data: &[u8]) {
        self.fat.add_file(path, data);
    }

    /// Write raw firmware data at a specific byte offset (before partition 1).
    pub fn embed_firmware(&mut self, data: &[u8], offset: u64) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.write_all(data)
    }

    /// Write all structures and finalize the image.
    pub fn finalize(mut self) -> io::Result<()> {
        // Write GPT (MBR + primary header + entries + backup)
        self.gpt.write(&mut self.file)?;
        // Write FAT32 boot partition
        self.fat.write(&mut self.file)?;
        self.file.flush()?;
        let (offset, size) = self.gpt.data_range();
        btrfs::format(self.file.get_ref(), offset, size, ROOT_LABEL)
    }
}

/// Create a FAT32 writer for a boot partition at the given byte offset.
/// Used by `--patch` to update the boot partition in an existing image.
pub fn fat32_for_boot(partition_offset: u64) -> Fat32Writer {
    Fat32Writer::new(partition_offset, BOOT_PARTITION_SIZE)
}

/// Generate extlinux.conf for U-Boot.
pub fn extlinux_conf(target: &Target) -> String {
    let kernel = target.kernel_filename();
    let cmdline = target.cmdline();
    let mut conf = format!(
        "DEFAULT qdos\n\
         TIMEOUT 1\n\
         \n\
         LABEL qdos\n\
         \tKERNEL /{kernel}\n\
         \tINITRD /initrd.cpio\n\
         \tAPPEND {cmdline}\n"
    );
    if let Some(dtb) = target.dtb_path() {
        conf.push_str(&format!("\tFDT /{dtb}\n"));
    }
    conf
}
