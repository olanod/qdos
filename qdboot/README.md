# qdboot

`qdboot` creates bootable qdOS disk images. It downloads Alpine Linux
packages, bundles the system binary and UI, and produces a single `.img`
file that can be flashed to an SD card or booted in QEMU.

## Usage

```sh
# Build for x86 QEMU
cargo run -p qdboot -- --target QemuX86 \
    --bin target/release/qdos-ui-system \
    --bin target/release/planet-aipe \
    target/x86_64-unknown-linux-gnu/release/qdos-system

# Build for Librem 5
cargo run -p qdboot -- --target Librem5 \
    --bin target/aarch64-unknown-linux-musl/release/qdos-ui-system \
    target/aarch64-unknown-linux-gnu/release/qdos-system

# Patch binaries into an existing image (fast iteration)
cargo run -p qdboot -- --patch out/initrd.cpio \
    --bin target/release/qdos-ui-system
```

## Output

- **Hardware targets**: `out/qdos-<target>.img` — raw GPT disk image
  - Partition 1: FAT32 boot (kernel + initrd + DTBs + extlinux.conf)
  - Partition 2: btrfs labelled `qdos`, empty (the root filesystem the daemon mounts at `/qdos`)
- **Container target**: `out/` directory with OCI-compatible rootfs

## Supported targets

| Target | Arch | Description |
|--------|------|-------------|
| `QemuX86` | x86_64 | QEMU development VM |
| `Qemu` | aarch64 | QEMU aarch64 VM |
| `Librem5` | aarch64 | Purism Librem 5 phone |
| `RpiZero2W` | aarch64 | Raspberry Pi Zero 2 W |
| `Container` | x86_64 | Podman/Docker rootfs |

## No external tools

All disk formatting is pure Rust — no `sgdisk`, `mkfs.fat`, `mkfs.btrfs`,
`losetup`, `mount`, or `qemu-img` required.
