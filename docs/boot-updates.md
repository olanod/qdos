# Boot and updates

Design for track A of the [roadmap](roadmap.md), 2026-12-03. Its decisions were made
the same day (see the end); what is built is tracked in the roadmap. The facts come
from two sets of notes:

- [research/uboot-ab.md](research/uboot-ab.md), the research; "§" below refers to it;
- [research/uboot-ab-exp5.md](research/uboot-ab-exp5.md), an experiment that ran this
  scheme in QEMU on Alpine's U-Boot, stable (2026.04) and edge (2026.10); "E" below
  refers to its items. Its boot script is `research/uboot-ab/boot-exp5.txt`.

**Verified** means one of the two ran it. **Unconfirmed** means read somewhere, not run.

## What it has to do

- Replace the whole OS in one step. The OS is a kernel, a device tree and an initrd; the
  initrd holds all of userspace, the daemon included.
- Go back to the previous OS, with nobody present, when the new one does not come up
  healthy.
- Survive a power cut at any moment.
- Be developed and tested in QEMU. Hardware swaps the board profile and the bootloader.

## Invariants

1. **Writing one slot cannot damage what the other slot needs to boot.** The running
   slot is never written.
2. **A new slot gets one attempt.** Unless it declares itself healthy, the next boot is
   the previous slot.
3. **Every state change is one small write to one of two copies.** The other copy stays
   valid, so a torn write loses the change and nothing else.
4. **A normal boot writes nothing.**
5. **Nothing irreversible happens to shared data before the new slot commits.** `/qdos`
   is shared by both slots, so a new version that migrates data does it after commit.
   The companion MCU is flashed after commit too (roadmap, "Rules across SBC and MCU").

## Layout

| # | Name | Content | Written by |
|---|---|---|---|
| | (gap) | bootloader blob; on the A733 at 128 KiB, so partition 1 starts at 16 MiB | image builder |
| 1 | `boot` | FAT32 holding `boot.scr`, and `uboot.env` on a board with one | image builder, never again |
| 2, 3 | `state1`, `state2` | raw; one 4 KiB state blob each | Linux and U-Boot, see "State" |
| 4, 5 | `slot-a`, `slot-b` | FAT32 holding `Image`, `initrd`, `dtb`, `cmdline` | image builder; the updater, as a whole image, the inactive one only |
| 6 | `data` | btrfs labelled `qdos` | the daemon |

Sizes are board-profile data. First guess: 64 MiB for `boot` (the smallest comfortable
FAT32), 256 MiB per slot (a raw arm64 kernel plus today's 34 MB initrd is about 80 MB).

**Why not one FAT with `/A` and `/B`,** as the roadmap had it. The test for a layout is
invariant 1: can a power cut while writing slot B damage anything slot A's boot reads?

- One shared FAT fails. Filling `/B` rewrites the allocation table that also describes
  `/A`, and mounting it read-write rewrites the filesystem's boot sector (verified, §7).
- A partition per slot passes.

It also makes the updater simple: **the update payload is the image of a slot
partition.** The device copies bytes to the inactive partition and checks a hash. PID1
never mounts a FAT and needs no FAT code. A slot is a filesystem only because U-Boot's
`load` wants one; to the updater it is opaque. If verified boot comes later, a slot can
become one signed FIT image and the updater does not change.

No partition has the "EFI System Partition" type: on one, U-Boot creates a file at
first boot (verified, §7). With the "basic data" type it writes nothing.

**Writing a slot.** The updater wipes the slot's first block and syncs before anything
else, and writes that block last, after syncing the rest. A slot that was not written to
the end then has no filesystem, and U-Boot loads nothing from it (verified, E12).
Without the wipe, an old first block over half of a new image still looks like a slot:
in the experiment U-Boot loaded and started the mixed kernel.

Stock U-Boot cannot check what it loads: it has no hash command (E5). Until a slot is a
FIT image with hashes, a slot that is complete but wrong is caught only by not coming
up.

**The partition table is written once.** The roadmap had the data partition grow at
first boot. That makes PID1 rewrite the partition table, the one structure every boot
depends on. Proposed: qdboot writes the card itself and sizes the data partition for
it, so nothing on the device ever touches the table. A plain image file (for QEMU, or
for `dd`) keeps an image-sized data partition.

If growing on the device is wanted after all, the order is: the backup table at the
card's end first, sync, then the primary. A cut in between leaves a valid old primary.

**The backup table has to be at the card's last block.** With a damaged primary, U-Boot
uses a backup there without a word, and Linux does too when `gpt` is on its command
line; a backup anywhere else is found by neither (verified, E11). An image copied to a
larger card therefore has no usable backup, which is one more reason for qdboot to write
the card.

### On the A7Z

`just install a7z` (2026-12-05) builds this layout for Radxa's own boot chain; nothing
of ours runs before `boot.scr`. Built and read back byte by byte without mounting it;
booted to "System ready" on 2026-12-07, first without its root, then with it (79315fd),
and through a whole update: a bundle from a USB drive written to slot B and armed, the
trial consumed by `boot.scr`, slot B committed. A second update, to slot A, was cut
short by a power cut. It rolled back to B, was armed again (attempt 2 of 3) and then
committed (`research/a7z-stock.md`, "Our image on the board").

On this board `boot.scr` starts the ARISC, the power-management core: just before
`booti`, with the slot's `dtb` at `fdt_addr_r`, it runs `sunxi_boot_arisc`
(`before_booti` in `boards/a7z.toml`), which writes the trained DRAM parameters into
that tree. Run by hand that way, power-off works and Linux's restart resets the board
at once; without it both hang until the watchdog resets the board
(`research/a7z-stock.md`, "With the ARISC running"). The boot partition also holds
`uboot.env`, which Radxa's U-Boot loads in place of its built-in default environment:
that default, taken from the blob at build time, with `bootdelay=0` and without
`preboot=usb start`, which drops the 3 s countdown and the 4.5 s USB scan
(`[boot.uboot_env]` in `boards/a7z.toml`). It is 64 KiB with a 4-byte CRC header, as
U-Boot's "Environment size: 5402/65532 bytes" shows. Neither the ARISC start nor
`uboot.env` has yet booted from a written card.

- **Before the partitions:** Radxa's `u-boot-sunxi-with-spl.bin` (Allwinner's first
  stage, U-Boot SPL, TF-A, U-Boot 2026.04), 1,496,221 bytes at 128 KiB (sector 256),
  where Radxa's `setup.sh` writes it on an SD card. It is
  `usr/lib/u-boot/radxa-cubie-a7s/` in `u-boot-dlan17` 2026.04-6: `radxa-a733` is a
  link to that directory, and `u-boot-radxa-a733` holds only documents.
- **Partitions** from sector 32768 (16 MiB), as on Radxa's image: `boot` 64 MiB, two
  1 MiB state copies, two 256 MiB slots, `data` the rest of the 1 GiB image (429 MiB).
- **A slot:** `Image`, the raw kernel unpacked from the package's gzip `vmlinuz`
  (24,345,088 bytes; its header's `image_size`, BSS included, is 24,969,216); the
  A7Z's `dtb` (195,337 bytes) from `usr/lib/linux-image-6.6.98-8-aw2511/allwinner/`;
  the initrd (5.1 MB); `cmdline`.
- **Memory:** U-Boot's `kernel_addr_r` is `0x40080000`; `booti` moves a kernel that
  may sit anywhere up to the next 2 MiB, `0x40200000`, where it ends at `0x419D0000`,
  224 MiB below `fdt_addr_r` (`0x4FA00000`). `scriptaddr` is `0x4FC00000` and
  `ramdisk_addr_r` `0x4FF00000`; `source` runs a copy of the script.
- **Modules** in the initrd, in load order: `xor_neon xor lzo_compress zlib_deflate
  raid6_pq libcrc32c lzo_decompress btrfs cdc_acm usb_storage uas`, each identical to
  `xz -d` of the package's file.
- **U-Boot's commands,** as the blob's strings show them. In its help text: `part
  start|number|uuid`, `env import [-d] [-t [-r] | -b | -c]`, `env export [-t | -b |
  -c] [-s size]`, `setexpr name gsub r s [t]`, `mmc read|write addr blk# cnt`, and
  the one-line descriptions of `load` ("load binary file from a filesystem"),
  `source` ("run script from memory"), `booti` ("boot Linux kernel 'Image' format
  from memory") and `test` ("minimal test like /bin/sh"). `test -e` is used by its own
  default environment. Its distro boot finds `boot.scr` on partition 1, which no
  partition being flagged bootable leaves it. Its environment is a file, `uboot.env`,
  not redundant: on the board `env import -c` takes the 4-byte header (below).
- **The daemon on 6.6,** read rather than run (no VM runs this kernel): the root's
  btrfs features (mixed backrefs, big metadata, extended irefs, skinny metadata, no
  holes, CRC32C) are all older than 3.14; `pidfd_open` and `pidfd_send_signal`,
  `cgroup.kill`, `memory.oom.group`, `memory.events` and `pids.max` are in 6.6, and its
  configuration has `MEMCG` and `CGROUP_PIDS`. The kernel knows `cgroup_disable=` but
  not `cgroup_enable=`, so the memory controller is on without Radxa's
  `cgroup_enable=memory`. Neither a network interface nor a display is needed to
  reach "System ready".

To check on the board, which a reading of the blob cannot show:

- whether `test … -gt` reads `0x…` as hex, as Alpine's does. On 2026-12-07 it chose
  copy 2 (`seq=2`) over copy 1 (`seq=1`), which hex and decimal agree on; a `seq`
  with a letter in it has not been seen there;
- whether `env import -c` takes our 4-byte header, or 5 (a redundant environment).
  Done 2026-12-07: it takes 4. The script read both copies (`v1=1 v2=1`), consumed a
  trial with `env export -c` and `mmc write`, and booted slot B with `qd.trial`;
- U-Boot waits 3 s for a key (`bootdelay=3`), and `boot_targets` starts with `fel`;
- a warm reboot came back in FEL once (`research/a7z-stock.md`): rollback depends on
  a reset reaching U-Boot. A reset left the card at 1.8 V, which the ROM cannot
  read; the slot's `dtb` now drops the SD node's UHS modes (`dtb_remove` in
  `boards/a7z.toml`), so the card stays at 3.3 V. Linux's restart hangs there, so a
  restart of ours is the emergency restart with the watchdog armed at 1 s, which
  is to reset the board about a second later ("Health and the watchdog"). Done
  2026-12-07: the emergency restart hung, the 1 s watchdog reset the board 1.05 s
  after sysrq's reset, and the board came back to its slot
  (`research/a7z-stock.md`, "Our image on the board");
- the T4-S3 needs a port in host mode; the stock system had `port1` in device mode.
  On 2026-12-07 a USB card reader on the USB-C port came up as `sda` under our image,
  so the port works in host mode, at least for a drive.

## State

Three variables: `slot` (the committed slot, `A` or `B`), `next` (what to boot next;
differs from `slot` only while a trial is pending) and `seq` (a counter).

- **Format:** U-Boot's environment blob, so the boot script reads it with one command:
  a little-endian CRC-32, then `key=value` entries, zero-padded to 4 KiB (verified byte
  for byte, §3). The header is 4 bytes, or 5 if the U-Boot build has a redundant
  environment; the board profile fixes which. Our builds keep it at 4.
- **Two copies.** A copy is valid when its CRC matches and its three values make sense.
  Readers take the valid copy with the higher `seq` (the first one on a tie). Writers
  overwrite the other one with `seq + 1`. The boot script does all of this on stock
  U-Boot, and each side reads what the other wrote (verified, E1, E2: 15 cases of
  newer, tied and damaged copies).
- The state partitions get a type GUID of our own. With U-Boot's environment type, a
  U-Boot configured to keep its environment in such a partition would overwrite them.
- All the bytes that matter sit in the copy's first 512-byte sector, so a write torn
  between sectors cannot damage a copy at all (E4d). The two copies are for a sector
  that goes bad or is torn inside.
- **`seq` is written in hex without a prefix,** because that is what U-Boot's `setexpr`
  produces. The script compares two of them with `test 0x… -gt 0x…`, which is a signed
  comparison, so `seq` stops at `0x7fffffff`: three writes per update make that out of
  reach.
- **The script needs a U-Boot whose `test` reads `0x` numbers as hex.** Alpine's builds
  do (verified, E2). The 2018.07 vendor U-Boot that Radxa ships for the A733 reads them
  as decimal, so every comparison would see 0 against 0 and the first copy would always
  win (unconfirmed: read in its source, not run). The comparison is part of the checks
  on the board.
- **One crate owns the format** (`support/bootstate`: parse, serialise, choose, plan a
  write), used by the image builder for the factory state and by the daemon. Its tests
  read blobs that U-Boot wrote and agree with the script on the 15 cases of E2. It is
  stricter than the script in one place: the script accepts any non-empty `seq`, the
  crate only hex. Neither writer produces anything else.

The writes of an update:

| Step | Who | When | Write |
|---|---|---|---|
| arm | Linux | the inactive slot is written and its hash checked | `next` = the other slot |
| consume | U-Boot | it finds `next` ≠ `slot` | `next` = `slot`, then it boots the trial slot |
| commit | Linux, in the trial slot | the system is healthy | `slot` = `next` = the running slot |

A normal boot finds `next` = `slot`, boots it and writes nothing: no write request
reached the disk and the image was byte-identical afterwards (verified, E3). An update
costs three 4 KiB writes; a failed one, two. U-Boot's consume is exactly one of them
(E4a). If that write fails, U-Boot boots the committed slot (verified, E10).

**One rule for "is this a trial".** A boot is a trial whenever the running slot
(`qd.slot`) is not the committed one, however that came about: a consumed trial, a
fallback because the committed slot did not load, or lost state. The daemon commits a
trial when the system is healthy, always by the same write.

**Both copies unreadable.** Each write touches one copy, so this takes two independent
failures. No information is left about which slot was committed. The script tries A,
then B, and passes `qd.state=lost`. Nothing is committed, so by the rule above the boot
is a trial, and the commit writes the fresh state.

**What this gives up.** The scheme the research verified end to end (RAUC's: a tries
counter per slot, decremented by U-Boot at every boot and refilled by Linux) also guards
a committed slot that later stops booting. It costs two state writes on every boot, one
of them from the bootloader. Here a committed slot is guarded only as far as the script
can see: if its files do not load, the other slot is tried. A committed kernel that
loads and then hangs is not caught. The fix that costs no storage write is a boot
counter in a register that survives reset; the A733 has one (§6), QEMU does not. It is
left for the hardware.

## Boot

The script, in words:

1. Read both state copies and choose.
2. If a trial is pending, consume it.
3. Load `Image`, `initrd` and `dtb` from the chosen slot's partition. Take the kernel
   command line from the slot's `cmdline`, then append what rollback and the daemon
   depend on, so that a slot cannot leave it out: `panic=`, `watchdog.open_timeout=`,
   `gpt`, `qd.slot=A|B` and `qd.root=<partition UUID of the data partition>` (verified,
   E7, E8, E13). A `--` in the slot's text would turn everything after it into
   arguments for init, so the script removes it. (`gpt` was tested by hand in E11 and
   is not in the experiment's script yet.) The slot whose trial this run consumed
   also gets `qd.trial`, and no other: not the committed slot the script falls back
   to in the same run. It tells the supervisor that rebooting boots another slot.
4. Boot. If loading fails, try the other slot (verified, E4c). If neither boots, reset.

The logic lives in `boot.scr` because stock U-Boot runs it with no configuration
(verified, §4). The same file works on the board: the script takes the device from
variables that U-Boot's standard boot sets. It is under 90 lines.

What a script cannot fix is U-Boot's own configuration. Stock U-Boot waits 2 s for a
key on the serial console, and when it finds no `boot.scr` it tries to boot from the
network and then stops at its prompt (E9). On the board, our build sets the delay to
zero and boots from the card only.

**The dev loop boots the kernel directly:** there is no U-Boot and no `qd.slot`, and
the daemon keeps its update machinery off. qdboot writes the one argument such a boot
needs, `qd.root=<UUID>`, to `out/direct.cmdline`, and `just run` and the smoke tests
pass it on.

**Naming the root** (landed 2026-12-03). The daemon mounts the partition `qd.root`
names and no other. It reads the UUID of a partition from the GPT of its disk
(`support/gpt`, 2026-12-07): the kernel lists it in the uevent as `PARTUUID` only
since 6.13 (verified there, E8, and on the locked 6.18 kernels of both QEMU boards),
and Radxa's 6.6 on the A7Z does not. Only a partition named `data` (the uevent's
`PARTNAME`), the root's name in our layout, is a candidate, so only a disk with such
a partition is opened, any drive plugged in included. The reader checks each field
and both CRCs before it uses them, and falls back to the backup table as Linux does
with `gpt`. The device loop waits at most 5 s for it: a drive that does not answer
(USB storage's timeouts and resets can run for minutes) is skipped with a warning,
its blocked read left behind.

- It takes the last `qd.root` on the command line: the script appends its own after
  the slot's text.
- qdboot draws the partition UUIDs at random for every image, so only a copy of the
  same card can carry the same one. If two partitions do, the first one seen is mounted
  and the other refused. That narrows "any disk can carry the label" without closing
  it: a copy attached before the scan can be seen first.
- The state copies and the slots are looked for only among the partitions of the disk
  that holds `qd.root`, by partition name. Nothing is searched across disks, so a
  second card cannot redirect the updater. (The experiment's test init searched every
  disk; the daemon must not.)
- Without `qd.root` the daemon mounts no root, in any build. This proposal kept the
  label as a fallback compiled into the QEMU builds; it was dropped, since the dev
  loop can pass the argument as easily.

## Health and the watchdog

- **Healthy** means: the system process reported ready, the root is mounted read-write,
  and both stayed that way for a while (first guess: 30 s). The list is short on
  purpose; anything added to it can make a good update roll back.
  - As built: 30 s after the root was mounted, the device task commits if the system
    is still ready (it is not once it has begun to stop, whatever the reason) and the
    root is still writable (btrfs turns read-only on an error). It reads both copies,
    found by partition name on the root's disk only, and a copy it cannot read counts
    as invalid, as for the script. The write is synced to the device before
    `Committed slot B` is logged. A normal boot reads the two copies at that moment
    and writes and logs nothing.
- **Who feeds the watchdog.** Proposed here: PID1's supervisor opens `/dev/watchdog` and
  feeds it only while the system process proves it is alive (a heartbeat from its
  runtime). Built differently, after measuring what the timer does at each ending
  (`research/watchdog.md`): the system process owns it.
  - It opens the device once the board's modules are loaded and before any service
    starts, asks for 10 s (inside the range of every board's driver), and logs what
    the driver granted: `Watchdog i6300ESB timer: 10 s`. With no device it logs
    `No watchdog: a hang will not reset the machine` and runs without one.
  - Only the main loop of `system::run()` feeds it, every third of the timeout. No
    other task may: the runtime has several threads, and a task on another one would
    keep feeding while the loop is stuck.
  - At every orderly end, after the services have stopped, it stops the timer with the
    magic character. The supervisor's ending then runs unguarded, because its sync
    has no bound. A system process that is killed or crashes leaves the timer
    running, which gives the supervisor one timeout to end the machine in; measured
    in the VM that takes 3 to 15 ms.
  - At halt and power-off the kernel stops the timer itself on the QEMU,
    A733-family and Pi drivers, so a power-off is not turned into a reset.
  - **A restart is the emergency restart, with the watchdog armed** (3ccb27d). After
    the sync, which has no bound, and the unmount, the supervisor opens the device
    again, asks for 1 s, logs what the driver granted (`supervisor: watchdog armed
    for the restart: 1 s` on the x86 board) and keeps it open. It waits for the
    serial console to drain, then writes `b` to `/proc/sysrq-trigger` (root only;
    `kernel.sysrq` does not apply there). If that write fails, it calls `reboot(2)`
    as before. With no device it is the emergency restart alone.
  - **Why not `reboot(2)`.** Linux's restart hangs on the A7Z and only its watchdog
    resets it (`research/a7z-stock.md`). `reboot(2)` stops the timer before the
    restart begins: the core's reboot notifier does, for `i6300esb`, `sunxi_wdt` and
    `bcm2835_wdt` (`research/watchdog.md`), and Radxa's `sunxi_wdt` stops it again in
    its shutdown hook, read in its binary (`research/a7z-stock.md`, "Radxa's
    watchdog driver"). PSCI's restart handler runs first, so the hang is most
    likely there. The emergency restart, a panic's and `sysrq b`'s, runs neither
    the notifiers nor the shutdown hooks, so the timer survives: runs 2 and 3 of
    the A7Z were reset by it. Where the restart works, as in QEMU, it resets at
    once.
  - What the emergency restart skips loses nothing relied on: the filesystems are
    synced and the root unmounted before it. The drivers' shutdown hooks do not run,
    nor the console's flush, which the drain before it stands in for: without it
    the VM lost the supervisor's last lines.
  - Waiting for the timer instead, with `reboot(2)` after it, was not taken: every
    restart would then show as a watchdog reset in the next boot. The x86 smoke case
    requires that the boot after a restart does not report one.
  - Where the driver records it, the boot after an expiry logs
    `The last boot ended in a watchdog reset`. Mainline's `sunxi_wdt` sets no boot
    status, and on the A7Z the watchdog reset of 2026-12-07 was not reported to the
    next boot: there a watchdog reset is not detected, and the next boot cannot tell
    a restart from one.
  - What this leaves out, against the proposal: a hung supervisor is not covered; a
    hang while the modules load is not either, since the device does not exist yet;
    a service task that blocks does not stop the feeding, only a stuck main loop
    does; and a committed slot that hangs early is reset again and again. On
    hardware the first two are the job of a watchdog the bootloader arms.
  - On the A7Z (2026-12-07): the emergency restart hung, the 1 s watchdog reset the
    board 1.05 s after sysrq's reset, and the board came back to its slot
    (`research/a7z-stock.md`, "Our image on the board"). On the Librem 5's driver
    the timer cannot be stopped, so
    neither the orderly stop nor the bounded ending holds there as described.
- **A failure during a trial reboots.** No restart, no power-off: the next boot is the
  previous slot. Built: the supervisor reboots after any failure of the system process
  when `qd.trial` is on the kernel command line, also inside the 30 s in which it
  otherwise powers off. That cannot loop, because the next boot is the committed slot
  and has no `qd.trial`. Two limits: a system process that dies before it has mounted
  `/proc` powers off, since the supervisor cannot read the command line; and a slot
  whose own `cmdline` carried the word would reboot on every early failure (the script
  removes only `--`; a slot that panics loops as well).
- **A trial that was cut short is not a verdict.** Switching the device off inside the
  30 s is a rollback, and on a handheld that will happen. So before arming, the updater
  records on `/qdos` which bundle goes to which slot and the `seq` of the arm. Back in
  the old slot, the daemon compares:
  - `seq` did not reach the recorded value: the arm was lost. Arm again; no attempt was
    used.
  - `seq` moved past it: the trial ran and did not commit. Check the slot's hash again
    and arm again, up to a small number of attempts (first guess: 3). After that the
    bundle is marked failed and reported.

  Nothing special happens at power-off. A trial slot that hangs with no watchdog is
  ended by the user switching the device off and on, which lands in the old slot.
- **Before the daemon runs,** only the bootloader can arm the watchdog. Our own U-Boot
  build will, on the board. The kernel then feeds it until userspace opens the device,
  for ever unless `watchdog.open_timeout=` bounds it (unconfirmed). Stock U-Boot in
  QEMU cannot arm one (§5). Radxa's A733 kernel stops the timer when its driver
  probes, so with that kernel a timer the bootloader armed does not last to
  userspace (`research/a7z-stock.md`, "Radxa's watchdog driver").
- **A cut between the consume and the trial's own start** uses up the attempt although
  the new slot never ran (verified, E4d). The retry rule above covers it.

## What fails, and what happens

| Failure | Caught by | Outcome | Tested in |
|---|---|---|---|
| Power cut while the inactive slot is written | nothing is armed, and the slot has no first block | current slot boots; the update starts over | verified, E12; the order of writes is a host test, and a slot cut short is a boot-chain test |
| Power cut during arm, consume or commit | CRC; the other copy | the change is lost: not armed, trial still pending, or not committed. All three boot a good slot | verified, E4d |
| New kernel does not load | the script | committed slot, in the same boot | verified, E4c; a kernel `booti` refuses is a boot-chain test |
| New kernel panics, or its init dies | kernel reboots (`panic=`, set by the script) | committed slot at the next boot | verified, E13 |
| A slot is complete but wrong | nothing checks its content | it is started; whatever happens next decides | not covered until slots are FIT images |
| Device switched off during a trial | the record on `/qdos` | committed slot boots and arms the trial again, three trials in all | boot-chain test (a trial reset before its commit is armed again); the third failed trial is a host test |
| U-Boot cannot write the state | the script | committed slot; the trial stays pending | verified, E10 |
| New kernel hangs before the daemon | watchdog armed by U-Boot | committed slot at the next boot | hardware only; not with Radxa's A733 kernel, whose driver stops the timer at probe |
| System process crashes, in a trial | supervisor | reboot, committed slot | boot-chain test (killed with sysrq) |
| System process never gets ready, in a trial | nothing yet: the daemon's watchdog is opened only once the modules are loaded | the trial is not committed; the next boot, whenever it comes, is the committed slot | needs a watchdog armed by the bootloader |
| System process hangs (its main loop) | nothing feeds the watchdog | reset; in a trial that means the committed slot | x86 smoke: a watchdog opened and never fed resets the VM (seen as a fail-first); that a stuck loop feeds nothing is a host test |
| The kernel dies or hangs once the daemon runs | the watchdog | reset; in a trial that means the committed slot | `just smoke_slow` on x86: a panic with `panic=0`, and the next boot reports the reset |
| It breaks after commit | watchdog, supervisor | reset or restart of the same slot (B4) | — |
| A committed slot stops booting | the script, if its files do not load | the other slot | hardware only for a hang |
| Both state copies unreadable | the script | A, then B; state rewritten | verified, E2 |
| Primary partition table damaged | U-Boot, and Linux with `gpt` | the backup at the card's end is used | verified, E11 |
| `boot` partition or U-Boot damaged | nothing | no boot; the card is rewritten from a computer | not covered |
| Bundle with a bad signature, board or version | the updater | refused before any write | host tests |
| Bundle whose image does not match its signed hash | the updater | the inactive slot is left without its first block, nothing is armed, the bundle is not tried again | boot-chain test |
| A bundle offered during a trial | the updater | ignored: the other slot is the fallback | boot-chain test |

The bootloader and `boot.scr` are not updated in the field for now. That is the price of
the last-but-one row, and the reason the script should stay small.

## Testing the boot chain in QEMU (A3)

- **aarch64, software-emulated.** Alpine packages U-Boot for QEMU on aarch64 only
  (verified, §1), and qdboot already fetches and verifies Alpine packages. No U-Boot
  build of our own until the board needs one.
- **Kernel `linux-lts`:** Alpine's `linux-virt` for aarch64 has no watchdog support at
  all (verified, §5). QEMU's `sbsa-gwdt` device is the watchdog (verified). Not taken
  up: the daemon's watchdog is tested on the x86 board, whose `linux-virt` has the
  `i6300esb` driver, and the boot chain already shows that a reset during a trial
  boots the committed slot. The aarch64 board logs that it has no watchdog.
- qdboot gains two small things: it unpacks the raw `Image` from Alpine's kernel file,
  which U-Boot's `booti` refuses as packaged (verified, §1), and it writes `boot.scr`
  with its 64-byte header (§4), so no external tool is involved.
- The test runs on a copy of the image, without `-no-reboot` and without `snapshot=on`:
  the state has to persist and the machine has to reset. The harness counts the runs
  of the script by its first line in the serial log, and every case requires its exact
  number (the experiments counted resets through QEMU's event socket, §7).
- **No fault hooks.** This proposal had them under a cargo feature. The harness is the
  fault instead: both slots hold the same bytes, so it kills the system process of the
  trial with sysrq. For that the QEMU aarch64 board's slots carry
  `sysrq_always_enabled`; the smoke tests boot the kernel directly with their own
  command line and stay the guard of the daemon's sysrq restriction. The daemon under
  test is the one hardware gets. Nothing from outside can hang one process in the
  guest, so a hung system process is shown only indirectly (see the table).
- The disk copy is attached with `cache=unsafe`: QEMU then ignores the guest's
  flushes. Otherwise the first one, the root's mount, waits for the host to write
  back the whole fresh 1 GiB copy, which took over 30 s with the cases in parallel
  and broke a time bound. No case can see a flush anyway.
- Separate recipes, not part of `just smoke`: `just bootchain` (about 45 s: a normal
  boot, a trial cut short, an unloadable kernel, a failing trial, an applied bundle,
  an update cut short, and the updater's re-arm, refusal during a trial and failed
  image) and `just bootchain_slow` (about 80 s: a commit, lost state, and a bundle on
  a drive installed once, which wait 30 s of guest time). One emulated boot cycle takes about 5.5 s, of which 2 s is stock
  U-Boot's key delay (E6).

## The update bundle

Designed in A6, with a security review before it lands. The format, its reader and
the slot write are built (`support/bundle`, 2026-12-03), and so is the updater in the
daemon that uses them (2026-12-04, below).

- A bundle is a manifest, a signature, a slot image, and later optionally the MCU
  firmware. The slot image is what qdboot puts in the factory image, cut after its
  last used block: a slot's filesystem is that prefix followed only by zeros (a
  qdboot test holds it to that). So what ships in an update is what was tested as an
  image, 48 MiB for the QEMU aarch64 board's release build in a 256 MiB slot. After
  an update the rest of the slot keeps old bytes that nothing reads.
- Applying: check the signature (SLH-DSA since 2026-12-06, first ed25519; this sketch
  has the public key compiled into the daemon) and the board; write the image to the inactive slot as described under
  "Writing a slot"; read it back and compare the hash; record the trial; arm. Arming is
  the only step that changes what boots.
- How a bundle arrives (network, USB stick, the MCU link) is a separate matter.

As built:

| bytes | content |
|---|---|
| 8 | the tag `QDSLOT02` |
| 2 | the manifest's length, at most 1024 |
| n | the manifest in `postcard`: board, version, the image's length and SHA-256 |
| 29792 | an SLH-DSA-SHA2-256s signature over the tag followed by the manifest |
| the rest | the image, whole 4 KiB blocks |

- The signature is SLH-DSA (FIPS 205), hash-based, parameter set SLH-DSA-SHA2-256s
  (decision of 2026-12-06): pure, not pre-hashed, with an empty context, and
  deterministic, so one key gives the same bundle for the same image. Its public key
  is 64 bytes, its secret key 128. On the development host (x86, the release profile,
  `opt-level = "z"`) a signature takes 0.6 s and a check 0.8 ms; in the tests'
  build, 0.35 s and 0.45 ms.
- `QDSLOT01` was the first format, signed with ed25519 (64 bytes). Like any other
  tag, it is refused as not a slot bundle, and the updater does not take a drive
  that starts with it. There was no transition: nothing was deployed.
- The tag is signed with the manifest, so that a signature the same key makes over
  another kind of object, the MCU's firmware for one, cannot pass for a slot image.
- Nothing but the 10-byte header is read before the signature holds. Then the
  manifest must decode with no byte left over, name the caller's board, and give a
  length of whole blocks that fits the slot. Any refusal
  comes before the first write to the slot.
- Two functions. `read_header` checks all of the above and names the bundle by the
  SHA-256 of its signed message (the tag and the manifest), which through the
  manifest's hash stands for the image too. `write_image` then wipes the first block
  and syncs, writes the rest while hashing it, syncs, compares the hash, reads the
  written range back and compares again, and writes the first block last. It reads
  the image's bytes and nothing after them, since a drive is longer than the bundle
  on it. A stream that ends early or does not match the hash leaves the slot without
  its first block. One exception is in the nature of the order: a failure of the very
  last sync leaves the first block written but perhaps not on the medium.
- The caller says which key and board it accepts; any version is taken (decision of
  2026-12-04). The daemon takes the key in `/etc/qdos/bundle.pub` and the board in
  `/etc/qdos/board`. qdboot puts both in every image's initrd: the key from
  `--bundle-pub`, the board as its profile's name. An image without the key logs
  `No bundle key: updates are off` and writes no slot.
- Keys: `qdboot keygen <path>` writes `<path>.key` (the 128-byte secret key: SK.seed,
  SK.prf, PK.seed, PK.root; mode 0600, never overwritten) and `<path>.pub` (the
  64-byte public key: PK.seed, PK.root). The three seeds come from `getrandom`. The
  development pair is `keys/dev.key`, which git ignores and the development host
  keeps, and `keys/dev.pub`, committed, which `just install` passes. Building an
  image needs only the public half. qdboot writes `out/<image>.bundle` when given
  `--bundle-key` (the secret key, refused unless its public half is the one its seeds
  give) and `--bundle-version`; no recipe does.

The updater (`system/src/hw/update.rs`), as built:

- Bundles come from a whole disk that is not the root's and starts with the tag: a
  stick the laptop wrote with `dd`, or in QEMU a second drive. Block devices are looked
  at when they appear, and those already there once the root is mounted. The kernel
  is asked to check a removable disk for media every 2 s, which udev would ask
  elsewhere, so a card put into a reader that is already there is looked at too
  (`just bootchain`, `a_card_put_into_a_reader_is_offered`, in QEMU's USB reader). The source is
  one function, so a spool on the data partition can replace or join it.
- It runs in a blocking task of its own, which takes the boot, this boot's commit and
  the drives in order.
- It writes a slot only while the running slot is the committed one. During a trial
  (`qd.trial` or lost state until this boot commits, or a running slot that is not
  the committed one) a bundle is logged as ignored.
- The record is `/qdos/update/record`, in a directory of mode 0700 that must be the
  daemon's, replaced whole: written beside, synced, renamed over, the directory
  synced. A format byte, then postcard: what each slot holds, a pending install (the
  bundle, the image's length and hash, the target slot, `writing` or `armed` with the
  arm's `seq`, trials used), and the last 8 failed bundles. A record that does not
  decode counts as empty. If the record cannot be written, no slot is.
- An install records `writing` (and forgets what the target held), writes the image,
  records `armed` with the `seq` the arm will get, and arms, each step synced. It
  does not reboot: the next boot tries the slot. Arming again records first too.
- Skipped: a bundle on the failed list, one the other slot holds or is pending in,
  and one the running slot holds. A stick left in installs once.
- Failed: a verified bundle whose image fails its hash or the read-back, does not fit
  the slot, or whose drive ends before its image does (checked before the first
  write). Not failed: a read error, which may be a stick pulled out, a slot that
  fails, or a stop. A stop of the system makes the drive's next read fail, which
  leaves the slot without its first block.
- At every boot once the root is mounted, and again after this boot's commit, the
  record is compared with the boot state. `writing`: forgotten, the slot has no first
  block. Armed, and the state's `seq` below the recorded one: the arm was lost; the
  slot's hash is checked and it is armed again, no trial used. Still armed: nothing.
  `seq` past it with the old slot committed: the trial ran; one trial used, and below
  3 the hash is checked and the slot armed again, at 3 the bundle is marked failed.
  The target committed: it holds the bundle. With the state lost nothing is written
  until the commit has written it afresh; its `seq` of 1 then reads as a lost arm, so
  the slot is armed again without a trial used.
- A boot that fell back (it ran the slot that was not committed, without `qd.trial` or
  lost state) and then committed forgets the bundle the other slot held: that slot did
  not load, and the bundle, offered again, is installed rather than refused as there.
- Those decisions are pure functions (`record.rs`): `reconcile` for a boot,
  `fell_back_from` after a fallback's commit and `offer` for a bundle, each with a host
  table of every case.
- Log lines, as the tests match them: `Bundle 9c48a0ff version 2 on vdb: written to
  slot B, armed`, `... ignored, a trial is running`, `... already in slot B`,
  `... ignored, it failed before`, `... failed: <why>`, `Bundle 9c48a0ff version 2:
  its trial in slot B did not commit`, `Slot B armed again (attempt 2 of 3)`,
  `...: committed in slot B`. A line that tells of a change to the record, such as
  `failed` or `committed`, is logged once the record is on the device, or after the
  warning that it cannot be written.
- In the boot chain the write of a 70 MB image (the quick build's), with its hash and
  read-back, took 8 s with three VMs running and 18 s with nine.

Tests:

- Host: about 92 000 inputs to the reader (random bytes; random bytes after the tag;
  random bytes after the tag and a length the reader takes, long enough to reach the
  signature; 100 random signed
  manifests; every prefix of a valid bundle; every header and manifest byte set to
  every other value, and each of the 29 792 signature bytes changed once, by 1 to 255
  in turn), of which only the original is accepted. With ed25519 there were 3000
  signed manifests and all 255 changes of each signature byte; at a third of a second
  a signature and half a millisecond a check, that is 17 minutes and 7.6 million
  checks. Instead, past the signature, the decoder takes 4000 inputs in a unit test
  (any bytes, and a valid manifest with one byte changed) and 1000 manifests of any
  values go straight to the write. Also: one byte changed in the manifest, the signature or the image;
  another key; another board; another tag, the ed25519 format's `QDSLOT01` among
  them; a secret key whose public half is not its
  seeds'; key files of the wrong size refused by qdboot. A fake slot that records
  the order of writes and syncs and fails each of them in turn; bytes after the image
  left unread; the bundle's identity; the updater's decision table; the record's
  codec, an undecodable record, and its file's modes; a stop that fails the next read.
- Boot chain, applied by the harness before the boot: a bundle of slot A applied to a
  zeroed slot B boots as a trial, and a bundle cut halfway leaves a slot B that U-Boot
  refuses, with slot A booted in the same run. Both were seen to fail: without the
  apply, and with an apply that skips the wipe.
- Boot chain, by the updater, the bundle on a second virtio drive, read-only, padded
  to 512 bytes and signed with `keys/dev.key`. Each image is slot A's with another OEM
  name in its FAT boot sector, which nothing reads, so its bytes differ from both
  slots'.
  - `just bootchain_slow`: from the factory image, B is written and armed; the trial
    of B ignores the drive, commits after its 30 s and records that B holds the
    bundle; the boot after, with the drive still in, logs `already in slot B`, and the
    state, slot A and slot B (the image, then zeros) are as the first boot left them.
    Seen to fail without the running-slot rule: the third boot wrote slot A and armed
    it.
  - `just bootchain`: a trial reset before it commits is armed again from A, attempt
    2 (failed without the "trial ran" row); a trial of B armed by hand ignores a valid
    bundle and leaves both slots unchanged (failed without the trial rule: the trial
    wrote slot A and armed it); a signed bundle with one image byte changed fails its
    hash, nothing is armed, slot B has no first block, and the next boot skips it
    (failed without the failed list: the second boot wrote it again).
- Not shown: the read-back on a `File` reads the page cache, so it cannot catch a bad
  medium, and the first block is never read back; no USB stick, SD card or power cut
  has been tried, only a virtio drive and resets; a stick pulled out, a stop and a
  power cut during the write, or between the record and the arm, are not run; the
  lost arm, the third failed trial and lost state are host rows only; a read-only root
  is not run; that the skipped bundle is not written again is shown by the log only,
  since a second write would leave the same bytes; the bundle qdboot writes next to
  the image is not applied by a test.

Review of 2026-12-04, by Opus 5.5 in the main session (the review was Mythos's
before the model changed), of `support/bundle`, `system/src/hw/update.rs`,
`update/record.rs`, qdboot's `keygen` and `--bundle-pub`, and the daemon's wiring:

- **Downgrade and replay:** accepted on purpose. The reader compares no versions and
  installs any bundle the key signed (decision of 2026-12-04), so a stick holding an old signed bundle
  rolls a device back to it. To be revisited before a release, with the release key.
- **Nothing armed before the read-back:** holds. `write_image` returns only after the
  hash, the read-back and the first block, and `arm` runs only on its `Ok`. `arm`
  also refuses unless the copies it has just read name the running slot as
  committed, and `open_slot` refuses the running slot.
- **The parser and its process:** the updater runs in the system process, the
  daemon's child that PID 1 only supervises, as root. Before the
  signature holds it reads 10 header bytes, at most `MANIFEST_MAX` manifest bytes
  and 64 signature bytes, and parses nothing but the tag and a length; postcard sees
  the manifest only after `verify_strict`. (Since 2026-12-06 the signature is
  29792 bytes of SLH-DSA, checked by `slh-dsa`'s `verify`; the rest holds.) That surface is small enough to leave in
  the system process for now. It reads any whole disk that is not the root's; it writes only the
  root disk's slot partitions and `/qdos/update`.
- **The record:** `/qdos/update` must be a 0700 directory owned by the daemon, both
  the directory and the file are opened without following links, and a record that
  does not decode counts as empty. Only root can write it.
- **Keys:** one key per image, no revocation. Rotating it means a bundle signed with
  the old key whose image carries the new `.pub`. Whoever holds `keys/dev.key` can
  install on every image `just install` built; it is on the development host only.
  `keygen` takes its seed from `getrandom` and never overwrites a `.key`.
- **Found, left as it is:** the bundle's id covers the manifest, so it covers the
  image's hash but not the image itself. A stick that carries a genuine header
  followed by other image bytes, or a stick that returns wrong bytes without an
  error, therefore puts the genuine bundle on the failed list, until 8 later
  failures push it out. This needs physical access, which already wins (next
  point). Not marking a hash failure would instead leave a bad stick wiping slot B
  at every boot.
- **What signing protects:** the channel, not the disk. `boot.scr` and the slots are
  not verified at boot, so whoever holds the card decides what runs. Verified boot
  (signed FIT, our own U-Boot, eventually eFuses) is out of scope.

## What changes in the roadmap

- A2: the layout above replaces "FAT boot partition with `/A` and `/B`" and the
  redundant U-Boot environment.
- A4: one attempt per update, consumed by U-Boot, replaces "bootcount + `altbootcmd`,
  only Linux writes the env". Stock U-Boot has no bootcount (verified, §1).
- "To settle in A3" is settled: aarch64, Alpine's U-Boot, logic in `boot.scr`.
- "Open in A2" (grow the filesystem at first boot) became decision 6 below.

## Milestones

1. **The image boots through U-Boot** (done 2026-12-03). The `bootstate` crate; qdboot
   writes the layout, the factory state, `boot.scr` and the raw kernel; a boot-chain
   test sees slot A come up with no disk write; the daemon mounts the partition
   `qd.root` names.
   - qdboot's FAT writer has a fixed 4 KiB cluster. At 64 and 256 MiB that gives fewer
     than the 65525 clusters FAT32 requires, so the cluster size has to follow the
     partition size.
2. **Trial and rollback** (done 2026-12-03). The daemon commits a trial when healthy,
   the script flags a consumed trial, the supervisor reboots after a failure in one,
   and the harness runs the commit, the rollback, the cut-short and the
   unloadable-kernel cases, and lost state. Arming from the daemon, and the record
   that lets a cut-short trial be armed again, came with the updater (milestone 4).
3. **Watchdog and supervisor policy,** with B4. Built (2026-12-03), with the system
   process as the owner; tested on the x86 board only.
4. **Bundle:** format, signing, apply. Security review. Done 2026-12-04: the format,
   the reader, the slot write, the updater in the daemon with its record, arming and
   arming again. Reviewed (see "The update bundle", "Review of 2026-12-04").
5. **Hardware:** our own U-Boot for the A733, which arms the watchdog, and the boot
   counter for a committed slot. The cases of E2 are run again on that U-Boot, the hex
   comparison (`9` against `a`) first.

## Decisions

Made by Daniel, 2026-12-03:

1. **One attempt and no write on a normal boot.** Not RAUC-style counters (three
   attempts and a guard for the committed slot, for two state writes per boot).
2. **A partition per slot, updates as partition images.** Not files in one shared FAT.
3. **The boot chain is tested on emulated aarch64 with Alpine's U-Boot,** with no
   U-Boot build of our own before the board.
4. **Healthy means** ready with the root read-write for 30 s, and up to three attempts
   when a trial is cut short. Nothing else is required: not the network, not the MCU,
   not the user process.
5. **The bootloader is not updated in the field,** for now.
6. **qdboot writes the card and sizes the data partition.** The device never rewrites
   the partition table.
