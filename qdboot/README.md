# qdboot

`qdboot` creates bootable qdOS disk images. It fetches the Alpine Linux
packages a board needs, packs the system binary into an initrd, and produces a
single `.img` file that can be flashed to an SD card or booted in QEMU.

## Usage

```sh
# Pack an image for a board (`just install <board>` builds the daemon first)
cargo run -p qdboot -- --board boards/qemu-x86.toml \
    target/x86_64-unknown-linux-gnu/release/qdos-system

# Pin the board's packages to what the signed index offers now
cargo run -p qdboot -- lock --board boards/qemu-x86.toml

# Patch binaries into an existing image (fast iteration)
cargo run -p qdboot -- --patch out/initrd.cpio --board boards/qemu-x86.toml \
    --bin target/release/some-tool
```

Without `--board` it asks for the board interactively. `--user <path>` packs that
program at `/user`, where the daemon starts it as the less-privileged user process;
`just install` passes it when the board's profile names one.
`--bundle-key <file> --bundle-version <n>` also writes the update bundle of the image's
slot next to it (`out/<image name>.bundle`), for board `<profile name>` at version `n`,
signed with the SLH-DSA-SHA2-256s secret key whose 128 raw bytes are in the file, as
`qdboot keygen` writes it. No recipe passes them.

## Boards

A board is a profile in `boards/<name>.toml`: architecture, the daemon's Rust
target and features and the package of its user process, if any (read by the
justfile), the Alpine release branch, the
packages, the kernel modules the daemon loads, and the boot section (image name,
kernel, device tree, command line, first partition, firmware blob, bootloader
file). The container profile has no boot section and
is packed as a directory.

`modules` is required with a boot section. Its order is the load order, each
module after what it depends on. The initrd holds exactly those, unpacked, as
`lib/modules/<name>.ko`, and `lib/modules/order` names them in load order.

Next to it, `boards/<name>.lock` pins every package to a version, size and
SHA-256. A build uses exactly what the lock names, from the cache or the
mirror, and never reads the index. `qdboot lock` is the only command that reads
the index: it verifies its signature, checks each package against it and
rewrites the lock. Commit the lock.

The Librem 5's U-Boot comes from postmarketOS, whose signing key is not pinned,
so that board cannot be locked.

## Output

- **Hardware targets**: `out/<image>` — raw GPT disk image, laid out as in
  [docs/boot-updates.md](../docs/boot-updates.md)
  - `boot`: FAT32 holding only `boot.scr`, the U-Boot script that picks a slot
  - `state1`, `state2`: the two raw copies of the boot state
  - `slot-a`, `slot-b`: FAT32 holding `Image`, `initrd`, `cmdline` and the board's `dtb`;
    both get the same bytes
  - `data`: btrfs labelled `qdos`, empty: the root filesystem, which the daemon finds by
    the partition's UUID and mounts at `/qdos`
- `out/direct.cmdline`: `qd.root=<the data partition's UUID>`, the argument the boot
  script adds and a direct kernel boot (`just run`, the smoke tests) has to pass itself
- `out/<image stem>.bundle`, only with `--bundle-key` and `--bundle-version`: the signed
  update bundle of the slot, the same bytes as `slot-a` up to its last used block
- A board's `bootloader` file, if it names one, is copied next to the image
  (`out/u-boot.bin` for the aarch64 QEMU board)
- **Container**: `out/` directory with OCI-compatible rootfs

## No external tools

All disk formatting is pure Rust — no `sgdisk`, `mkfs.fat`, `mkfs.btrfs`,
`losetup`, `mount`, or `qemu-img` required.
