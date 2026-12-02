# qdos

A personal, Rust-only operating-system experiment: a minimal Linux userspace whose own
PID1 boots the machine, manages hardware and hands it to a less-privileged
VOS light node. Not a distro; a playground for rethinking
human–computer interaction. The vision and build journal live in
[DEVELOPMENT.md](DEVELOPMENT.md).

The first target is a handheld "remote": an aarch64 SBC (Radxa Cubie A7Z, Allwinner
A733; Pi Zero class boards too) that cold-boots on demand, paired with an always-on
companion MCU with a screen. A Vulkan 3D UI will be designed later.

## Workspace

Cargo workspace, Rust nightly (see [`rust-toolchain`](rust-toolchain), edition 2024 /
resolver 3).

- **`system`** — the system daemon: PID1, hardware detection, IPC, networking, storage,
  installer. Statically linked, with [eyra](https://github.com/sunfishcode/eyra) as a
  Rust-native libc.
- **`system-api`** — client API + wire protocol to the daemon.
- **`system-tests`** — integration tests that run on the host.
- **`qdboot`** — image builder: single GPT image, pure-Rust GPT/FAT32.
- **`support/`** — `conduits` (rkyv framing + `SCM_RIGHTS` fd passing, shm rings),
  `broker` (in-process pub/sub), `btrfs` (pure-Rust format/mount), `rusty-input`,
  `rusty-alsa`, `rusty-v4l2` (pure-Rust drivers).

## Build & run

Recipes live in the [`justfile`](justfile) (`just <recipe>`):

| Recipe | Does |
|---|---|
| `just t` / `just test` | every test that needs no VM |
| `just b` / `just build [target] [features]` | build the system daemon (default `x86_64-unknown-linux-gnu`, `distro-linux`) |
| `just i` / `just install [target]` | build + pack an image into `out/` (`qemu-x86`, `qemu-aarch64`, `rpi-zero2w`, `librem5`) |
| `just r` / `just run_qemu_x86` | run under x86 QEMU with KVM |
| `just run_qemu` | run under aarch64 QEMU (emulated) |
| `just rc` | run the daemon in a podman container |

Primary hardware target is **aarch64**; x86 QEMU is for dev testing.
