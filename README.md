# qdos

A personal, Rust-only operating-system experiment: a minimal Linux userspace whose own
PID1 boots the machine, manages hardware and hands it to a less-privileged
VOS light node. Not a distro; a playground for rethinking
human–computer interaction. How it works is in
[docs/how-it-works.md](docs/how-it-works.md); the plan lives in GitHub issues.

The first target is a handheld "remote": an aarch64 SBC (Radxa Cubie A7Z, Allwinner
A733; Pi Zero class boards too) that cold-boots on demand, paired with an always-on
companion MCU with a screen. A Vulkan 3D UI will be designed later.

## Workspace

Cargo workspace, Rust nightly (see [`rust-toolchain`](rust-toolchain), edition 2024 /
resolver 3).

- **`system`** — the system daemon: PID1, hardware detection, the user process, networking,
  storage.
  Statically linked, with [eyra](https://github.com/sunfishcode/eyra) as a Rust-native
  libc.
- **`system-api`** — the protocol between the daemon and the user process (`postcard`).
- **`user-test`** — the stand-in for the less-privileged user process the daemon
  starts; packed into the QEMU images, where the smoke tests read its report.
- **`system-tests`** — integration tests that run on the host.
- **`qdboot`** — image builder: single GPT image, pure-Rust GPT/FAT32.
- **`support/`** — `conduits` (rkyv framing + `SCM_RIGHTS` fd passing, shm rings; unused
  by the daemon),
  `btrfs` (pure-Rust format/mount), `bootstate` (the A/B boot state), `bundle` (signed
  update bundles and the slot write), `link` (the frames and hello of the serial link
  to the companion MCU), `rusty-input`, `rusty-drm`,
  `rusty-alsa`, `rusty-v4l2` (pure-Rust drivers).

## Build & run

Recipes live in the [`justfile`](justfile) (`just <recipe>`):

| Recipe | Does |
|---|---|
| `just t` / `just test` | every test that needs no VM |
| `just b` / `just build [target] [features] [profile] [package]` | build the system daemon, or another package the same way (default `x86_64-unknown-linux-gnu`, `distro-linux`, `release`, `qdos-system`) |
| `just i` / `just install [board] [profile]` | build + pack an image into `out/` for a profile in `boards/` (`qemu-x86`, `qemu-aarch64`, `rpi-zero2w`, `librem5`) |
| `just binaries [board] [profile]` | build only what the board's image carries; then `cargo run -p qdboot` picks a board and packs it, guided |
| `just lock <board>` | pin the board's packages to what the signed index offers now (`boards/<board>.lock`) |
| `just r` / `just run [cmdline…]` | build (`quick` profile), pack and boot headless under x86 QEMU with KVM: serial on stdio (`ctrl-a x` quits), gdb stub on `localhost:1234`; arguments go on the kernel command line, e.g. `QDOS_LOG=debug`, after the `qd.root` that names the image's root partition (`out/direct.cmdline`) |
| `just run_aarch64 [cmdline…]` | the same under aarch64 QEMU (emulated) |
| `just smoke [profile] [board]` | boot the image nine times (a clean stop, a failure without a root, a killed system process, a user process left behind, a user process that breaks the protocol, one that exits, one that runs out of memory, one that ignores the stop, one that floods the log) and check the serial logs (`quick` and `qemu-x86` by default; `release` is what hardware gets, `qemu-aarch64` is emulated) |
| `just smoke_slow [profile] [board]` | the same for a failure after 30 s, which reboots, and on `qemu-x86` for a dead kernel, which the watchdog resets (about 35 s) |
| `just bootchain [profile]` | boot the aarch64 image through U-Boot, as a board does: a normal boot that writes nothing, a trial cut short, an unloadable kernel, a failing trial that rolls back, an applied update bundle, and an update cut short (about 20 s) |
| `just bootchain_slow [profile]` | the cases that wait for a commit: an armed slot is committed, and lost state is written again (about 80 s) |
| `just rc` | run the daemon in a podman container |
| `just console [flags…]` | watch the A7Z's serial console (the CH343 adapter), reopened when it goes, lines stamped with seconds, raw bytes appended to `target/bench/console.log`; flags as in `bench console --help`, e.g. `--until login: --for 120` |
| `just uboot [seconds]` | stop the A7Z at U-Boot's prompt: power it on within `seconds` (600) |
| `just sysrq <key> [seconds]` | send the A7Z's Linux a magic SysRq key over the console and watch for `seconds` (10) |
| `just a7z_card [image]` | write the 1 GiB `out/qdos-a7z.img` to the A7Z's card through U-Boot's fastboot, then check U-Boot's CRC-32 of the card against the image's |
| `just stick <bundle> <device> <size>` | write a file to the start of a USB stick (`sdb`) through UDisks2, without root, refusing any disk not of exactly `size` bytes, and read it back |

The `quick` profile skips LTO and keeps line tables for fast rebuilds; images for
hardware use `release`. qdboot builds with exactly the package versions in the board's
lock file and caches them (in the user cache dir), so packing works offline after the
first run.

Primary hardware target is **aarch64**; x86 QEMU is for dev testing.
