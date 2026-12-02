# qdos roadmap

Working plan for the refocus started 2026-12-02. It records what was decided, what is
next and why, so work can continue across sessions. Edit it as decisions change.

## Target

A handheld "remote": an aarch64 SBC (Radxa Cubie A7Z, Allwinner A733; Pi Zero class
boards too) that is off most of the time and cold-boots fast, paired with an always-on
companion MCU that has a small screen. A display plugged into the SBC (e.g. XREAL
glasses over USB-C DisplayPort) gets a Vulkan 3D UI, designed later.

- **PID1 (`system`)** is privileged and general purpose: hardware, power, display (KMS)
  ownership, input, network, storage, updates.
- **A VOS light node** runs as a separate, less-privileged process. PID1 hands it the
  hardware it may use as file descriptors (the "body").
- **The companion MCU** decides when the SBC runs, hides its boot time, and is an input
  device once the SBC is up.

## Decisions

| Decision | Date |
|---|---|
| Drop both UIs, the aipe/space/p2p runtime and the in-process VOS node (done, `b7af7d6`) | 2026-12-02 |
| Daemon internals: plain tokio tasks and typed channels instead of kameo + broker | 2026-12-02 |
| Keep eyra: this is an experiment in a Rust-only Linux userspace | 2026-12-02 |
| Kernel for the A733: mainline + the A7S patch stack (open display, DP Alt Mode, `drm/imagination` + Mesa `pvr`); the UI must be Vulkan-native | 2026-12-02 |
| Suspend does not work on that kernel: design for fast cold boot | 2026-12-02 |
| Companion firmware supports several boards, ESP32-S3 ones first; a Rust base for the BL808 (Sipeed M1s) is a separate side project | 2026-12-02 |
| Bootloader and updates (system and firmware) come first, so iteration is easy | 2026-12-02 |
| Delete `hw/audio` for now; keep the container mode (`just rc`) until B3 shows whether a host-process harness replaces it | 2026-12-02 |

## Tracks

The tracks are independent enough to interleave. Within a track, steps are in order.

### A. Boot and updates (priority)

Developed entirely in QEMU first; hardware only swaps the board profile.

1. **qdboot board profiles as data** (`boards/*.toml`): kernel source (Alpine package or
   a local build), DTB, cmdline, firmware blobs with offsets, first-partition offset
   (A733: blob at 128 KiB, partition 1 at 16 MiB), module list. Outputs: `image`,
   `initrd` (QEMU direct boot), later `bundle`. Package signatures are verified and
   versions pinned (see Security).
2. **Image layout:** bootloader blob, redundant U-Boot env, FAT boot partition with
   `/A/{Image,initrd,dtb}` and `/B/…`, and a btrfs data partition
   **pre-formatted by qdboot** (shared with B2).
3. **QEMU boot-chain mode:** U-Boot boots the real image, with an emulated watchdog. This
   is where A/B is tested.
4. **A/B with rollback:** a U-Boot script picks the trial or the committed slot; U-Boot's
   bootcount + `altbootcmd` fall back. Only Linux writes the env (a small Rust writer);
   the env flip is the one commit point. The bootcount backend is swappable (env in QEMU,
   RTC register on the A733).
5. **Daemon side** (new code, written as plain tasks): open `/dev/watchdog` early; commit
   a trial boot only when healthy; apply a bundle to the inactive slot.
6. **Update bundle:** manifest + kernel + initrd + DTB + optional MCU firmware, signed
   (ed25519). Applying one does not care how it arrived (network, USB, the MCU link),
   since WiFi is an open risk on the target. Security review before it lands.
7. **MCU leg:** flash the companion from the SBC (depends on track C).

To settle in A3: which architecture runs boot-chain mode and where its U-Boot binary
comes from (Alpine packages one for QEMU); and whether the slot logic lives in the env
image qdboot writes (as script variables) or in a `boot.scr`, which needs an image header.

### B. Daemon

1. **Dev loop and boot smoke test** (x86 with KVM; aarch64 emulation is too slow to run
   per change).
   - Offline and repeatable: qdboot caches the packages it downloads and verifies them.
     Packing an image takes about 2.5 s, so the initrd needs no splitting.
   - The slow step is the daemon's release build (about 2 minutes with LTO): a dev
     profile that skips LTO and keeps symbols, still with `panic = "abort"`.
   - A headless run recipe: serial on stdio and a gdb stub. A data disk that survives
     rebuilds comes with B2.
   - `QDOS_LOG=<level>` on the kernel command line (the kernel hands it to init as an
     environment variable) sets the serial log level, so a failing boot can be read
     without rebuilding.
   - The smoke test passes or fails on serial markers, since QEMU's exit status says
     nothing (a crash and a clean stop both power off). It requires "System ready", one
     INFO marker per behaviour it guards (root mounted, network configured, …), a stop
     with `code=0`, and no `PANIC`. A step that changes a behaviour names its marker,
     and adds it first if there is none.
   - Shutdown is triggered from outside the VM: PID1 disables the kernel's
     ctrl-alt-del hard reboot so the key combination reaches the supervisor as SIGINT.
     That path has never run, so its first failures are findings.
   - Later, when the update work needs it: push a new daemon into a running system and
     restart it without a reboot. Any such dev-only path is compiled out of release
     images.
2. **Remove the installer.** It formats whole disks from offset 0 (it can wipe the boot
   device) and any IPC client can reach it. qdboot pre-formats the data partition
   instead; storage learns to mount a partition, not only a whole disk.
3. **Tasks instead of actors** (see below).
4. **Hardening the update path depends on:** supervisor policy (restart with backoff;
   crash during a trial boot → reboot → bootcount), `sync` + unmount before reboot,
   `WNOHANG` reaper, no boot-time `expect`s (module files optional, decompressor by
   extension, kernel release from `uname`), persistent logs.
5. **IPC redesign** (security reviewed): who may connect (`SO_PEERCRED`), typed requests
   with correlation, bounded queues, handing out device fds to the VOS node.

### C. Companion firmware

- One firmware, several boards: a board-independent app (UI, link, power policy) over
  small board crates. ESP32-S3 boards first (embassy + esp-hal): LilyGO T4-S3, T-Watch
  S3. The BL808 joins when its Rust base (side project) has a flash driver and timers.
- A shared `no_std` crate defines the SBC ↔ MCU messages (postcard), used by firmware
  and daemon alike.
- Update-first: the chip's ROM download mode is the recovery floor, A/B slots with
  trial boot above it, and a frozen minimal protocol for the update mode.
- A design doc comes before code. To settle there: which board first, how the SBC
  reaches the chip's download mode without a button, the power tree.

### D. Hardware bring-up (waiting on the bench)

- Boot the A7Z with Radxa's stock image first: serial console, DP Alt Mode with the
  glasses, power draw with the PiSugar.
- Then the boot chain (TF-A + U-Boot), kernel + patch stack and an A7Z device tree.
- Open risk: WiFi. The AIC8800 driver is out-of-tree, and WPA needs a supplicant; with no
  external binaries that means a Rust one.

## Baseline

First boot after the cut (`b7af7d6`, x86 QEMU with KVM, 2026-12-02), the reference for
what follows:

- It boots. Kernel start → `/init`: 4.0 s (a 33 MB uncompressed initrd, ACPI). `/init` →
  "System ready": 2.4 s, of which about 1 s is loading btrfs and its raid6 benchmark.
- Storage probes only the whole disk (`vda`), not its partitions, so nothing is mounted
  and after 15 s the installer is "triggered" with nobody listening.
- The network is never configured and nothing says why: the relevant logs are at debug
  level and the level cannot be raised at boot.
- ctrl-alt-del is not handled: the kernel hard-reboots without telling PID1.

## Tasks instead of actors (B3)

Most actors are not actors: `Storage` probes and mounts once and then idles. The target
shape:

- **Services are `async fn(Ctx) -> io::Result<()>`** running in one `JoinSet`. One-shot
  work (probe a disk, read a connector) is a plain function called by the devices task.
- **State is retained and typed:** `watch` channels for storage root, displays, network
  and lifecycle. A late subscriber sees the current value, which removes the 2 s sleep
  and the inline `RootWatcher` actor in `system.rs`. For IPC clients the same holds
  without a wire change: on subscribe, the current state is delivered as ordinary
  events.
- **Events to IPC clients:** one bounded `broadcast` of envelopes, filtered per client
  by its glob patterns. This replaces `support/broker`.
- **Requests are typed at the IPC edge:** the IPC task turns a client's request into a
  command on the owning service's bounded `mpsc`. Clients can no longer inject events
  (see Security).
- **The wire protocol stays frozen** during the migration; its redesign is B5.
- **Policies:** a service that dies is logged and the system process exits (restart
  policy is B4). A subscriber that lags gets an error naming how many events it missed,
  followed by the current state again (storage, device and display have no query
  request to re-read with); memory per client is bounded by the broadcast capacity.

Slices land one at a time (they share `lib.rs` and `system.rs`), each with `just test`
and the smoke test green:

1. A small vertical that sets the pattern: storage → `watch` → the boot gate in
   `system.rs`. Reviewed for elegance before repeating it.
2. The other per-device actors (display, net interface), then the devices task itself.
3. Network and input managers.
4. IPC bridge and proxies; the broadcast bus replaces the broker; `kameo` and
   `qdos-broker` go.
5. `System` becomes the `run()` that owns the `JoinSet` and the ordered shutdown.

Tests that depend on the broker today (the display hotplug chain, the IPC tests) are
rewritten to assert the same behaviour, not deleted.

Not ported: `hw/audio` and the audio API (a sysfs probe with no consumer) are deleted
before the migration and return when a feature needs them; the WiFi stub that reports
success without connecting goes too.

## Rules across SBC and MCU

1. The SBC's power-enable defaults **on**: putting the MCU into reset or download mode
   never cuts power to the SBC that is flashing it.
2. MCU firmware is flashed only **after** the new system slot commits. The SBC keeps the
   last-known-good MCU image, so a rollback on one side can restore the other.
3. The MCU's update mode speaks a **frozen, minimal** protocol, separate from the app
   protocol.

## Security

Reviewed before landing: update signing and bundle parsing, IPC authentication, device
fd handout, MCU flashing and recovery, anything that touches secure boot or eFuses.

Known issues in the current code:

- **Authorisation is by topic, dispatch is by payload.** A client may publish to any
  topic ending in `/request`, and services match on the message type. So a client can
  send a `network::Event::InterfaceUp` on `network/request`, and the root daemon brings
  up and configures an interface of the client's choosing. Any `audio/*` topic is open
  the same way. Fixed by construction in B3 (typed requests), completed in B5.
- **The installer is reachable by any client** and formats the device it is given (B2).
- **The IPC socket checks nobody:** no peer credentials, the `chmod` result is ignored,
  and reliable subscriptions queue without bound (B5).
- **qdboot fetches the kernel and firmware over plain HTTP, unverified,** from an
  unpinned `latest-stable` channel. Anyone on the network path can replace what goes into
  the image. Fix in A1: pin Alpine's signing keys and verify the signed index and each
  package against it (this also makes the package cache trustworthy), and pin versions.
- **Any crash powers the device off** (B4).

Until B5 lands, no less-privileged or network-reachable client talks to the daemon. The
event-injection hole stays open until slice 4 of B3.

## Next

B1, then B2 together with A2's pre-formatted data partition, then slice 1 of B3. A1 can
run alongside, since it lives in qdboot. Before the track C design doc: research the
ESP32-S3 download mode and bootloader options (this session only researched the BL808).

Lead for the dead network, to check in B1 with the log parameter: after loading modules
the devices actor rescans DRM, sound and block devices but not network interfaces, and
its uevent loop stops on any read error.

## Open questions

- Which companion board first, and how is it wired and powered next to the PiSugar?
- Does a host-process test harness replace the container mode (`just rc`)? Decided
  during B3.
