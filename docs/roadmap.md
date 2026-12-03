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
   `initrd` (QEMU direct boot), later `bundle`. Packages are verified first, on their
   own (see "Package verification"); version pins arrive with the profiles.
2. **Image layout:** bootloader blob, a `boot` partition holding only the boot script,
   two raw state copies, a FAT partition per slot (`Image`, `initrd`, `dtb`, `cmdline`),
   and a btrfs data partition **pre-formatted by qdboot** (shared with B2).
3. **QEMU boot-chain mode:** Alpine's U-Boot boots the real image on emulated aarch64,
   with an emulated watchdog. This is where A/B is tested.
4. **A/B with rollback:** a new slot gets one attempt. Linux arms it, the boot script
   consumes it before booting the trial slot, and Linux commits it when healthy. A
   normal boot writes nothing.
5. **Daemon side** (new code, written as plain tasks): open `/dev/watchdog` early; commit
   a trial boot only when healthy; apply a bundle to the inactive slot.
6. **Update bundle:** manifest + the image of a slot partition + optional MCU firmware,
   signed (ed25519). Applying one does not care how it arrived (network, USB, the MCU link),
   since WiFi is an open risk on the target. Security review before it lands.
7. **MCU leg:** flash the companion from the SBC (depends on track C).

Steps 2 to 6 are designed in [boot-updates.md](boot-updates.md), a proposal. The scheme
has been run in QEMU on Alpine's stock U-Boot, with the boot script that came out of it
(`research/uboot-ab-exp5.md`).

Open in A2: the pre-formatted filesystem is as large as the image. Either qdboot writes
the card itself and sizes it then (proposed), or the device grows it at first boot.

### B. Daemon

1. **Dev loop and boot smoke test** — done.
   - `just run [cmdline…]`: headless x86 QEMU with KVM, serial on stdio, gdb stub. It
     builds with the `quick` profile (no LTO, line tables, still `panic = "abort"`): an
     edit rebuilds in about 1.5 s, against about 35 s for release.
   - `QDOS_LOG=<level>` on the kernel command line sets the serial log level (the kernel
     hands it to init as an environment variable).
   - qdboot caches the packages it downloads, so packing works offline. They are
     verified on every use (see "Package verification").
   - `just smoke` (about 3 s) boots the image, stops it with ctrl-alt-del from outside
     the VM and judges the serial log, since QEMU's exit status says nothing (a crash
     and a clean stop both power off). It requires "System ready", one INFO marker per
     behaviour it guards (today: DHCP configured), the supervisor's stop with `code=0`,
     and no `PANIC`. **A step that changes a behaviour names its marker, and adds it
     first if there is none.**
   - Not built yet: a data partition that survives rebuilds (when something keeps
     state worth preserving), and pushing a new daemon into a running system (when the
     update work needs it; any such dev-only path is compiled out of release images).
2. **Remove the installer** — done. qdboot pre-formats the data partition and the
   daemon mounts it at `/qdos`; PID1 can no longer format anything.
   - Storage scans `/sys/class/block`, so partitions are found whatever the device is
     called (`vda2`, `mmcblk0p2`, `nvme0n1p2`).
   - Only the root filesystem is mounted: the first btrfs labelled `qdos`, with
     `nosuid,nodev,noexec`. Once mounted it cannot be displaced or shadowed; a second
     filesystem with that label is refused with a warning. No other filesystem is
     mounted automatically any more.
   - Found and fixed on the way: hot-plug events arrived late or never (the uevent
     socket was read through a stream type that stalls after one message); `btrfs check`
     rejected a filesystem our formatter had just written; the kernel warned about the
     deprecated space cache. The smoke test now hot-plugs a second `qdos` disk and
     requires the refusal.
   - Fixed in B3: a device plugged in after boot got no driver, because modules were
     loaded by modalias only during the boot-time scan.
3. **Tasks instead of actors** (see below).
4. **Hardening the update path depends on:** supervisor policy (restart with backoff;
   crash during a trial boot → reboot → bootcount), `sync` + unmount before reboot,
   `WNOHANG` reaper, no boot-time `expect`s (module files optional, decompressor by
   extension, kernel release from `uname`), persistent logs.
5. **IPC redesign** (security reviewed): who may connect (`SO_PEERCRED`), typed requests
   with correlation, bounded queues, handing out device fds to the VOS node.

### C. Companion firmware

Design proposal: [companion-firmware.md](companion-firmware.md), with the ESP32-S3
research behind it in [research/esp32-s3.md](research/esp32-s3.md). In short:

- One firmware, several boards: a board-independent app over small board crates, in its
  own workspace (the ESP32-S3 needs Espressif's Rust toolchain). ESP32-S3 boards first;
  the BL808 joins when its Rust base (side project) has a flash driver and timers.
- A shared `no_std` crate defines the SBC ↔ MCU messages (postcard), used by firmware
  and daemon alike.
- The chip's ROM download mode is the recovery floor, and the proposal is that the SBC
  does every update through it, with no update code in the firmware. Waiting on four
  decisions listed at the end of the design.

### D. Hardware bring-up (waiting on the bench)

- Boot the A7Z with Radxa's stock image first: serial console, DP Alt Mode with the
  glasses, power draw with the PiSugar.
- Then the boot chain (TF-A + U-Boot), kernel + patch stack and an A7Z device tree.
- Open risk: WiFi. The AIC8800 driver is out-of-tree, and WPA needs a supplicant; with no
  external binaries that means a Rust one.

## Package verification (A1)

Implemented, except the pins. The layout below was read off the cached x86_64 and aarch64 files and the index
signatures were checked by hand with `openssl` (2026-12-02), not taken from memory.

- **Trust roots:** Alpine's signing keys for the architectures in use, compiled into
  qdboot and looked up by the exact signer name. Both were fetched from alpinelinux.org
  and from the aports repository and are identical (SHA-256 of the DER key):
  - x86_64, `alpine-devel@lists.alpinelinux.org-6165ee59`: `8a70fc55…bb5d1ab7`
  - aarch64, `alpine-devel@lists.alpinelinux.org-616ae350`: `479f16f4…c9e2f409`

  postmarketOS signs with its own key, which is not pinned: its packages (only the
  Librem 5's U-Boot) are refused until it is. When checked on 2026-12-02 its mirror and
  GitLab redirected to another domain (`nura.eco`), so no key was fetched from there.
- **Index:** `APKINDEX.tar.gz` is two gzip members: a tar holding one
  `.SIGN.RSA.<key name>` entry, then the index. The signature is RSA PKCS#1 v1.5 with
  SHA-1 over every byte after the first member.
- **Package:** three gzip members: signature, control, data. The index entry's `C:` is
  the SHA-1 of the control member, and the control's `.PKGINFO` carries `datahash`, the
  SHA-256 of the rest of the file. So a package is checked against the signed index
  alone (`C:` → control → `datahash` → data); its own signature is not needed.
- **Everything is verified on every use,** downloaded or cached, on the same bytes that
  are then unpacked. The cache holds bytes, not trust, and is keyed by repository,
  architecture, name and version.
- **Pins (with the board profiles), proposed as a lock file,** the way Cargo does it. A
  profile names a release branch and the packages it wants. A generated lock records
  the version and the SHA-256 of each package file.
  - A build uses exactly what the lock names and checks that hash; it needs neither the
    index nor the network when the files are cached.
  - Updating the lock is a separate, deliberate command. That is where the signed index
    is fetched and the chain below is checked.
  - An image becomes a function of the repository. A replayed old index, which a
    signature alone does not stop, can no longer change a build, and the SHA-1 links in
    Alpine's chain matter only at the moment the lock is updated.
  - Alpine's mirrors keep only the newest version of a package on a release branch, so
    a locked version that is neither cached nor on the mirror is an error that says to
    update the lock.
- Transport stays HTTP: authenticity comes from the signatures.
- The chain is as strong as Alpine's package format: SHA-1 in two places. Replacing a
  package needs a second preimage, which is out of reach, but nothing else should be
  built on these hashes.
- Crates: `rsa`, `sha1`, `sha2` (pure Rust).

## Baseline

x86 QEMU with KVM on an idle host (2026-12-02, after B2):

- Kernel start → `/init`: 0.7 s. `/init` → "System ready": 0.3 s, a third of it loading
  btrfs. The root filesystem is mounted and DHCP configured 0.1 s later. Ctrl-alt-del →
  power off: 20 ms.
- The smoke test requires all of that, on the `quick` and the `release` profile.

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
and the smoke test green on both profiles:

1. **Storage and network, end to end** — done. It sets the pattern for the rest.
   - Probing a block device or reading a network interface is a plain function called
     by the device actor. The `Storage` and `NetIface` actors are gone, and with them
     the process-wide "root claimed" flag: the device actor owns that state.
   - The network manager is a task, `network::run(inbox, broker)`, fed by the device
     actor over a bounded typed channel. It no longer listens to the broker. The
     ordering workaround in `lib.rs` is gone too: the channel buffers.
   - Its request handlers, which no client could reach, and the WiFi, Bluetooth and
     LoRa stubs are deleted.
   - It stops when its inbox closes, after the device actor has stopped. DHCP is now
     async, so a stop while a request is waiting takes about 20 ms; before, the
     blocking request made the supervisor kill the process after 2 s.
   - Events for IPC clients still go through the broker until slice 4.
   - No `watch` for the root yet: since the installer went nothing in the daemon waits
     for it. It arrives with its first consumer.
   - Left as it was, for the network work: DHCP is tried once per interface and
     retried only when the kernel reports a change for it; an interface that loses its
     link stays "connected"; leases are not renewed.
2. **The device actor becomes a task,** in three steps:
   - Done: its init (mounts, uevent socket, essential modules) is awaited and the loop
     is a task that reads the socket itself. An init failure ends the system process
     (that path has not been exercised). The 30 s "partial boot" timeout is gone: a
     hung init is the watchdog's job (A5). The socket is bound before the first module
     load, and one scan after coldplug covers disks, interfaces and displays. Marker:
     the display card is found.
   - Done: the per-card `Display` actor is state and functions owned by the device
     task. A `change` event and the QEMU poll share one refresh, which publishes only
     the connectors that changed. A connector that vanishes is reported once as
     disconnected, because the protocol has no event for its removal.
   - Done: drivers are loaded for devices plugged in after boot. The smoke test plugs
     in a USB stick labelled `qdos` and requires the refusal, which needs `usb_storage`
     and `sd_mod` loaded on the way (about 1.4 s, most of it the kernel's own settle
     delay). One function decides what may be loaded: blocked modules are left out, as
     dependencies too, and a module that fails is not tried again until reboot. When
     the uevent buffer overflows, the coldplug runs again; a lost `remove` is not
     recovered.
   - Not verified: module names now match whole file names, and only the QEMU kernels
     (x86 booted, aarch64 checked against its package) were looked at. The lists for
     the Pi Zero 2 W and the Librem 5 have to be checked against their kernels'
     `modules.dep`; a name that misses is one WARN and a board without that driver.
   - Until slice 5, a device loop that ends with an error is only logged, and the
     system runs on without device handling.
3. **Input devices** — done. They are state of the device task, which is now the only
   uevent reader; keyboard readers stop with it. The input manager's own socket, its
   coldplug re-trigger and its retries are gone. A keyboard whose reader ended counts
   as unknown, which covers a lost `remove`. Input aliases load no modules: they name
   only handlers, and `evdev` is loaded at boot. Marker: a keyboard is opened at boot.
   - Key events go to every IPC client that subscribes to `input/*` (see Security).
4. IPC bridge and proxies; the broadcast bus replaces the broker; current state is
   replayed on subscribe (which removes the 2 s sleep in the container build); `kameo`
   and `qdos-broker` go.
5. `System` becomes the `run()` that owns the `JoinSet` and the ordered shutdown.

Tests that depend on the broker today (the display hotplug chain, the IPC tests) are
rewritten to assert the same behaviour, not deleted.

`hw/audio` and the audio API (a sysfs probe with no consumer) are already deleted and
return when a feature needs them.

With `panic = "abort"` a panicking service already takes the process down, and the
supervisor acts on that. So "a service that dies" needs no code until slice 5, where a
service that returns an error is handled.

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
  topic ending in `/request`, with any message type as the payload. The one service
  that acted on such events, the network manager, no longer reads the broker (slice 1
  of B3), so a forged `InterfaceUp` no longer makes the daemon configure an interface.
  What stays open until slice 4: a forged event still reaches the other IPC clients as
  if the daemon had sent it. The only service still reading the broker is `System`
  (shutdown, reboot and log queries), which matches on the topic.
- **Fixed: a malformed DHCP reply could crash the daemon.** The parser crate
  (`dhcparse` 1.0.0) panics on an address option shorter than 4 bytes, and any machine
  on the local network could send one while DHCP ran. The client now parses the few
  fields it needs itself, with nothing that can panic on packet contents, and its tests
  fuzz the whole receive path. Not reported upstream yet.
- **Plugging in a device can load any driver in the initrd.** The device names the
  driver through its modalias, as on any Linux system with udev, so each module in the
  image is attack surface for whoever can plug something in. The per-board module list
  (A1) is the allowlist: a module that is not in the image cannot be loaded. Matching a
  long alias against every pattern runs inline in the device loop, so a hostile device
  can also slow device handling down.
- **The root filesystem is found by its label,** which any disk can carry. A disk
  present at boot can win the race against the real one (A2: name the root by UUID on
  the kernel command line).
- **The IPC socket checks nobody:** no peer credentials, the `chmod` result is ignored,
  and reliable subscriptions queue without bound (B5).
- **qdboot's packages are verified but not pinned.** It takes whatever version the
  `latest-stable` index offers, and someone on the network path can still serve an old
  index that Alpine signed (an older kernel). Version pins in the board profiles close
  that (A1).
- **Any crash powers the device off** (B4).

Until B5 lands, no less-privileged or network-reachable client talks to the daemon:
any client can still shut the system down or reboot it, can forge events for the
other clients, and can read every key typed.

## Next

Slice 4 of B3 (the IPC bridge and the broadcast bus; the broker and `kameo` go). For
track A: the board profiles with the lock file (A1), and in qdboot the pieces that do
not depend on the open decisions (the raw kernel, `boot.scr`, FAT cluster size). The
state crate (`support/bootstate`) has landed. Then the first milestone of
[boot-updates.md](boot-updates.md), the image booting through U-Boot, which needs the
layout decisions. Track C waits on the four decisions at the end of its design.

## Open questions

- The four companion decisions in [companion-firmware.md](companion-firmware.md):
  update model, first board, power, and which USB port.
- The six boot and update decisions at the end of [boot-updates.md](boot-updates.md).
- Is the Librem 5 still a target? Its U-Boot comes from postmarketOS, whose key is not
  pinned.
- Does a host-process test harness replace the container mode (`just rc`)? Decided
  during B3.
