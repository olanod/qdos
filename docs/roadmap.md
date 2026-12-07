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
| Updates: a new slot gets one try and a normal boot writes nothing; a FAT partition per slot, updated as a partition image; qdboot writes the card and sizes the data partition; healthy means ready with the root read-write for 30 s and nothing more | 2026-12-03 |
| The boot chain is tested on Alpine's U-Boot; the bootloader is not updated in the field for now | 2026-12-03 |
| When the system process fails, the supervisor reboots the machine, and powers it off instead when the failure came within about 30 s of the start (except in a trial the boot script consumed, where it always reboots) | 2026-12-03 |
| Persistent logs keep only the log of a failure | 2026-12-03 |
| The daemon loads a fixed list of modules per board and matches no aliases | 2026-12-03 |
| The user process is started by the daemon and talks over an inherited `socketpair`, with no listening socket; it ships in the slot; it gets input and the display as file descriptors; a tiny test process stands in for the VOS node | 2026-12-03 |
| Companion: the SBC flashes the MCU through the chip's ROM; T4-S3 first, T-Watch later; one battery | 2026-12-03 |
| The Librem 5 stays a target, with packages that are not locked; `rusty-alsa`, `rusty-v4l2`, the stream half of `conduits` and qdboot's TUI stay; `DEVELOPMENT.md` is deleted | 2026-12-03 |
| The development host's one Espressif toolchain (`esp`) is updated in place; the T4-S3's factory firmware may be overwritten, with no copy kept | 2026-12-04 |
| Update bundles come from the laptop first; network download later | 2026-12-04 |
| Bundles are signed with a development key for now (private half on the development host, not in git; public half in the image); a release key is decided when there are releases | 2026-12-04 |
| The updater installs any validly signed bundle, whatever its version; to revisit before a release | 2026-12-04 |
| A companion process of its own, spawned by PID 1, holds the MCU's serial device for both the link and flashing, parses frames with dropped privileges, and gives PID 1 only typed power and shutdown messages | 2026-12-04 |
| The user process may use all memory but a fixed reserve for PID 1 and the kernel | 2026-12-04 |
| Try loading a bootloader into the A7Z's RAM over FEL, with a client of our own | 2026-12-04 |
| Companion firmware rule: the RTC watchdog's timeout less its feed period is at least 1 s, so the flasher can turn it off over USB after a reset | 2026-12-04 |
| The T4-S3's display test lights the panel: the square blinks where it should (seen by Daniel) | 2026-12-04 |
| A failed MCU update does not roll the SBC back: the SBC's health is its own, and it runs on without the MCU | 2026-12-05 |
| Update bundles are signed with SLH-DSA-SHA2-256s (FIPS 205), hash-based, alone, with no Ed25519 beside it and no transition (nothing is deployed). Reason: the NSA's advisory of 2026-12-02 to accelerate the post-quantum migration, and warnings to assume RSA and elliptic curves affected. Alpine's and Radxa's RSA signatures stay a check at `just lock` time only; builds trust the lock's SHA-256 | 2026-12-06 |

## Tracks

The tracks are independent enough to interleave. Within a track, steps are in order.

### A. Boot and updates (priority)

Developed entirely in QEMU first; hardware only swaps the board profile.

1. **qdboot board profiles as data** — done for what exists today. `boards/<name>.toml`
   holds the architecture, the daemon's target and features, the Alpine release, the
   packages, kernel, DTB, cmdline, firmware blob with its offset and the first
   partition's offset; the justfile reads the same file. `boards/<name>.lock` pins the
   packages (see "Package verification"). A key the builder does not know is an error.
   - Still to come with the image layout: a local kernel build as a source (A733), the
     per-board module list, and the outputs `initrd` and `bundle`.
   - Done 2026-12-05: a Debian repository as a second kind of source, `[debian]` in a
     profile (its URL, suite, component, architecture, pinned keys and packages),
     locked like Alpine's (see "Package verification"). `boards/a7z.toml` takes
     Radxa's vendor kernel and U-Boot from it. Of a Debian package only what the image
     is made of is packed: the kernel, the device tree, the firmware blob and the
     selected modules. A profile names its `dtb` by its path in the package, since
     Radxa's are under `usr/lib/linux-image-*/`; the Pi's and Librem 5's now say
     `boot/…`. A kernel that is a plain gzip file, as Radxa's is, is unpacked to the raw
     `Image` like Alpine's zboot.
   - The FAT32 writer picks the cluster size `mkfs.fat` would for the partition's
     size, so slot partitions smaller than today's 512 MiB are valid FAT32 (at least
     33 MiB). Its volumes pass `fsck.fat` at 64 MiB, 256 MiB, 512 MiB and 2 GiB: the
     old ones had a wrong `..`, no volume label, a wrong free count, short names
     that collided, and directories limited to one cluster. Files that do not fit are
     an error.
   - Done: `modules = [...]` in a profile is the list the daemon loads at boot, in
     that order, each module after what it depends on (the package's `modules.dep`).
     qdboot stores them unpacked as `/lib/modules/<name>.ko` with
     `/lib/modules/order` naming them in load order; the daemon loads exactly those
     with `finit_module` and matches no aliases. A board with a `[boot]` section must
     have the list, and a name the kernel package lacks fails the build.
     - Gone from the daemon: the alias database, the modalias scan and loading on
       hot-plug, the essential, blocked and per-board lists, the `hw-*` cargo
       features and the gzip decoder. Gone from the image: `modules.dep`,
       `modules.alias` and the kernel-release directory.
     - One failed load is one `WARN hw: Failed loading <name>` and the rest still
       load (seen with a truncated module). No smoke or boot-chain log has one.
     - Unpacked modules make the initrd larger: release went from 3.9 MB to 12.2 MB
       on x86 and from 3.5 MB to 9.0 MB on aarch64 (about 890 module files had been
       27 MB before the lists). Boot got faster in QEMU all the same, because the
       daemon no longer unpacks anything: `System ready` at 0.70 s instead of 0.75 s
       on x86, and 1.98 s instead of 2.24 s on emulated aarch64 (medians of five
       boots, one VM at a time). On a board the larger initrd is read from the card
       by U-Boot, so whether to compress the whole initrd (the kernel unpacks gzip,
       zstd and lz4 itself) is to be measured there.
     - The display driver is first in the QEMU lists. It does not make the display
       ready before the root is mounted: the device scan handles block devices
       first.
     - The connector poll for QEMU's virtio-gpu is now switched on when such a card
       is found, not by a build feature. No VM test guards it: smoke passes with the
       poll off, so only a unit test of the detection and a debug boot (one probe
       line every 2 s) show it runs.
     - The kernel's own requests for a module (`request_module`) find no helper to
       run, as before: what a driver asks for at run time has to be in the list.
       `brcmfmac` asks for a vendor module that way.
     - Once the list is loaded the daemon sets `kernel.modules_disabled`: nothing
       loads a module after that, the daemon included, until the next boot. The
       stand-in reads the value back. Not in the container, where the kernel is
       the host's.
     - How a new board's list is made: boot a general-purpose distribution on it
       and read `/proc/modules`, or build the board's drivers into its own kernel
       (the A733's is ours to configure). The `Loading` lines the QEMU lists came
       from went with alias matching.
   - No longer packed, each of which used to load: the empty CD-ROM drive's driver,
     the PS/2 mouse, QEMU's firmware-config driver, `virtio_mmio` on aarch64, and
     `uas`. The x86 list keeps `button`, which makes the power button an input device.
   - btrfs still needs `crc32c_cryptoapi` on 6.18, and `modules.dep` does not lead to
     it, so the lists name it. Tried without: the root does not mount on either board
     and the smoke test fails.
   - The Pi Zero 2 W and Librem 5 lists are **incomplete**: they hold what the
     daemon used to preload for the board plus the root filesystem and the packet
     socket, while alias matching loaded whatever else the devices asked for.
     Neither image will come up fully until someone derives its list on the
     hardware. The Pi's names are checked against its kernel package (26 modules
     with dependencies; `vc4` brings the sound core along); the Librem 5's are not,
     since that board cannot be locked, and its `dwc3_imx8mp` looks wrong for an
     i.MX8MQ.
   - The Pi's kernel ships modules compressed with xz, which qdboot now unpacks
     (`lzma-rust2`, pure Rust): every one of the package's 1919 modules unpacks to
     an ELF file, and the 26 stored are byte-identical to what `xz` gives.
2. **Image layout** — done. Bootloader blob, a `boot` partition holding only the boot
   script, two raw state copies, a FAT partition per slot (`Image`, `initrd`, `dtb`,
   `cmdline`), and a btrfs data partition pre-formatted by qdboot.
   - Both slots get the same bytes, which do not depend on where a slot sits: an
     update will write that same image. The factory state is "A committed, nothing
     pending" in the first copy; the second is blank until the first arm.
   - On aarch64 the slot's `Image` is unpacked from Alpine's kernel file, which is an
     EFI zboot image that `booti` refuses. A slot's `cmdline` is one line,
     `bootargs=<command line>`, which is how the script imports it.
   - `boot.scr` is the experiment's script (`qdboot/src/image/boot.cmd`) with three
     changes: the console comes from the slot's `cmdline`, `gpt` is among the
     arguments it adds, and it loads the slot's `/dtb` when there is one. Its scratch
     memory is at `${kernel_addr_r}`, so it holds no board-specific address. qdboot
     writes the 64-byte header itself.
   - `extlinux.conf` is gone, and `--patch` rewrites both slots through the function
     the build uses.
   - A firmware blob that would overlap the partition table or the first partition is
     refused before the image file is written (unit test with the A7Z's 1.5 MB U-Boot
     at 128 KiB and partitions from 1 MiB).
   - Not verified on hardware: the Librem 5, the Pi and the A7Z get this layout too, and the
     script has run only on Alpine's U-Boot for QEMU. A board whose slot has a `dtb`
     needs a U-Boot that defines `fdt_addr_r` (QEMU's does not; that branch was run
     by hand). The Pi image carries neither the Pi's firmware nor a U-Boot, so nothing
     starts its script; it did not carry them before either. The Librem 5's initrd
     may not fit a 256 MiB slot until its module list exists.
   - Open: `--patch` trusts that the image has this layout and writes the slots at
     the offsets it computes.
   - Done: the root is the partition `qd.root` names, which the script sets to the
     `data` partition's UUID. The daemon takes the last `qd.root` on the command
     line (the script appends its own after the slot's text) and compares it with
     the unique GUID of each partition named `data`, which it reads from the GPT of
     the partition's disk within 5 s (`support/gpt`, since 2026-12-07: the uevent's
     `PARTUUID` is in Linux only since 6.13, and the A7Z's 6.6 lacks it). It reads
     the partition table only of disks with a partition named `data`, and no other
     disk's filesystem. The label decides nothing.
     - Without `qd.root` no root is mounted, in any build. The design kept the
       label as a fallback for QEMU builds; that is gone. A direct kernel boot gets
       the argument from `out/direct.cmdline`, which qdboot writes next to the
       image, through `just run` and the smoke tests.
     - Markers: `Mounted root vda6`; `also has the root's UUID, not mounted` for
       the image itself plugged in a second time as a USB stick; `No qd.root on the
       kernel command line: no root is mounted` in the failing-service test, which
       boots without it and so shows that the label alone mounts nothing; `Booted
       slot A` in the boot-chain test.
     - By hand only: a `qd.root` no partition has boots, mounts nothing and says
       nothing more, since nothing can know when to stop waiting; an uppercase one
       matches. The line for `qd.state=lost` has only the parser's unit test.
     - If the partition `qd.root` names holds no btrfs, a later partition with the
       same UUID is tried.
3. **QEMU boot-chain mode:** `just bootchain [profile]` (about 45 s) boots the real
   aarch64 image with Alpine's U-Boot as QEMU's firmware, each case on its own copy
   of the image. This is where A/B is tested.
   - The harness arms a trial in the copy with the `bootstate` crate, as the updater
     will, and reads the state back afterwards. A reset boots again, and every case
     requires its exact number of script runs.
   - Cases: the factory image boots slot A and writes nothing before the data
     partition; a trial of B that is reset before it commits is followed by A, with
     one state write by U-Boot and none after; a trial whose kernel `booti` refuses
     falls back to A in the same run. Each was seen to fail with its precondition
     removed.
   - First run of a trial on the real image, as designed: the armed copy (`seq` 2)
     wins, U-Boot writes `seq` 3 to the other copy and boots B, and after the reset
     that copy boots A.
   - An emulated watchdog in the boot chain would need `linux-lts` (the aarch64
     `linux-virt` has none). Not taken up: the daemon's watchdog is tested on the x86
     board (A5).
4. **A/B with rollback:** a new slot gets one attempt. Linux arms it, the boot script
   consumes it before booting the trial slot, and Linux commits it when healthy. A
   normal boot writes nothing. Built but for arming, which the test harness does
   until the updater exists:
   - The daemon commits the running slot 30 s after the root was mounted, if the
     system is still ready and the root still writable, whenever the running slot is
     not the committed one or no state copy is valid. Marker: `Committed slot B`.
   - The script adds `qd.trial` for the slot whose trial it consumed, and the
     supervisor then reboots after a failure even inside its 30 s, so a failed update
     comes back in the old slot by itself and is not left switched off.
   - Cases, in `just bootchain`: a failing trial rolls back (the reboot was seen 5 to
     7 s after the VM started, and the old slot reports the kept failure log), and
     `qd.trial` is on the consumed slot only. In `just bootchain_slow` (about 80 s):
     an armed slot is committed, survives a reset right after, and the next boot
     writes nothing even past its own 30 s; lost state is written afresh. Each was
     seen to fail against the code before it.
   - No fault hook exists: the harness kills the trial's system process with sysrq,
     so the QEMU aarch64 slots carry `sysrq_always_enabled`.
   - Not tested: a commit that lands while the system stops after a failure (closed
     by reading the ready state, checked by reading the code); a state copy that
     cannot be read (unit test only); a read-only root; whether the sync reaches the
     medium; a system that never gets ready, which nothing detects before the
     watchdog.
5. **Daemon side** (new code, written as plain tasks): open `/dev/watchdog` early
   (done); commit a trial boot only when healthy (done); apply a bundle to the
   inactive slot.
   - The watchdog: the system process opens it once the modules are loaded, asks for
     10 s, feeds it only from its main loop, and stops it at an orderly end. A killed
     system process leaves it running, which bounds the supervisor's ending. What the
     timer does when its holder ends in each way was measured first
     (`docs/research/watchdog.md`), and that is why the supervisor needs no watchdog
     code for a power-off. Markers: `Watchdog i6300ESB timer: 10 s` on the x86 board,
     `No watchdog: a hang will not reset the machine` on the aarch64 one.
   - A restart is the kernel's emergency restart with the watchdog armed
     (2026-12-06), since the A7Z's restart hangs: after the sync the supervisor
     opens the device again at 1 s, drains the console and writes `b` to
     `/proc/sysrq-trigger`, with `reboot(2)` only if that fails. `reboot(2)` would
     stop the timer first (the core's reboot notifier, and Radxa's shutdown hook,
     read in the binary). Smoke case `a_failed_trial_restarts_with_the_watchdog_armed`
     requires the armed timeout on x86, `sysrq: Resetting`, no `reboot: Restarting
     system`, and a second boot that reports no watchdog reset; seen to fail without
     the arming, without the emergency restart, and without the drain. Details in
     `docs/boot-updates.md`, "Health and the watchdog".
   - Tests, x86 only: every smoke boot requires the marker; a clean stop must not
     leave the kernel's `watchdog did not stop`; `just smoke_slow` runs past the
     timeout, so it is the guard on feeding, and it panics a kernel with `panic=0`
     and requires `The last boot ended in a watchdog reset` in the boot after, once.
     Seen to fail first: never opened, opened and never fed, never stopped.
   - This differs from the approved design, where the supervisor feeds on a
     heartbeat: a hung supervisor is not covered. Also not covered: a hang while the
     modules load, a blocked service task, and a committed slot that hangs early,
     which resets in a loop. Details in `docs/boot-updates.md`, "Health and the
     watchdog".
   - The smoke disks are attached with `cache=unsafe`, as the boot chain's: a guest
     flush could otherwise outlast the timer on a loaded host.
6. **Update bundle:** manifest + the image of a slot partition + optional MCU firmware,
   signed (SLH-DSA-SHA2-256s since 2026-12-06, ed25519 before). Applying one does not care how it arrived (network, USB, the MCU link),
   since WiFi is an open risk on the target. Security review before it lands.
   - Built: `support/bundle`, with the format, a reader that parses nothing but a
     10-byte header before the signature holds, and the slot write in the order of
     "Writing a slot"; qdboot writes a bundle next to the image when given a key.
     Two boot-chain cases: an applied bundle boots as a trial, and an update cut
     short leaves a slot U-Boot refuses. Details and what is not shown:
     `docs/boot-updates.md`, "The update bundle".
   - Built (2026-12-04), for the security review: the updater in the daemon. It takes
     a bundle from a whole disk that starts with the bundle tag and is not the root's,
     writes it to the slot that is not running, records it on `/qdos/update/record`,
     arms it, and arms it again after a trial cut short, up to three trials. It writes
     no slot during a trial, and installs a bundle left in once. The images carry
     `/etc/qdos/board` and `/etc/qdos/bundle.pub`; `qdboot keygen` makes a key pair,
     and the development pair is `keys/dev.*`, its private half out of git. Any
     validly signed version is taken. Four boot-chain cases (installed once and
     committed, armed again after a reset, ignored during a trial, a bad image failed
     once), each seen to fail first. Not shown: a stick pulled out, a stop or a power
     cut during an install, a read-only root, real USB or SD hardware. Details:
     `docs/boot-updates.md`, "The update bundle".
7. **MCU leg:** flash the companion from the SBC (depends on track C).

Steps 2 to 6 are designed in [boot-updates.md](boot-updates.md), whose decisions are
made. The scheme has been run in QEMU on Alpine's stock U-Boot, with the boot script
that came out of it (`research/uboot-ab-exp5.md`).

qdboot writes the card itself and sizes the data partition for it; an image file keeps
a data partition of the image's size. Nothing on the device rewrites the partition
table.

### B. Daemon

1. **Dev loop and boot smoke test** — done.
   - `just run [cmdline…]`: headless x86 QEMU with KVM, serial on stdio, gdb stub. It
     builds with the `quick` profile (no LTO, line tables, still `panic = "abort"`): an
     edit rebuilds in about 1.5 s, against about 35 s for release.
   - `QDOS_LOG=<level>` on the kernel command line sets the serial log level (the kernel
     hands it to init as an environment variable).
   - qdboot caches the packages it downloads, so packing works offline. They are
     verified on every use (see "Package verification").
   - `just smoke` (about 3 s) boots the image nine times in parallel and judges each
     serial log, since QEMU's exit status says nothing (a crash and a clean stop both
     power off). One VM is stopped with ctrl-alt-del from outside; in two the system
     process is killed with sysrq, one of them booted without `qd.root`; in one the
     kernel's OOM killer takes the system process alone, and the supervisor has to
     kill what is left; in three the user process ends early, by breaking the
     protocol, by exiting and by filling its memory limit, each after starting a
     process of its own, and the system has to run on without either; in two it
     ignores SIGTERM, in one of them writing to its log without pause, and the stop
     has to kill it. The first requires "System ready", one INFO marker per behaviour it guards, and the
     supervisor's stop with `code=0`; the others require the supervisor's line for
     their ending; none may print `PANIC`. **A step that changes a behaviour names its
     marker, and adds it first if there is none.**
   - `just smoke [profile] [board]` boots `qemu-x86` (the default, with KVM) or
     `qemu-aarch64` (emulated, about 10 s) and requires the same of both.
   - `just smoke_slow [profile] [board]` (about 35 s) kills the system process after
     it has run for 30 s and requires the reboot; on the x86 board it also panics the
     kernel and requires the watchdog's reset.
   - `just bootchain [profile]` boots the aarch64 image through U-Boot (track A).
   - The tests give QEMU's monitor its commands on standard input: a socket under a
     deep checkout's `target/` had a path too long for a unix socket.
   - The container build (`just rc`) runs the daemon without its hardware layer on the
     host's kernel: a second environment for the stop and the failure of a service,
     with no VM.
   - Not built yet: a data partition that survives rebuilds (when something keeps
     state worth preserving), and pushing a new daemon into a running system (when the
     update work needs it; any such dev-only path is compiled out of release images).
2. **Remove the installer** — done. qdboot pre-formats the data partition and the
   daemon mounts it at `/qdos`; PID1 can no longer format anything.
   - Storage scans `/sys/class/block`, so partitions are found whatever the device is
     called (`vda2`, `mmcblk0p2`, `nvme0n1p2`).
   - Only the root filesystem is mounted, with `nosuid,nodev,noexec`: at first the
     first btrfs labelled `qdos`, now the partition `qd.root` names (A2). Once
     mounted it cannot be displaced or shadowed; a second partition that qualifies
     is refused with a warning. No other filesystem is mounted automatically any
     more.
   - Found and fixed on the way: hot-plug events arrived late or never (the uevent
     socket was read through a stream type that stalls after one message); `btrfs check`
     rejected a filesystem our formatter had just written; the kernel warned about the
     deprecated space cache. The smoke test now hot-plugs a second disk that
     qualifies as the root and requires the refusal.
   - Fixed in B3: a device plugged in after boot got no driver, because modules were
     loaded by modalias only during the boot-time scan. With the fixed list every
     driver is loaded at boot.
3. **Tasks instead of actors** (see below).
4. **Hardening the update path depends on,** in this order:
   - Done, markers first: `just smoke` also boots a system whose system process is
     killed from outside (sysrq, no hook in the daemon): the gate for the supervisor
     on every profile. Until B5 it also booted one whose IPC socket could not be
     bound. That case lost its trigger with the listening socket and is now a kill on
     a boot without `qd.root`; a service that fails on its own, and exit code 1, keep
     unit tests only (`system.rs`).
   - Done: the supervisor reaps every child that ended and ignores one that merely
     stopped (a stopped system process used to read as "exited with 0" and powered
     the device off). It unmounts the root before the reboot or power-off, and `sync`
     stays. Marker: `Unmounted /qdos`. The stop takes 13 ms on x86 with it. The policy
     is unchanged: exit code 42 restarts the machine, anything else powers it off.
   - Done: nothing the image or the environment can lack panics at boot. Missing
     module files mean no modules, the kernel release comes from `uname`, and a
     runtime or a signal handler that cannot be set up ends with the failure code.
     PID 1 powers the machine off when it cannot install its signal handlers or fork;
     it used to panic, or run the system inside PID 1.
   - Seen once and not explained: the ctrl-alt-del test failed on the implementer's
     first run after the supervisor change, with no log kept. About 200 runs since
     passed, on both boards and profiles.
   - Done: when the system process fails, the supervisor reboots the machine, and
     powers it off instead when the failure came within 30 s of the start, so a
     system that cannot run does not loop. Exit code 0 still powers off and 42
     restarts. Marker: `supervisor: rebooting after a failure (code=N)`, required by
     `just smoke_slow`. A failure while the system is being stopped powers off: the
     supervisor's own kill of a hung stop is the stop that was asked for (decided in
     unit tests, not run in a VM). In a trial the boot script consumed, a failure
     always reboots, since the next boot is the old slot (A4).
   - Done: the daemon sets `kernel.sysrq` to 0 once `/proc` is mounted, in the
     hardware layer only, so the container never touches the host's setting. The
     clean-stop test presses a sysrq key first and requires that nothing happens
     (without the write it ends with `code=137`); the kill tests ask for
     `sysrq_always_enabled` on the kernel command line.
   - Done: persistent logs keep only the log of a failure. The system process
     writes its console lines, from DEBUG up, into a 256 KiB ring in memory shared
     with the supervisor. When that process fails (any code but 0 and 42), the
     supervisor writes a header (time, kernel, how it ended, how long it ran) and
     the ring to `/qdos/log/failure` before the unmount, replacing the last one. A
     normal boot writes nothing. Markers: `supervisor: failure log: kept (N bytes)`
     in the kill tests, which fail when the mapping is not shared; the
     failing-service test requires only the attempt, since it races with the root
     mount.
     - A line counts once the ring's byte count covers it, and the reader leaves
       the longest line's worth (4 KiB) of the ring alone, so a line a killed writer
       copied but did not count is never read. Lines are cut at 4 KiB and their
       inner newlines escaped, on the console too.
     - PID 1 reads the ring as raw bytes with every index bounded: the process
       that failed may have written anything there.
     - The directory is 0700 and the file 0600, and the directory must belong to
       PID 1's user, so the less-privileged process to come cannot have put a name
       in it.
     - A failure before the root is mounted keeps no log; the console is the only
       record then. The container keeps none.
     - Not tested: reading the file back after a reboot and the line the next boot
       prints about it (the smoke VMs discard disk writes; the boot-chain harness
       can), a root that refuses the write, and a failed mapping.
     - Left out: the kernel's own log buffer, which is where an out-of-memory kill
       is explained. Anything logged at DEBUG ends up on flash after a failure, so
       nothing secret may be logged at any level (since B5 the daemon sees no key at
       all).
   - Done with the user process (B5): before it unmounts, the supervisor kills and
     reaps whatever is left, only as PID 1, and syncs after that. If the unmount is
     still refused it remounts the root read-only. Marker:
     `supervisor: reaped what was left: N process(es)`, required by a smoke test
     that has the OOM killer take the system process alone (`alt-sysrq-f`), which
     leaves the user process inside `/qdos`. Without the kill that unmount was seen
     to fail as busy. The read-only remount was run once by hand and has no test.
5. **The user process and its connection** (security reviewed): decided, see below.
   The spawner, the protocol, input as descriptors and the display as a lease are
   built.

### C. Companion firmware

Design proposal: [companion-firmware.md](companion-firmware.md), with the ESP32-S3
research behind it in [research/esp32-s3.md](research/esp32-s3.md). In short:

- One firmware, several boards: a board-independent app over small board crates, in its
  own workspace (the ESP32-S3 needs Espressif's Rust toolchain). ESP32-S3 boards first;
  the BL808 joins when its Rust base (side project) has a flash driver and timers.
- A shared `no_std` crate defines the SBC ↔ MCU messages (postcard), used by firmware
  and daemon alike. Built first, ahead of the milestones that need the board: its
  frames, the frozen hello and the session's rules (`support/link`; see "Link" in the
  proposal). The messages come with their first user.
- The chip's ROM download mode is the recovery floor, and the SBC does every update
  through it, with no update code in the firmware (decided).
- The T4-S3 is the first board and the T-Watch S3 the second. One battery feeds both
  sides. What switches the SBC, and which of its USB ports the MCU gets, are settled
  on the bench.
- Seen on the T4-S3 (2026-12-04, [research/t4-s3.md](research/t4-s3.md)): a Linux
  host puts the chip into the ROM's download mode over the USB cable and gets it
  back out, with the firmware not asked and the port never leaving the bus; opening
  and closing the port resets nothing; no eFuse that closes a recovery path is
  burned. The ROM reads, writes and hashes flash without a stub, once it is told
  the flash is larger than 2 MiB.
- Built and run on the T4-S3 the same day: `firmware/` (a hello, a display test and
  firmware broken on purpose) and `support/esprom`, our own client for the ROM, which
  can send eight of its commands and no other. With it the host wrote whole images
  and recovered, every time, from firmware that hangs, panics in a loop, is cut
  short, arms the RTC watchdog or starves the super watchdog. That watchdog is the
  one invariant 1 wants armed, and it keeps counting in download mode: the client
  turns it off 50 ms after the reset, and the firmware must leave it that long.
  The square blinks on the panel (seen by Daniel). Not tried: the reset lines
  from GPIOs.
- Built the same day, milestone 3's SBC side, in QEMU only (see "As built on the
  SBC" in the proposal's "Link"): the companion process (`companion/`). A board
  names its MCU's tty, or USB vendor:product, as `companion =` in its profile; the
  daemon opens that tty raw when it appears and starts the companion on it as uid
  1001, with no capabilities, in a cgroup of its own, and starts it again after it
  ends, after 1 s up to 32 s. The companion runs the link's session and reports only
  the peer's hello, up, down and silent (3 s), which the daemon logs; a bad report
  kills it. Five VM tests play the MCU on a virtio console, on x86 and aarch64. With
  the T4-S3 since: under PID 1 in an x86 VM on 2026-12-05 and on the A7Z on
  2026-12-07 (below).
- Built the same day, milestone 4 in QEMU and host tests (see "As built" in the
  proposal's "Updates"): the image carries the MCU's firmware when its board profile
  names one (`companion_firmware`), and once the slot has committed PID 1 has the
  companion flash it through the ROM when the MCU says another identity or nothing
  for 10 s. The image goes as a read-only descriptor; each flash is counted on
  `/qdos` as it begins, two per image, then the last good image kept there gets its
  own two, and the system runs on whatever happens. `/qdos/companion/manual` turns
  it off. On the T4-S3, with the companion run from the laptop: it flashed a new
  image over an old one in 4.1 s, left the board alone when it ran the image, and
  recovered from a kill mid-flash. On 2026-12-05 the daemon itself, as PID 1 in an
  x86 VM handed the board over USB (`just run_mcu`, profile `qemu-x86-mcu` on
  `linux-lts`), found it by `303a:1001`, flashed it, kept its record across boots
  and fell back to the last good image when the carried one never said hello.

### D. Hardware bring-up

On the desk since 2026-12-03: the Cubie A7Z with a serial console, and the T4-S3.
Since the host's restart of 2026-12-04 it has its USB serial drivers: the T4-S3 is
`/dev/ttyACM0`. The A7Z's console has had a USB serial adapter (a CH343, a
`/dev/ttyACM*`) since 2026-12-05.

- Boot the A7Z with Radxa's stock image first: serial console, DP Alt Mode with the
  glasses, power draw with the PiSugar. The console is done (2026-12-05,
  `research/a7z-stock.md`): Radxa's `rsdk-r9` image from a microSD card reaches its
  login prompt 84 s after the first line, 40 s to the kernel, 17 s of that in
  Allwinner's closed DRAM stage. DP Alt Mode and power draw are still to do.
- Done, as a first contact: the A7Z's boot ROM answers a version query over USB from
  this host, with no driver and no external tool (`research/a7z-fel.md`). It reports
  SoC id `0x1903`, which the published `sunxi-fel` does not know.
- Done 2026-12-04, with our own scripts and no console: code of ours runs in the
  ROM's scratchpad and returns; the secure-boot word reads 0 (not fused, if it means
  what it does on older chips); the host resets the board from FEL and it comes back
  in FEL in under 2 s; and 64-bit code of ours, entered through RVBAR and RMR, leaves
  a marker in SRAM that the host reads after the reset. Done 2026-12-05 with the
  console: 64-bit code of ours, started from FEL, sets up UART0 itself, prints on it
  and resets back into FEL, 3 runs of 3. Next is an SPL through the swap thunk, and
  DRAM, which needs Allwinner's blob (`research/a7z-fel.md`).
- Built 2026-12-05, booted 2026-12-07: `just install a7z`, an SD card image of our A/B
  layout on Radxa's own boot chain and vendor kernel `6.6.98-8-aw2511`, with our
  initrd. Layout, contents and what is to be checked on the board:
  `boot-updates.md`, "On the A7Z". This is a stopgap until the boot chain and kernel
  below are ours; the kernel decision (mainline + patch stack) stands.
- Found 2026-12-06 (`research/a7z-stock.md`, "Why a reboot did not come back"):
  Linux's restart hung on the A7Z where its watchdog reset it, and a reset that finds
  the card at 1.8 V falls into FEL. Built: the slot's device tree drops the SD
  node's UHS modes (`dtb_remove` in the profile; qdboot overwrites the properties
  with NOP tokens, and a property the tree lacks fails the build), so the card stays
  at 3.3 V at the same 25 MHz; and a restart is the emergency restart with the
  watchdog armed at 1 s, since Radxa's watchdog driver, read in its binary, stops
  the timer inside `reboot(2)`. The same driver stops it at probe, so nothing
  guards a panic before PID 1.
- Run 2026-12-07 (`research/a7z-stock.md`, "Our image on the board"): written over
  U-Boot's fastboot, the image boots slot A to "System ready" with the watchdog
  held. A restart hung and the 1 s watchdog reset the board 1.05 s after sysrq's
  reset; it came back to slot A on its own. The root was not mounted: the daemon
  took the partition UUID from the uevent's `PARTUUID`, which Radxa's 6.6 lacks; it
  now reads the GPT of the disk with the `data` partition (07cde82, 244e285,
  79315fd), and on the board it mounts. The watchdog reset went unreported to the
  next boot, so there a watchdog reset is not detected.
- A/B on the board, 2026-12-07: a bundle on a USB card reader in the USB-C port
  (host mode works) was written to slot B and armed, Radxa's U-Boot consumed the
  trial with our script, and slot B committed 30 s after "System ready". A second
  update to slot A was cut short by a power cut. It rolled back to B and was armed
  again (attempt 2 of 3), then committed on the next boot.
- Power-off and restart on the board, 2026-12-07: `boot.scr` starts the ARISC, the
  power-management core (e2297ec). Power-off then works, and a restart resets the
  board 0.70 s after sysrq's reset, five times in a row, instead of waiting for the
  watchdog. A trial crashed by a kernel panic rolled back to A and was armed again,
  then committed. A `uboot.env` drops U-Boot's countdown and USB scan: "System
  ready" now comes about 35 s after power-on, 16.7 s of which is DRAM training.
- The T4-S3 on the A7Z's USB-C port, 2026-12-07: the daemon started the companion
  on `ttyACM0` without privileges, and it came up running the carried firmware
  (identity 27387fc3), so it was not flashed. When unplugged, the companion
  process ended and was started again when the T4 was back. "Companion up" came
  1.3 s after the start.
- Then the boot chain (TF-A + U-Boot), kernel + patch stack and an A7Z device tree.
- Open risk: WiFi. The AIC8800 driver is out-of-tree, and WPA needs a supplicant; with no
  external binaries that means a Rust one.

## Package verification (A1)

Implemented. The layout below was read off the cached x86_64 and aarch64 files and the
index signatures were checked by hand with `openssl` (2026-12-02), not taken from
memory.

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
- **Pins: a lock file per board,** the way Cargo does it. A profile names a release
  branch (`v3.24`, never `latest-stable`) and the packages it wants. `qdboot lock`
  writes `boards/<name>.lock`: for each package its version, repository, size and the
  SHA-256 of the whole file.
  - **A build trusts only the lock.** It takes exactly the file the lock names, from
    the cache or the mirror, and checks its size and SHA-256. It reads no index, and
    with the files cached it needs no network. A package without a lock entry is an
    error, never a fallback to what the index offers. A cached file that does not
    match is deleted.
  - **Locking is where Alpine's chain is checked:** the index signature against the
    pinned keys, then each package against its index entry (`C:` → control →
    `datahash` → data). An index signed for another release or another architecture
    carries an equally valid signature, so locking also requires the index's own
    description to name the profile's release and each entry its architecture.
  - An image is now a function of the repository. The SHA-1 links in Alpine's chain
    matter only at the moment the lock is updated.
  - Alpine's mirrors keep only the newest version of a package on a release branch, so
    a locked version that is neither cached nor on the mirror is an error that says to
    update the lock.
  - Not covered: an older index of the same release, replayed while locking, is
    accepted. It shows as a version going down in the lock's diff, which is reviewed
    like any other change to the repository.
  - Downloads do not follow redirects, so a build talks only to the mirrors named in
    the source. The Librem 5 cannot be locked: postmarketOS's key is not pinned, and
    its mirror redirects.
- Transport stays HTTP: authenticity comes from the signatures.
- The chain is as strong as Alpine's package format: SHA-1 in two places. Replacing a
  package needs a second preimage, which is out of reach, but nothing else should be
  built on these hashes.
- Crates: `rsa`, `sha1`, `sha2` (pure Rust).

**Debian repositories** (2026-12-05, for Radxa's `a733-trixie`):

- **Trust roots:** the profile's `[debian] keys`, each an OpenPGP key file pinned by
  its SHA-256 and the key's fingerprint; a signature by any one of them is accepted,
  so a key rotation is an edit of the profile. The A7Z pins `keys/radxa-archive-2024.gpg`
  ("Radxa APT Key 2024", `EF18 1314 AFE1 8346 94A3 4CC6 5D93 177D 0752 732A`).
- **Locking:** `dists/<suite>/InRelease` (at most 1 MiB before it is verified), a
  cleartext-signed `Release`. Nothing before or after the signed block is accepted,
  and `Release` is read only from the text the signature covers. It must name the
  profile's suite (another suite's carries an equally good signature) and list its
  component and architecture. Its `SHA256` field pins
  `<component>/binary-<arch>/Packages` (uncompressed) by size and hash, and the
  package's entry there pins the `.deb` by `Size` and `SHA256` and gives its path,
  which the lock records (`file`), with the version. An entry of another
  architecture than the profile's or `all` is refused, and so is a package listed
  twice: qdboot does not compare Debian versions.
- **Building** is as for Alpine: the lock's size and SHA-256 of the whole `.deb`,
  from the cache or the repository, verified on every use, offline once cached. Of a
  `.deb` (an `ar` archive) only `data.tar.xz` or `.gz` is read.
- Not covered, as for Alpine: an older `InRelease` of the same suite, replayed while
  locking, is accepted (its `Valid-Until` is not read). It shows in the lock's diff.
- **The signature:** qdboot's own verifier (`qdboot/src/openpgp.rs`, about 390 lines
  without its tests, on `rsa` 0.10): v4 RSA signatures of type "canonical text" over SHA-256 or SHA-512, v4
  RSA keys. Anything else is refused, and so are a critical subpacket it does not
  know, a signature made after its key expired (the expiry comes from the key file's
  latest self-signature, which is not itself verified: the file is pinned whole) and
  one past its own expiry. Today's `InRelease` carries two signatures, by Radxa's
  2025 key (`4AEC 3372 35A9 7EDD 397E 3DCD 67A4 74DD 4040 2951`) and its 2024 key;
  the profile pins both, each verifies on its own, and the 2025 file is the one the
  stock image links as its default keyring. Signatures by keys not pinned, or that
  it cannot read, are passed over. Its unit tests run Radxa's real `InRelease`
  (`qdboot/testdata/`) against the committed key, besides signatures made in the test.
- **Transport:** HTTPS, because GitHub Pages, where the repository is, answers HTTP
  with a redirect. ureq's `rustls` feature added ten crates to `Cargo.lock`: `rustls`,
  `rustls-webpki`, `rustls-pki-types`, `webpki-roots`, `ring` (C and assembly, built
  with `cc`), `untrusted`, `cc`, `find-msvc-tools`, `shlex`, and `windows-sys` 0.52 (not
  built on Linux). Redirects are still refused. Authenticity still comes from the
  signature, not from TLS.

## Baseline

x86 QEMU with KVM on an idle host (2026-12-02, after B2):

- Kernel start → `/init`: 0.7 s. `/init` → "System ready": 0.3 s, a third of it loading
  btrfs. The root filesystem is mounted and DHCP configured 0.1 s later. Ctrl-alt-del →
  power off: 20 ms.
- The smoke test requires all of that, on the `quick` and the `release` profile.

## Tasks instead of actors (B3)

Most actors are not actors: `Storage` probes and mounts once and then idles. The target
shape:

- **Services are tasks** (`network::run`, `Devices::run`; until B5 also `ipc::run`), held by name in
  `system::run()`, which also owns the ordered shutdown. One-shot work (probe a disk,
  read a connector) is a plain function called by the devices task.
- **State is retained:** the bus keeps the last event of each thing that has a state
  (the root, each display, each connected interface, each input device, "ready"), and
  the user process gets them as ordinary events when it says Hello, then the changes.
  This removes the 2 s sleep in the container build. Raw device events are not
  retained, and since B5 not published at all. Typed `watch` channels, as first sketched here, wait for the first task
  inside the daemon that has to wait on a state.
- **Events:** one bounded `broadcast`, which replaced `support/broker`. Until B5 it
  carried envelopes with topic strings, filtered per IPC client by glob patterns; now
  it carries the typed events of the one user process.
- **Requests are typed at the edge:** a request becomes a command on a bounded `mpsc`.
  Nothing the other side sends is published as an event (see Security).
- **The wire protocol stayed frozen** during the migration; B5 redesigned it.
- **Policies:** a service that dies is logged and the system process exits (restart
  policy is B4). A reader that lags is told so and gets the retained state again (there
  is no query request to re-read with); what the daemon holds for it is bounded by the
  broadcast capacity.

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
   - Done, and since replaced by the fixed module list (A1): drivers were loaded
     for devices plugged in after boot. The smoke test still plugs in a USB stick
     that qualifies as the root and requires the refusal (about 1.4 s, most of it
     the kernel's own settle delay). When the uevent buffer overflows, the disks seen
     (but the mounted root), the MCU's tty and the input devices (below) are forgotten
     and the scan runs again, so a lost `remove` of one of them is recovered; for
     network interfaces and displays it is not.
3. **Input devices** — done. They are state of the device task, which is now the only
   uevent reader. The input manager's own socket, its coldplug re-trigger and its
   retries are gone. Marker: a keyboard is announced at boot.
   - Since B5 the daemon reads none of them. The device task announces each with its
     name and kind, and the user process gets the device itself as a descriptor. The
     keyboard readers, the keymap and typed key events are deleted.
   - When uevents were lost, every announced input device is taken back and the scan
     announces what exists afresh: one may have gone, or another taken its number,
     unseen. The readers used to notice that; nothing reads now.
4. **IPC and the bus,** in three steps with slice 5. B5 has since deleted the IPC side
   (the accept task, the per-client tasks, the patterns, the log query); the bus stays:
   - Done: requests are typed at the IPC edge (see Security). `System` no longer reads
     the broker. A log reply larger than a frame used to be dropped whole; the query
     now returns the newest entries that fit.
   - Done: the bus replaced the broker (`system/src/bus.rs`): one bounded `broadcast`
     plus the retained state events. Publishing and retaining share one lock and a
     sequence number, so a client that subscribes gets the matching state and then
     only what is newer. IPC is an accept task and a task per client; `support/broker`
     is deleted. Every `network/*` event now comes from the network task, in the order
     the device task reported it.
   - What a client sees differently: state arrives right after the `Ack` of a
     subscribe; an event arrives once however many of its patterns match;
     `Unsubscribe` removes the pattern it names; at most 32 patterns of 128 bytes; a
     client that lags gets an `Error` naming how many events it missed, then the state
     again; `system/stopping` is delivered and then the connection closes.
5. **`System` is a function** — done. `system::run()` starts the services, announces
   the system ready, and waits for a signal, a client's request, or a service ending on
   its own. It returns how the system ended, and that becomes the exit code: 0 stop,
   42 reboot, 1 failure. `kameo` is gone from the workspace.
   - A service that ends before a stop was asked for is an error naming it, then the
     same ordered shutdown, then exit code 1, which today powers the device off (B4
     changes that). Until this step a failed device loop or IPC socket was only
     logged. When the device task takes the network task with it, the device task is
     the one reported.
   - The shutdown announces that the system is stopping, stops the user process (B5),
     aborts the device task and waits for the network task. Every wait is bounded,
     900 ms together, and the process exits without waiting for blocking calls still
     running. Without a user process a stop takes 10 to 20 ms; with the stand-in about
     210 ms, since it stays until its SIGTERM.
   - Not exercised in a VM since the listening socket went (B5): a service that fails
     on its own, and exit code 1. Nor a failing hardware init, which exits with code 1
     before anything needs an ordered stop.

The tests that depended on the broker (the display hotplug chain, the IPC tests) were
rewritten to assert the same behaviour, not deleted.

`hw/audio` and the audio API (a sysfs probe with no consumer) are already deleted and
return when a feature needs them.

With `panic = "abort"` a panicking service takes the process down at once, without the
ordered shutdown, and the supervisor acts on that.

## The user process and its connection (B5)

No client of the IPC socket was left in the tree once the UIs were gone, so the
protocol was free to change, and the question became what the one real client, the
less-privileged process, needs. The design follows, and all of it is built: the
spawner, the protocol, input as descriptors and the display as a lease.

- **The connection is the identity.** The daemon starts that process and gives it one
  end of a `socketpair`. There is no listening socket, no path, no permission bits, no
  `QDOS_SOCKET`, and nothing else on the device can connect or pretend to be it.
  `SO_PEERCRED` is not needed, because no peer is unknown.
- **Typed messages:** requests carry an id and get one reply with that id; events are
  an enum, not topic strings matched by globs. The process gets the state on connect
  and then the changes, as the bus already does. One codec for both links: `postcard`,
  which the SBC ↔ MCU messages will use, replaces `rkyv`. Frames from the process are
  small and bounded (until B5 a client could make the daemon allocate 1 MiB per frame).
- **Devices are file descriptors** sent over the connection, and the daemon keeps
  discovery and revocation:
  - Input: an evdev fd opened read-only. The daemon keeps its own handle to the same
    open file and revokes it (`EVIOCREVOKE`) when the device goes or the grant ends.
    Keys then never pass through the daemon, which stops parsing them and keeps only
    the power key. This closes "any client can read every key typed". As built, the
    daemon reads no device at all, the power key included (see below).
  - Display: PID1 stays DRM master, so it can draw the first frame, and gives the
    process a lease on a connector, which it can revoke. As built, the lease is of
    the whole card, and the daemon is master only while the process holds one (see
    below).
- **Order:** the spawner first (drop to a fixed uid and gid, no new privileges, no
  capabilities, the socket as an inherited fd), with a small stand-in process in the
  dev image; then the protocol, which lands with that first user; then the fds.
- **When the system process dies,** the user process is an orphan of PID 1. The
  supervisor kills what is left before it unmounts (the step B4 deferred), and only
  when it is PID 1.
- If the system process is rebooted on failure (an open question), restart with
  backoff belongs here: the user process is the one worth restarting in place.

Decided 2026-12-03:

1. The device has no listening socket. Logs and reboot from a development host go
   through the serial console.
2. The user process ships in the slot with the daemon. Both are always the same
   build, so the protocol needs no negotiation, only a version in the first message
   to fail loudly.
3. Input reaches it as evdev fds and the display as a DRM lease, with PID1 as master.
   (Built with one difference: the daemon is master only while a lease is out.)
4. Until the VOS node exists, a tiny test process in the development image stands in:
   it connects, reports what it was given (uid, capabilities, the state it received)
   and stays alive, and the smoke tests use it to prove the spawner. Release images
   do not carry it.

Still open, and last in the build order: how the companion's input arrives, as a
`uinput` device made by the daemon (the process then sees one more evdev fd) or as
typed events. Typed key events have since left the protocol, so the `uinput` device
is the path that needs nothing new from the process.

**Built: the spawner** (`system/src/user_process.rs`).

- The daemon starts `/user`, if the image has one, with one end of a `socketpair`
  as fd 3 and nothing else of its own: no groups, an empty capability bounding set,
  uid and gid 1000 (real, effective, saved), `no_new_privs`, an empty environment,
  `/dev/null` on stdin and stdout, in a cgroup of its own. If any of that fails the
  program is not run.
- Its stderr is logged line by line as `INFO user: …`: decoded lossily, control
  characters escaped, cut at 4 KiB, and limited (see "Built: a limit on its log"). The daemon's own lines about it come from
  `user_process`, so the process cannot write a line that reads as the daemon's.
- When it ends, the daemon warns and goes on: it is not restarted yet, and it
  cannot end the system. At a stop it is told so, then gets 200 ms, SIGTERM, 200 ms
  and the kill of its cgroup.
- The stand-in is `user-test`, named by a board profile (`user = "qdos-user-test"`)
  and packed by qdboot at `/user`. The two QEMU boards carry it, in the release
  cargo profile too, so that the spawner is tested as hardware would run it; the
  hardware boards and the container have none and log
  `No user process in this image`. (Decision 4 said release images do not carry it:
  read here as images for hardware.)
- A smoke test requires the stand-in's whole report, line by line: all four uids
  and gids 1000, no groups, the five capability sets zero, fds 0 to 3 and what each
  is, only its own pid visible in `/proc`, no file created in `/`, `/run` or
  `/qdos`, no socket of the daemon's to connect to, no user namespace, module
  loading off, its cgroup with the limit read back, and no way out of it.
- `tokio::process` cannot be used under eyra: it calls a system call eyra's libc
  does not pass on, and the daemon aborts. std's `Command` does the fork and exec,
  and the daemon waits on a pidfd, which also means it never signals a reused pid.
- The smoke tests now boot with `quiet`, as the boards do: kernel lines cut into
  the report otherwise. It hides the kernel's own line about an OOM kill.
- Every descriptor the daemon opens was checked to be close-on-exec, in the source
  and in the VM. One was not: the uevent socket, now fixed.

**Built: the protocol** (`system-api`, `system/src/user_process/connection.rs`).

- `system-api` is now this protocol and nothing else: serde types encoded with
  `postcard`, one message per datagram of the socket pair.
  - From the process: `Hello { version }`, then `Request { id, Shutdown | Reboot }`.
    None varies in length; the largest takes 7 bytes and the limit is 16.
  - To the process: `Hello`, `Reply { id, Ok | Refused }`, `Event`, and `Lagged`. The
    limit is 64 KiB, room for a display with a thousand connectors.
- At its Hello the process gets the state as events (the root, each display, each
  input device, each interface, "ready"), then the changes, never an event older than
  the state it got. "Stopping" is state as well, so a process that fell behind still
  learns of it.
- The daemon never waits for the process. When its socket is full, events are dropped,
  and once it reads again it gets `Lagged` and the state. The daemon holds one reply
  or one state for it at most, and reads no further request while it does.
- What the process sends is checked: a datagram over the limit is seen at its full
  length, not cut; a message must use the whole datagram (postcard alone accepts
  trailing bytes); descriptors sent along are closed by the kernel; the first message
  must be a Hello of this build's version, and there is no second. Any fault, or the
  connection closed, is one WARN, and the daemon kills the process and whatever it
  started: a live process with no connection is worse than a dead one. It is not restarted
  yet. Tests feed 200 000 arbitrary datagrams and every prefix of the valid ones to
  the decoder.
- The stop is bounded: `Stopping`, 200 ms, SIGTERM, 200 ms, the kill, 100 ms; then the
  device task 300 ms and the network task 100 ms. That is 900 ms, inside the
  supervisor's kill 2 s after ctrl-alt-del and 1 s after a SIGTERM to PID 1. A smoke
  test runs all of it, with a stand-in that ignores SIGTERM: killed 402 ms after
  `Stopping` on x86 and about 415 ms on emulated aarch64, and the system still ends
  with code 0.
- Deleted with the listening socket: the accept loop and its per-client tasks, topic
  strings and glob patterns, `QDOS_SOCKET` and `/run/qdos`, `rkyv` in the daemon, the
  log query and the structured log ring only it read, and the network requests
  nothing sent. The two commits remove 582 lines net, and the release daemon is 65 KB
  smaller. The failure log holds the same lines as before, compared on a killed boot:
  only the IPC task's own line is gone.
- The stand-in says Hello once `/qdos` is mounted and prints what it gets. The smoke
  tests require, in any order: the Hello, "ready", the root, the display, the
  keyboard, and the network connected; and at a stop `system stopping` before the
  process is stopped. The interfaces and other input devices are left out: they
  differ between boots and boards.

**Built: input as descriptors** (`connection.rs`, `system/src/hw/input.rs`,
`rusty-input`).

- Each `DeviceAdded` comes with one descriptor in its datagram (`SCM_RIGHTS`): the
  evdev device, opened read-only and non-blocking. Only this and a display's `Ready`
  carry one.
  `Key` events are gone from the protocol; its version stays 1, because the stand-in
  is its only speaker and ships in the same image.
- The connection owns the grants. It opens a device when its `DeviceAdded` is about
  to go out, keeps its own descriptor of that open file and sends a copy. A device
  that cannot be opened is not announced, and no removal is sent for one the process
  was never given.
- Dropping a grant revokes it (`EVIOCREVOKE`): every copy, in the process or its
  children, fails with `ENODEV`, and a grab through it is released. That happens
  before its `DeviceRemoved` goes out; when its event is dropped on a full socket; at
  `Lagged`, for all of them, and the state that follows opens each afresh; and at
  every end of the connection (a stop, a protocol fault, the process's own end),
  before the socket closes.
- The daemon never reads a grant's open file: the process shares its status flags
  and could make the read block. A reader with an open file of its own would not do
  either, since it gets nothing while the process holds a grab. A power-key reader
  therefore means not giving that device to the process.
- The stand-in prints, for each device, that its descriptor is read-only, the name
  read through it (which must be the announced one), and that opening the device
  again through `/proc/self/fd` is refused, since no revoke would reach that open
  file. It also reports that it cannot open `/dev/input/event*` itself. The smoke
  tests send the key `a` from QEMU's monitor and require the stand-in's line for it,
  read through the descriptor; at a stop they require, in order, `system stopping`,
  `No such device` from the keyboard's descriptor, and the process stopped. Seen to
  fail first: no descriptor sent; no revoke (the read then says "try again"); the
  reopen line missing.
- Host tests give the connection pipes instead of devices, and check which copies
  are left open after each case; a pipe cannot be revoked.
- The second commit deletes 307 lines of the daemon against the 120 the first adds,
  and the release daemon is 9.5 KB smaller on x86.
- Not tested: a revoke at a real unplug, `Lagged` with a real device, a grab and its
  release, and the revoke before the kill after a protocol fault (no VM run reaches
  any of them). That the revoke precedes the close holds by construction: the
  stand-in reads after the end, so it would rarely see the other order. The recovery
  after lost uevents has a host test with virtual keyboards, not a VM one.

**Built: the display as a lease** (`connection.rs`, `support/rusty-drm`).

- Each card's `Ready` comes with one descriptor: a DRM lease of every CRTC and
  connector the card has at that moment. `ConnectorChanged` and `Lost` carry none.
  `DisplayInfo.dev_path` is gone: it named a node the process cannot open.
- One grant mechanism serves input devices and cards. For a card the connection opens
  `/dev/dri/cardN`, which makes that open file the card's master (the first open of
  a card that has none is), leases through it, keeps the card's file as the grant
  and sends the lessee. Closing the file ends the lease: the kernel revokes a
  master's leases at its close, so there is no revoke call and no lease id. The
  rules are those of input: before `Lost` goes out, on a dropped event, at `Lagged`,
  at every end of the connection. A grant is dropped before its replacement is
  opened, since a card's second open would not be its master. A card that cannot be
  leased is not announced.
- Two departures from the design above:
  - The lease is of the whole card, not of one connector. The daemon's events are
    per card, and it then needs no policy for pairing CRTCs with connectors.
  - The daemon is master only while the process holds a lease, and it draws nothing.
    An image without a user process never opens the card. A first frame from the
    daemon would need a hand-over.
- The DRM ioctls are written by hand in `rusty-drm`: resources, a connector, a lease,
  a dumb buffer, a framebuffer, a mode set. A test pins each opcode and each struct's
  size to the values of the host's kernel headers. The daemon calls three of them;
  the rest is the stand-in's. A card's name, which becomes part of the path opened,
  must be `card` and a number.
- The stand-in, through the lease, lists what it holds (one CRTC, `Virtual-1`), sets
  the connector's first mode with a dumb buffer of its own (1280x800 on both QEMU
  boards), and tries to open the lease again through `/proc`, which is refused. It
  also reports that it cannot open `/dev/dri/card0`. After its connection ended it
  tries again: a new buffer and framebuffer can still be made, the mode set is
  refused (`Permission denied`), and the lease lists no CRTC and no connector, the
  same on both boards. The smoke tests require all of it, the last after the
  keyboard's revoke. Seen to fail first: no descriptor sent; the card's file leaked
  at the end, after which the mode still sets.
- Measured in the VMs: dropping the card's grant at a stop takes 13 to 34 µs on x86
  and about 1.5 ms on emulated aarch64, and the stop's total is unchanged (203 ms and
  about 238 ms). Both kernels have the framebuffer console; nothing of it was seen
  at the drop. The stand-in's last line after the end, which the smoke test needs
  before the process is sent SIGTERM at 200 ms, came 22 ms after `system stopping`
  on emulated aarch64.
- Not tested: `Lost` with a real card, `Lagged` with one, a second master and a card
  that fails to lease (host tests with pipes only). No hardware: opening a card or
  closing its master may take far longer there, and the close can run a mode set of
  the console inside the stop, which has 100 ms to spare.

**Built: the process is its cgroup** (`hw::user_cgroup`, `system/src/user_process.rs`).

- Seen first, in a new VM test: a process the stand-in had forked survived both the
  kill after a protocol fault and the stand-in's own exit. It ran on as uid 1000,
  unwatched, until the supervisor's last kill (`reaped what was left: 1
  process(es)`).
- The daemon mounts cgroup v2 and makes the cgroup `user`, limited to 1024 processes
  (threads count too; the figure is a guess) and to all memory but a reserve (see
  "Built: a memory limit"). The process joins between fork and
  exec, before it drops its privileges, by writing itself into a `cgroup.procs` the
  daemon opened; if it cannot, the program is not run. As uid 1000 it cannot leave:
  the stand-in tries to move to the root cgroup and is refused.
- Every kill is the cgroup's (`cgroup.kill`): after a protocol fault, as the last
  step of a stop, and whenever the first process has ended, by itself or on
  SIGTERM. Nothing it started outlives it. The daemon does not wait for the cgroup to
  empty; the supervisor's last kill stays behind it.
- The set-up is in the hardware layer, which the container build and the host tests
  do not have: no test reaches for the host's cgroups. Three fallbacks, each one
  WARN: without cgroup v2 the kill is of the first process alone, as before;
  without the process controller the limit is missing (and without the memory
  controller the memory limit, a WARN of its own); without `cgroup.kill`
  (before Linux 5.14) the kill falls back the same way. The second runs in a smoke
  test, booted with `cgroup_disable=pids,memory`: the process is in its cgroup, has
  no limit, and is killed at the stop. The other two were not run: both QEMU kernels
  have what they need, and the A733's kernel is not known.
- Three smoke tests, each with a word on the kernel command line. For two the
  stand-in forks a child that only waits, then sends a second Hello
  (`qd.user-test=second-hello`) or exits (`=exit`). They require the daemon's lines
  for that ending, the supervisor's reap of the child before the stop, a clean stop,
  and nothing left over at it. Both seen to fail against the daemon without the
  cgroup. For the third it ignores SIGTERM (`=ignore-term`), and the stop must end
  with `User process stopped: signal 9`: seen to fail with `signal 15`. The
  stand-in's report gained its cgroup (`0::/user`), the limit read back and the
  refused move, seen to fail without the join; and how many pids the root cgroup's
  list shows it, some 80.
- How long a kill takes to show as an exit: after a fault 0 to 40 ms on x86 and 15
  to 122 ms on emulated aarch64 (53 runs), at a stop 2 to 4 ms and 13 to 48 ms (34
  runs), where the stand-in has closed its devices by then. The likely cause: a
  process's end closes what it holds, and for each input device closed the kernel
  waits out an RCU grace period (`evdev_release`, read in v6.18; timed on the
  development host, closing one takes 4 to 9 ms). Not isolated in the VM: the x86
  board has two input devices and the aarch64 board one, and what the stand-in held
  at each kill is not known. So after a fault the daemon waits for the exit without
  a limit, and gives up only if the system stops; the limit was 100 ms. At a stop
  the kill keeps its 100 ms, after which the WARN is `did not stop` and the
  supervisor reaps. A process with many input devices open can overrun that.
- The stop's total is unchanged: about 204 ms on x86 and 240 ms on emulated aarch64.
- Not tested: two of the three fallbacks; a join that fails; the process limit being reached; a
  stop that arrives while a killed process has not ended (`did not end`); any
  hardware. One run took 122 ms, past the old limit, but after the change: the wait
  without a limit was not seen to fail first as a test. A spawn that fails half-way,
  with the program already running, kills the first process only.
- The stop's 100 ms is what the two smoke tests of a process that ignores SIGTERM
  lean on. If one fails on emulated aarch64 with `did not stop`, look there first.

**Built: a limit on its log** (`read_lines` in `system/src/user_process.rs`).

- The process may log 8 KiB at once, then 2 KiB a second, counted as logged: with
  the logger's prefix and with control characters escaped. Past that the daemon
  leaves its pipe unread, so the process blocks in its write: no line is dropped,
  nothing counts drops, and the daemon spends no time reading a flood. A host test
  with the clock paused pins the rate, and that an hour of quiet earns no more than
  the burst; seen to fail without the limit, and without that cap.
- Why: the log is the serial console, written as each line comes, and the ring kept
  for a failure. A console of 115200 baud carries about 11 KiB a second, and the
  stop has 1.1 s to spare inside the supervisor's 2 s: the burst and the rate take
  0.9 s of it at most.
- Measured before the limit, with a stand-in that writes 4 KiB lines without pause
  and ignores SIGTERM (`qd.user-test=flood`), about 250 KiB a second on the x86
  VM's console:
  - On aarch64 a stop during the flood ended cleanly, in 480 ms.
  - On x86 the VM no longer heard its keyboard: ctrl-alt-del did nothing in 15 s,
    and a sysrq key printed nothing, though sysrq passes through no process. The
    daemon was never asked to stop. With the process's lines kept off the console
    (`QDOS_LOG=warn`) the same stop took 500 ms, after 30 s of flood. So the cause
    is the volume on the emulated serial port; which part of the emulation was not
    looked for.
  - The watchdog did not fire in 16 s and in 30 s of flood on x86.
- With the limit the smoke test of that stand-in passes on both boards: it is
  stopped with `signal 9` and the system ends with code 0.
- After the process ends, what is left in its pipe is still read at the rate: a
  process that flooded and then crashed has its last words up to half a minute late
  (the pipe holds 64 KiB), or not at all if the system stops first.
- Measured on a slow console, by hand: the x86 VM's serial port as a pipe of one
  page, which a script drains at 11.5 KB a second (115200 baud). The guest is held
  back as by a real port: the flood's 4 KiB lines are logged 356 ms apart.
  - Without the limit (a build with the burst unbounded) the daemon's own lines wait
    their turn: the keyboard's `ready` line came 1.4 s late. A stop did not finish:
    the supervisor killed the system process at its 2 s, with the watchdog left
    running.
  - With the limit and ctrl-alt-del at the first flood line, 13 runs: the stop took
    0.42 to 0.89 s, the longer ones with the daemon's lines waiting behind the
    burst. None came near the 2 s.
  - In 3 of the 13 the last lines, the supervisor's `powering off` among them,
    never left the machine: the kernel powers off with bytes still in the tty's
    buffer, and nothing waits for the console to drain.
  - Not kept as a test: for that reason its ending cannot be read reliably. The
    aarch64 board was not run this way. No hardware.

**Built: a memory limit** (`hw::user_cgroup`, `oom_kill` in
`system/src/user_process.rs`).

- Decided 2026-12-04: the process may use all memory but a fixed reserve for PID 1
  and the kernel. The reserve is 256 MiB (`hw::RESERVE`), the system process's
  share included: a choice, to revisit once the A7Z's RAM is measured. The daemon
  enables the memory controller for `user` and writes `memory.max`, the total less
  the reserve. The companion process runs outside `user`, in a cgroup of its own
  with at most 16 MiB, so it counts against the reserve. The total is the kernel's,
  from `sysinfo(2)`: the figure
  `/proc/meminfo` prints as MemTotal, without text to parse. On the x86 VM
  (`-m 1024`) the process may use 715 of 971 MiB.
- If that leaves less than 64 MiB, no limit is written and the daemon WARNs: a
  smaller one would leave the process nothing to run in, and the kernel's OOM
  killer chooses as before the limit. Only a host test runs it.
- `memory.oom.group` is 1: an OOM kill takes every process in the cgroup at once, as
  the daemon's own kills do, so no part of the process runs on without the rest. It
  is written with the controller, limit or not, so that by the kernel's
  documentation it holds for the system-wide OOM killer too (not run).
- As with the process limit, without the controller the process starts in its
  cgroup, unlimited, after a WARN; the smoke test booted with
  `cgroup_disable=pids,memory` runs it.
- When the process has ended the daemon reads its cgroup's `memory.events`. If
  `oom_kill` is not 0 it WARNs `User process was killed for want of memory`, then
  `it reached its memory limit` if `oom` (raised only at the cgroup's own limit) is
  not 0 either, or else `the system ran out of memory`. Nothing else changes: as
  after any end, the process is not restarted and the system runs on.
- A smoke test (`qd.user-test=oom`): the stand-in forks a child that only waits,
  then fills 16 MiB blocks until it is killed: about 0.25 s on the x86 VM and 1.2 s
  on emulated aarch64, both with the boards' 1024 MiB. It requires `User process
  ended: signal 9`, then the limit's line, the child's reap before the stop, and a
  clean stop. The stand-in's report gained `memory.max` (a number) and
  `memory.oom.group: 1`. Seen to fail against the daemon before the limit: no
  memory files in the report, no WARN in the boot without the controller, and the
  system-wide OOM killer took the stand-in, logged only as `ended: signal 9`. Seen to
  fail too with only the write of `memory.max` taken out: the report read
  `memory.max: max`, and the daemon's line was `the system ran out of memory`. In
  neither did the OOM killer take the system process. Passes on both boards, x86 in
  `quick` and `release`; 20 times alone and 5 times with the rest of the suite on
  x86.
- Once, by hand with the kernel's log on (`loglevel=7`; `quiet` hides it): the kill
  was `CONSTRAINT_MEMCG` in `/user`, and the kernel's group kill took the child too,
  before the daemon's kill. The test cannot tell the two apart, so its reap of the
  child is not ordered against the daemon's lines.
- In every run looked at, the daemon saw the connection reset before the exit, and
  logged `broke its connection ... killing it` first (an open item below).
- Not shown: any hardware; the too-small case in a VM; the group kill in a test
  (seen by hand only); whether 256 MiB covers the system process, the initramfs
  and the kernel on the A7Z.

Open after these slices:

- A read-only descriptor cannot set a keyboard's LEDs or play force feedback. A
  writable one would let the process inject events into the kernel's own handlers
  (the console's ctrl-alt-del among them). Open until the remote has a vibration
  motor or a light on an input device.
- Nothing reads the power key.
- The daemon draws nothing, so until the process sets a mode the screen is the
  kernel's console's. Whether the console takes the screen back while no lease is out
  (between a `Lagged` and the state that follows, and after a stop) was not observed.
- Overlay planes are not leased (a CRTC brings its primary and cursor plane), and a
  connector that appears after the lease was made, as with DisplayPort MST, is not
  in it.
- The process may use all memory but a reserve of 256 MiB: a choice, to revisit
  once the A7Z's RAM is measured. Below 64 MiB left it has no limit, and the OOM
  killer then takes the largest process, which may be the system process. The
  limit of 1024 processes is a guess.
- The logger writes the serial port synchronously, from whichever task logs: a slow
  console slows the daemon, whoever fills it.
- At power-off nothing waits for the console. On a slow console that is behind, the
  last lines are lost (seen in the VM, during a flood). A bounded wait for it to
  drain, in the supervisor's ending, would keep them.
- Nothing limits how often it sends requests, beyond the one pending reply, and there
  is no deadline for its Hello: a process that never says it runs on, unserved.
- A process that exits on its own can be logged as having closed its connection, and
  as killed, before its real exit status.
- After a SIGTERM to PID 1 the supervisor kills at 1 s, which leaves 100 ms over the
  stop's bound.
- `support/conduits` has no user: the daemon hands out descriptors with a plain
  `sendmsg`. It stays only if the VOS node wants it.
- The spawn relies on fd 3 being in use in the system process (the supervisor's
  signal socket is there). A fork and exec of our own would not, and would drop
  std's process code (about 60 KB of the daemon).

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

- **Gone: any local process could connect, and a client could forge events.** The
  listening socket had no peer check, took its path from PID 1's environment
  (`QDOS_SOCKET`), and until B3 published whatever a client sent to a request topic.
  All of it is deleted (B5). The daemon's only peer is the user process it starts,
  over a socket pair, and what that process sends is two typed requests, checked as
  described under B5.
- **New: the user process can stop the device.** `Shutdown` and `Reboot` are requests
  it may send, where before only root could ask. One that sends `Reboot` within 30 s
  of each boot keeps a trial from ever committing, and so holds back every update;
  one that sends it at any time makes the device unusable. Nothing limits this yet.
  It also reads every key typed, now from the devices themselves.
- **New: what an input descriptor allows** (B5; read in the kernel's `evdev.c`
  and `input.c`, 6.18). Read-only stops the process from writing events into a device. The driver
  checks no mode for its ioctls, though, so the process can still:
  - grab a device, which hides it from every other reader, the kernel's console
    included: ctrl-alt-del and sysrq from that keyboard stop working until the
    revoke, which releases the grab;
  - change its key table, repeat rate and axis ranges, which change the device for
    everyone and are not undone by the revoke.

  After the revoke every ioctl and read is refused. The process cannot open a device
  again by itself, by its node or through `/proc`. A system process that is killed
  revokes nothing: the descriptors live until the supervisor kills what is left.
- **New: what a display lease allows** (B5; read in the kernel's `drm_auth.c`,
  `drm_lease.c` and `drm_ioctl.c`, 6.18). While it holds the lease the process owns
  the screen. Its descriptor is an open file of the card, so the driver's whole
  ioctl surface is its to call, and stays so after the lease ended: only the outputs
  are taken back (measured: buffers and framebuffers can still be made). Buffers are
  kernel memory it can allocate without limit; whether they count against its
  cgroup's memory limit was not checked. It cannot lease further, make itself
  master, or open the card by itself. If the system process is killed the lease ends
  by itself, as the kernel closes the card's file (from the source; not run).
- **Fixed: a malformed DHCP reply could crash the daemon.** The parser crate
  (`dhcparse` 1.0.0) panics on an address option shorter than 4 bytes, and any machine
  on the local network could send one while DHCP ran. The client now parses the few
  fields it needs itself, with nothing that can panic on packet contents, and its tests
  fuzz the whole receive path. The crate is no longer a dependency. It is not
  expected to be fixed upstream, so no report is planned.
- **Fixed: plugging in a device could load any driver in the initrd.** The device
  named the driver through its modalias, as on any Linux system with udev, and the
  daemon matched that string against every alias pattern inline in its device loop.
  The daemon now loads the board's fixed list at boot and reads no modalias (A1):
  the image holds no other module, and nothing a device sends picks one. What is
  left is the drivers in the list themselves, each of which binds to whatever
  matching device is plugged in. Once the list is loaded the daemon switches module
  loading off until the next boot (`kernel.modules_disabled`): the daemon itself
  cannot load one then, from the image or from a file written later.
- **Fixed: any keyboard could end the system.** The kernel's sysrq keys were all
  enabled, on the serial console too: one kills every process, and others reboot or
  crash the machine at once. On the device that is any keyboard plugged in, or
  anything that presents itself as one. The daemon now turns them off at boot (B4).
  Whoever sets the kernel command line can turn them back on, and owns the device
  anyway. The QEMU aarch64 board's slots do so on purpose, for the boot-chain test.
- **Narrowed: the root filesystem was found by its label,** which any disk can
  carry. It is now the partition whose UUID the boot script passes, and the daemon
  reads no other device's filesystem (A2); of a disk with a partition named `data` it
  reads the GPT, to learn that partition's UUID, through a reader that checks before
  it uses, and waits at most 5 s for it (since 2026-12-07). What is left: every card written from
  one image file has the same UUID, and the running system shows it in
  `/proc/cmdline`. A disk made to carry it and attached before the scan can still be
  seen first. Closing that takes knowing which device the board boots from.
- **What the uid boundary leaves the user process** (measured with the stand-in,
  B5). It shares the daemon's network, mount and pid namespaces. It can read
  `/proc/cmdline` (the root's UUID), `/proc/mounts`, `/proc/net`, `/sys`, and every
  file of the initramfs, the daemon's binary included. It can open network sockets
  and listen on high ports, read routes over netlink, and receive every hot-plug
  event. It cannot read the kernel log, open a raw or packet socket, see another
  process in `/proc`, or open any device node but `null`, `zero`, `full` and the
  random ones. **Fixed on the way:** it could become root of a user namespace of its
  own, which exposes much more of the kernel; the daemon now sets
  `max_user_namespaces` to 0 at boot. Its own mount and network namespaces are a
  later step. Since it has a cgroup, the cgroup tree is mounted, and it can read it:
  the stand-in counts some 80 pids in the root cgroup's list, the daemon's
  processes and the kernel's threads, which `/proc` hides. It can write none of it
  (tried for the one file that would move it out).
- **Fixed: what the user process started could outlive it.** The daemon killed one
  process, by its pidfd. A process that one had started ran on as uid 1000 after a
  protocol fault, with the devices revoked but everything else it had, and after
  the first process's own exit too. The process now runs in a cgroup it cannot
  leave, limited to 1024 processes, and every kill takes the whole cgroup (B5).
- **Narrowed: the user process could take all memory**, and the OOM killer then the
  system process once it was the larger. It may now use all memory but 256 MiB, and
  an OOM kill takes its whole cgroup (B5). What is left: whether 256 MiB is enough
  on the A7Z, and kernel memory it makes outside its cgroup's charge, if any.
- **Narrowed: the user process could fill the log without limit.** Each line it
  wrote went to the serial console, which the daemon writes as the line comes, and
  to the ring kept for a failure, which it could empty of the daemon's own lines
  within a second. On the x86 VM such a flood left the machine deaf to its
  keyboard. Its log is now read at 2 KiB a second past a burst of 8 KiB, and it
  waits in its write for the rest (B5). What is left: on a slow console the
  daemon's own lines wait their turn behind its burst, and a stop then takes up to
  0.9 s instead of 0.4 s (measured in a VM).
- **Fixed: the uevent socket was inherited by any process the daemon started.** It
  was not close-on-exec.
- **Fixed: qdboot's packages were verified but not pinned.** A build now takes exactly
  what the board's lock file names (A1).
- **Fixed: any crash, and any service that ends, powered the device off.** It now
  reboots, and powers off only when the failure came within 30 s of the start (B4).
  A system that fails every time after those 30 s reboots for as long as the battery
  lasts.

The daemon's one client is the user process. It can shut the system down or reboot
it, and it reads every key typed, from the devices, which it can also grab. It owns
the screen while it holds the card's lease. It can no longer read the log.

## Next

The decisions of 2026-12-03 unblock every track. In this order, each step with its
plan reviewed first:

1. **A, milestone 1:** done. The image boots through U-Boot and the daemon mounts
   the partition `qd.root` names and no other.
2. **Fixed module list:** done.
3. **B4:** done.
4. **A, milestone 2: trial and rollback:** done, but for arming from the daemon,
   which comes with the updater.
   Since then, milestone 3: the watchdog is built, on the x86 board; and milestone
   4, the updater, done 2026-12-04. Milestone 5 is the A733's own boot chain (D).
5. **B5:** done: the spawner with the test process, the protocol, input as
   descriptors, the display as a lease, the process's cgroup and the limit on its
   log. What each leaves open is listed in its section.
6. **C, milestone 1:** done: the firmware runs on the T4-S3 from its own workspace,
   and the panel lights. **Milestone 2** (recovery from the laptop): done,
   with our own client. **Milestone 3** (the link): done, in QEMU and between the
   laptop and the T4-S3. **Milestone 4** (the SBC-driven update): done in QEMU and
   host tests, and on the T4-S3 under PID 1 in a VM. Next is milestone 5, power,
   which needs its hardware settled on the bench.
7. **D, on Radxa's boot chain:** done 2026-12-07. Our image boots on the A7Z, and
   its updates commit and roll back after a power cut and after a kernel panic.
   Power-off and restart work through the ARISC. The T4-S3 runs as the companion
   under PID 1 there. Not run on the board: an MCU flash driven by the A7Z.

The next phase, in no fixed order yet:
- Suspend through the ARISC, woken by the companion, for a wake in about a second.
- A shorter cold boot: Allwinner's first stage trains DRAM for 16.7 s on every
  boot, and U-Boot loads a slot at 5.7 MiB/s.
- The PiSugar: its watchdog, power switching and RTC wake over I2C.
- Companion milestone 5 (power), DP Alt Mode with the glasses, an MCU flash
  from the A7Z, the release signing key, and our own boot chain.

## Open questions

**Decisions needed, and what each unblocks:**

- None open. The answers of 2026-12-04 and 2026-12-05 are in "Decisions". Still to
  fix within them: the size of the user process's memory reserve (256 MiB for now, to confirm with the
  A7Z's RAM in hand), and the release signing key.

**Built one way, reversible, to confirm or turn around:**

- The system process feeds the watchdog; the approved design had the supervisor feed
  it on a heartbeat (A5).
- A display lease covers the whole card, and the daemon is DRM master only while the
  process holds one; the approved design had a lease per connector and PID 1 always
  master, to draw the first frame (B5).
- The daemon reads no input: the power button's device goes to the user process with
  the others. A daemon that is to read it must keep that device to itself (B5).
- Input descriptors are read-only, so the process cannot drive a vibration motor or
  an LED on an input device (B5).
- The companion link sends a hello about once a second in each direction while the
  SBC is on: it is the heartbeat, and what resynchronises after a reset (C).
- The companion's flashing client is our own (`support/esprom`), not `espflash` as a
  library, which the proposal left open until milestone 2 (C).
- The MCU's update: two flashes per image, then the last good image's own two; 10 s
  for the MCU's hello; images up to 4 MiB; the counts of 8 images kept. All choices
  (C, milestone 4).
- `firmware/` holds one board crate, `boards/t4-s3`, in a workspace of its own; the
  link task is in `firmware/app`, board-independent and host-tested, and
  `firmware/sim` runs it on the host, both in the main workspace (C).
- The firmware's build names its linker, because on the development host
  Espressif's `xtensa-esp32s3-elf-gcc` is a link to the generic compiler and links
  for the wrong byte order. Restoring the wrapper would make the line unneeded (C).
- `support/conduits` has no user left; it stays only if the VOS node wants it.
- The user process can read the cgroup tree, and so the pids of every other
  process, which `/proc` hides from it. Hiding the tree would take the stand-in's
  proof of its limit and of the refused move with it (B5).
- After a protocol fault the daemon waits for the killed process's exit without a
  time limit; only a stop ends the wait (B5).
- The user process may run 1024 processes and threads: a guess (B5).
- The user process may use all memory but 256 MiB, kept for PID 1, the system
  process and the kernel; with less than 64 MiB left over it has no limit. Both
  figures are choices, to revisit once the A7Z's RAM is measured (B5).
- The user process's log is limited to 8 KiB at once and 2 KiB a second, and past
  that it blocks in its write instead of losing lines: a process that logs heavily
  runs slower. The figures come from a 115200-baud console (B5).
- The OpenPGP verifier for Debian repositories is our own, on `rsa`, not the `pgp`
  crate: `pgp` 0.21 with its default features off would have added 90 crates to
  `Cargo.lock` (and moved `rand` from 0.8.5 to 0.8.8), a second RSA implementation (`rsa` 0.9) and every cipher and curve of
  OpenPGP among them, for one RSA signature check (A1).
- Of a Debian package only the kernel, the device tree, the firmware blob and the
  selected modules are packed, while an Alpine package is packed whole; a package
  listed twice in a Debian index is an error rather than the newer version (A1).
- The A7Z's module list holds `uas` beside `usb_storage`: with UAS in the kernel,
  usb-storage leaves a stick that speaks UAS to the uas driver (`usb.c` of 6.6.98).
  Its command line keeps Radxa's hardware arguments and drops `splash`,
  `console=tty1`, the cgroup v1 flags and `kasan=off` (D).

**Open:**

- Companion power on the bench: what switches the SBC (a load switch after the
  PiSugar, the PiSugar's own I2C control, or a power pin on the A7Z), and which SBC
  USB port the MCU gets, given that the glasses need the DisplayPort one.
- The flashing client under eyra, and on the A7Z's USB port.
- How the companion's input reaches the user process: a `uinput` device made by the
  daemon, or typed events (B5).
- Does a host-process test harness replace the container mode (`just rc`)? B3 did not
  need one. The smoke tests now cover the stop and the failure of a service in the VM;
  what the container still gives is a run on the host's kernel without one.
- The module lists of the Pi and Librem 5 boards need the hardware to check. With the
  fixed list a profile without one cannot be built, so they need a first guess.
- The Librem 5's packages are not locked: its U-Boot comes from postmarketOS, whose
  key is not pinned. It stays a target as it is.
- The A7Z image with its root mounted (it boots, 2026-12-07), and the checks listed
  in `boot-updates.md`, "On the A7Z".
