# qdos

A personal, Rust-only operating-system experiment — a minimal Linux-kernel-based system
that boots as its own PID1, manages hardware, and runs a 3D Wayland UI for interacting
with agents ("aipes") organized into "spaces". Not a distro for distribution; a
playground for rethinking human–computer interaction. The vision and build journal live
in [DEVELOPMENT.md](DEVELOPMENT.md).

## Framework: VOS

The agent / collaboration framework moved to a separate project, **VOS**
(`../virto/vos`), which replaces the retired `bonzo`/`aipex` runtime. qdos is the OS
layer that hosts **one in-process VOS node per space**. Design and status:
[docs/vos-integration.md](docs/vos-integration.md).

## Workspace

Cargo workspace, Rust nightly (see [`rust-toolchain`](rust-toolchain), edition 2024 /
resolver 3).

### System
- **`system`** — the monolithic system daemon: PID1, hardware detection, IPC broker,
  containers, surface/compositor plumbing, networking, installer. Runs an actor system
  (kameo) on tokio, with [eyra](https://github.com/sunfishcode/eyra) as a Rust-native
  libc.
- **`system-api`** — client API + wire protocol to the daemon (aipe / space / surface /
  device / network / …).
- **`system-tests`** — integration tests.
- **`qdboot`** — ratatui installer + single-image GPT/FAT32 boot tooling.

### UI
- **`ui/system`** — the always-on Slint system shell with an embedded Wayland
  compositor.
- **`ui/planet-aipe`** — Bevy hex-grid 3D UI (a Wayland client of `ui/system`) for
  managing aipes.

### support/
- **`conduits`** — shared-memory ring buffers + `SCM_RIGHTS` fd passing for surfaces.
- **`broker`** — in-process pub/sub message broker.
- **`btrfs`** — pure-Rust btrfs (format / mount).
- **`rusty-alsa`**, **`rusty-input`**, **`rusty-v4l2`** — pure-Rust audio / input /
  video drivers.

## Build & run

Recipes live in the [`justfile`](justfile) (`just <recipe>`):

| Recipe | Does |
|---|---|
| `just b` / `just build [target] [features]` | build the system daemon (default `x86_64-unknown-linux-gnu`, `distro-linux`) |
| `just i` / `just ri` | install / reinstall to a QEMU x86 image |
| `just r` | run under QEMU (x86) |
| `just rc` | run the container build |
| `just d` / `just ds` | dev run / stop |

Primary hardware target is **aarch64**; x86 QEMU is for dev testing.

## Status

Boots on virtual hardware, detects devices, manages its own lifecycle, and runs the
compositor + UI. The daemon↔VOS integration is designed but deferred until VOS
runtime-v2 stabilizes — see [docs/vos-integration.md](docs/vos-integration.md).
