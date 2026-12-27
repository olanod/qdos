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

- **`system`** — the system daemon: PID1, hardware detection, updates, the apps, the
  companion, networking, storage.
  Statically linked, with [eyra](https://github.com/sunfishcode/eyra) as a Rust-native
  libc.
- **`qdos`** — the crate apps link: their connection to the system (`System`), the
  protocol beneath it (over `conduits`) and the grants a distro gives them.
- **`user-test`** — the stand-in for a less-privileged app the daemon starts; the `dev`
  distro packs it as the app `test`, and the smoke tests read its report.
- **`shell`** — the system's UI, which draws with the GPU through Mesa's Vulkan driver;
  the `shell` distro packs it.
- **`voice`** — hears what is said and writes it down for the shell, until a pause: speech to
  text on the processor, in safe Rust, with models it only reads if they are the pinned
  ones. The `shell` distro packs it and names the list of its models, so the image has them
  on a partition of their own. `just hears` fetches them into `target/models/`, and
  `just window` hears with them, if they are there, by the desktop's microphone:
  Ctrl+Space in a text field.
- **`speaker`** — says a text for the shell, in English and one of five voices, on the processor,
  until the shell cuts it. The `shell` distro packs it with the list of its model and its lists of
  words, which are pinned too. `just says` fetches them into `target/models/` and says something
  through the desktop's speakers, and `just window` speaks with them.
- **`companion`** — the process that holds the MCU's serial port: the link, and
  flashing the MCU through its ROM.
- **`wifi`** — the process that reads what access points send, and does the handshake to join one, for the system.
- **`firmware/`** — the MCU's firmware: `app` (its logic, any board, tested on the host),
  `boards/t4-s3` (the LilyGO T4-S3, its own workspace on the esp toolchain).
- **`system-tests`** — integration tests that run on the host and in QEMU.
- **`qdboot`** — image builder: single GPT image, pure-Rust GPT/FAT32, the guided build,
  and writing an image to a card ([qdboot/README.md](qdboot/README.md)).
- **`bench`** — the A7Z on the bench: its serial console, and writing a stick.
- **`support/`** — `btrfs` (pure-Rust format/mount), `gpt`, `udisks` (the disks that can be
  taken out of a PC), `bootstate` (the A/B boot
  state), `bundle` (signed update bundles and the slot write), `link` (the serial
  link's frames and hello), `wpa2` and `sae` (joining a Wi-Fi network), `esprom` (the ESP32-S3
  ROM's flashing protocol), `tty`,
  `conduits` (typed messages and descriptors between processes over `SOCK_SEQPACKET`),
  `pinned` (files that are known by their hash), `sntp` (asking a server for the time),
  `pisugar` (how the battery is),
  `speech` (what the shell and the processes that hear and speak say to each other),
  `rusty-input`, `rusty-drm`, `rusty-alsa`, `rusty-v4l2` (pure-Rust drivers), `pulse` (a
  desktop's microphone and speakers, from its sound server).

## Build & run

Recipes live in the [`justfile`](justfile) (`just <recipe>`):

| Recipe | Does |
|---|---|
| `just t` / `just test` | every test that needs no VM |
| `just b` / `just build [target] [features] [profile] [package]` | build the system daemon, or another package the same way (default `x86_64-unknown-linux-gnu`, `distro-linux`, `release`, `qdos-system`) |
| `just build_musl <board> <profile> <package>` | build a package for the board's architecture, linked dynamically against the musl of its Alpine `libraries`, as `just binaries` does for an app with `musl = true` |
| `just i` / `just install [board] [profile] [distro]` | build + pack an image into `out/` for a board profile in `boards/` (`qemu-x86`, `qemu-x86-mcu`, `qemu-x86-wifi`, `qemu-aarch64`, `a7z`, `rpi-zero2w`, `librem5`) and a distro profile in `distros/` (`dev`, `shell`, `bare`), or the path of one elsewhere (`../app/distro.toml`) |
| `just binaries [board] [profile] [distro]` | build only what the image carries; then `cargo run -p qdboot` picks a board and packs it, guided |
| `just lock <board>` | pin the board's packages to what the signed index offers now (`boards/<board>.lock`) |
| `just dtb <tree> [board]` | build the device tree a board carries, `boards/<board>.dtb`, from its `.dts` against the kernel source `tree` (`a7z`: DockSeed's patched tree at the pinned release's commit), with 32 KiB of room for U-Boot |
| `just r` / `just run [cmdline…]` | build (`quick` profile), pack and boot headless under x86 QEMU with KVM: serial on stdio (`ctrl-a x` quits), gdb stub on `localhost:1234`; arguments go on the kernel command line, e.g. `QDOS_LOG=debug`, after the `qd.root` that names the image's root partition (`out/direct.cmdline`) |
| `just run_mcu [disk] [cmdline…]` | the same with the T4-S3 handed over from the host's USB: the daemon runs the companion and flashes the firmware the image carries |
| `just run_aarch64 [cmdline…]` | the same under aarch64 QEMU (emulated) |
| `just smoke [profile] [board]` | boot the image once for each way a run can end (a clean stop, a failure without a root, a killed system process, apps that misbehave, two apps with different grants, an MCU that goes silent, a firmware that cannot be flashed …) and check the serial logs (`quick` and `qemu-x86` by default; `release` is what hardware gets, `qemu-aarch64` is emulated) |
| `just smoke_slow [profile] [board]` | the same for a failure after 30 s, which reboots, and on `qemu-x86` for a dead kernel, which the watchdog resets (about 35 s) |
| `just smoke_wifi [profile]` | boot an x86 VM with two simulated radios, one of them an access point, whose network the other joins; then one with a USB sound card, which plays to nowhere; only this board's image has `hostapd` and busybox |
| `just bootchain [profile]` | boot the aarch64 image through U-Boot, as a board does: normal boots, trials cut short or failing, rollbacks, a bad copy of a bundle refused, and update bundles from a drive or a card put into a reader (about a minute) |
| `just bootchain_slow [profile]` | the cases that wait for a commit, 30 s into a boot: an armed slot committed, lost state written again, a bundle installed once, and again on a card written anew, and a trial that never commits, rolled back after its 2 minutes (over 2 minutes) |
| `just window [app]` | show an app's view in a window of this desktop (`qdos-demo` by default), with dictation and speech once `just hears` and `just says` have fetched the models |
| `just hears` | fetch the models that hear, 286 MB, into `target/models/`, and test them on two clips |
| `just rings` | measure, by three soft tones and the microphone, how long this desktop's speakers sound on after a cut |
| `just says [text] [voice]` | fetch the model that speaks, 29 MB, into `target/models/`, and say the text through this desktop's speakers, `plain`, `calm`, `light`, `deep` or `thin` |
| `just rc` / `just run_container` | run the daemon in a podman container |
| `just firmware [bin]` | build the T4-S3 firmware and its flash image (needs `espup`'s toolchain) |
| `just flash [bin] [tty]` | build it and write it into the T4-S3 through its ROM |
| `just console [flags…]` | watch the A7Z's serial console (the CH343 adapter), reopened when it goes, lines stamped with seconds, raw bytes appended to `target/bench/console.log`; flags as in `bench console --help`, e.g. `--until login: --for 120` |
| `just uboot [seconds]` | stop the A7Z at U-Boot's prompt: power it on within `seconds` (600) |
| `just sysrq <key> [seconds]` | send the A7Z's Linux a magic SysRq key over the console and watch for `seconds` (10) |
| `just write [image] [disk]` | write `out/qdos-a7z.img` to a card in this PC's reader through UDisks2, without root, and read it back: a card laid out as the image is keeps its `data`; it shows what is on the card and asks first |
| `just card [image]` | write `out/qdos-a7z.img`, 1 GiB, or 1.5 GiB with models, to the card in the A7Z through U-Boot's fastboot, whose `data` is lost, then check U-Boot's CRC-32 of the card against the image's |
| `just stick <bundle> <device> <size>` | write a file to the start of a USB stick or card (e.g. `sda`) through UDisks2, without root, refusing any disk not of exactly `size` bytes, and read it back |
| `just clean` | remove `out/` and `out-container/` |

The `quick` profile skips LTO and keeps line tables for fast rebuilds; images for
hardware use `release`. qdboot builds with exactly the package versions in the board's
lock file and caches them (in the user cache dir), so packing works offline after the
first run.

Primary hardware target is **aarch64**; x86 QEMU is for dev testing.

qdos is under the GPL-3.0 ([LICENSE](LICENSE)); [docs/how-it-works.md](docs/how-it-works.md) says what else
holds for the parts with S4 or fonts in them. The A7Z's image has the firmware of its Wi-Fi
chip too, which comes without terms from its maker: that is to be settled before an image
goes public ([#236](https://github.com/olanod/qdos/issues/236)).
