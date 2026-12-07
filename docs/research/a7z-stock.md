# The A7Z's console, and Radxa's image on it (2026-12-05)

The first boot of the Cubie A7Z seen on its serial console, from Radxa's own image,
to learn what its boot chain is made of and how long each stage takes before we
replace any of it.

## The console

- UART0 on the 40-pin header: pin 6 GND, pin 8 UART0-TX (PB9), pin 10 UART0-RX
  (PB10), 115200 8N1, as [Radxa's page](https://docs.radxa.com/en/cubie/a7z/system-config/uart-debug)
  says. The adapter's VCC is left off.
- The adapter on the desk is a QinHeng CH343 (`1a86:55d3`). This host drives it
  with `cdc_acm`, so it is a `/dev/ttyACM*`, not a `/dev/ttyUSB*`, and its number
  changes when it is plugged again: find it by its USB ids.
- Its logic level is not in Radxa's documents; the boot below came through clean.
- The chip's ROM prints nothing: in FEL mode with no card the console stayed
  silent but for one zero byte at power-on.
- UART0's registers are at `0x02500000` (the kernel's `earlyprintk=sunxi-uart,
  0x2500000`); Linux names it `ttyAS0`.

## The image

Radxa's `radxa-a733_trixie_cli_r9.output_512.img.xz`, release `rsdk-r9` of
2026-11-30 from `github.com/radxa-build/radxa-a733` (Radxa's download page points
there), checked against its SHA-512, written to a 16 GB microSD card and read back.
The capture's log stays in `target/a7z/`, out of git.

## The boot chain, as it printed

| Seconds after the first line | Stage |
|---|---|
| 0.0 | Allwinner's own first stage, `SPL-2.0 - preboot` (closed): PMU AXP8191, clocks |
| 0.06 | its DRAM driver, `DRAM BOOT DRIVE INFO: V0.6036`: LPDDR4, 8 GiB, 16 bit, 2 ranks, trained at 1800, 1200, 800 and 400 MHz |
| 16.7 | `DRAM simple test OK`; then mainline-derived `U-Boot SPL 2026.04-6-boot-dlan17`, `Trying to boot from MMC1` |
| 17.3 | TF-A `BL31: v2.5(debug)`, with a 32-bit OP-TEE; `Error initializing runtime service opteed_fast` |
| 17.4 | U-Boot proper, same tree: `CPU: Allwinner A733 (SUN60I)`, `Model: Radxa A7S` (its device tree is the A7S's), `WDT: Not starting watchdog@2050000` |
| 25.8 | after a 3 s autoboot countdown and network probing: `extlinux.conf`, kernel and initrd from the card |
| 40.5 | `Starting kernel ...`: Radxa's vendor kernel `6.6.98-8-aw2511`, device tree `sun60i-a733-cubie-a7z.dtb`, `Machine model: Radxa Cubie A7Z` |
| 83.5 | `Debian GNU/Linux 13 radxa-cubie-a7z ttyAS0`, the login prompt |

- **DRAM training takes 16.7 s.** Pstate 0 at 1800 MHz was trained five times,
  3.25 s each, after `boot params magic check is failed`. Whether a second boot
  reuses the result and is faster was not tried.
- The watchdog is the block at `0x02050000` that `research/a7z-fel.md` reset the
  board through; U-Boot leaves it off.
- The vendor kernel logs errors for UFS (no module fitted), eDP (nothing attached)
  and a timer's bus clock, and boots on.

## What it means for us

- The console is there for the FEL step: an SPL of ours can print on UART0 at
  `0x02500000`.
- DRAM comes from Allwinner's closed first stage; the U-Boot SPL after it does not
  train DRAM. Our boot chain keeps that blob, or replaces it, which is the open part
  of track D.
- The figure to beat is about 40 s from power to the kernel, 17 s of it DRAM.

## Inside, logged in (2026-12-05)

Logged in on the console with Radxa's default account (`radxa`), to read what the
stock system runs before our image replaces it.

- **Memory:** 8 GiB LPDDR4, `MemTotal` 7.74 GiB (8,117,396 kB); 8 cores.
- **Card layout:** the bootloader raw from sector 256 (128 KiB), then GPT partitions
  from sector 32768 (16 MiB): `config` (vfat, 16 MiB), `efi` (vfat, 300 MiB),
  `rootfs` (ext4). U-Boot boots `/boot/extlinux/extlinux.conf` from the rootfs.
- **Kernel:** Radxa's `6.6.98-8-aw2511`, `/boot/vmlinuz-6.6.98-8-aw2511` (24 MB),
  device tree `/usr/lib/linux-image-6.6.98-8-aw2511/allwinner/sun60i-a733-cubie-a7z.dtb`.
  Its command line: `console=ttyAS0,115200n8 earlyprintk=sunxi-uart,0x2500000
  rootwait clk_ignore_unused … earlycon consoleblank=0 console=tty1 coherent_pool=2M
  irqchip.gicv3_pseudo_nmi=0 cgroup_enable=cpuset cgroup_memory=1
  cgroup_enable=memory swapaccount=1 kasan=off`.
- **Its configuration**, for our daemon: built in are the watchdog, DRM (`AW_DRM`),
  evdev, xHCI, EHCI and OHCI, Type-C, MMC, ext4, cgroups with the memory and pids
  controllers, PSI, user namespaces, seccomp, `PACKET`, `UNIX`, IPv6, CRC32C,
  devtmpfs, and initrds in gzip or zstd. Modules, **compressed with xz**: btrfs,
  vfat, `usb-storage`, `cdc-acm` (`USB_ACM`), USB serial, 8250. `PANIC_TIMEOUT=10`.
- **Modules loaded** in the stock system: Wi-Fi and Bluetooth (`aic8800_fdrv`,
  `aic_btusb`, from DKMS), sound, the PowerVR GPU (`pvrsrvkm`), `libcomposite`,
  zram, and a few more; almost everything else is built in.
- **Watchdog:** `/dev/watchdog` from `2050000.watchdog`, the block FEL resets
  through; no sysfs attributes.
- **Display:** `card0` with `DP-1` and `HDMI-A-1` (both disconnected), `card1` and
  `renderD128`. **Type-C:** `port0`, and `port1` with the laptop as partner, in
  device mode (sink). **Wi-Fi:** an AIC8800D80 on internal USB (`a69c:8d81`).
- **Packages:** `linux-image-6.6.98-8-aw2511` and `u-boot-dlan17` /
  `u-boot-radxa-a733` 2026.04-6 from `radxa-repo.github.io/a733-trixie`;
  `/usr/lib/u-boot/radxa-a733/u-boot-sunxi-with-spl.bin` (1.5 MB), which Radxa's
  `setup.sh` writes at sector 256 of an SD card (2064 on UFS).
- **Signing:** `a733-trixie`'s `InRelease` is signed by `Radxa APT Key 2024`
  (`EF18 1314 AFE1 8346 94A3 4CC6 5D93 177D 0752 732A`), shipped in
  `radxa-archive-keyring` 0.2.2 as `radxa-archive-keyring-2024.gpg` (SHA-256
  `da8105278c323c26cd40fcf5958331ab056f09a16194d874e23e70672ef07f05`); the board's
  copy, from the image checked against Radxa's SHA-512, is the same file. The
  package's default `radxa-archive-keyring.gpg` links to the 2025 key, which does
  not verify that repository. The package also holds 2022, 2023 and 2026 keys.

## U-Boot, at its prompt

Stopped at `Hit any key to stop autoboot`:

- `bootcmd=run distro_bootcmd`, `boot_targets=fel mmc_auto scsi0 nvme0 usb0 pxe
  dhcp`; the scan looks for `boot.scr.uimg` and `boot.scr` under `/` and `/boot/`
  of the partitions flagged bootable, else partition 1, as Alpine's U-Boot does in
  `just bootchain`.
- `kernel_addr_r=0x40080000`, `fdt_addr_r=0x4FA00000`, `ramdisk_addr_r=0x4FF00000`,
  `scriptaddr=0x4FC00000`, `fdtfile=allwinner/sun60i-a733-cubie-a7z.dtb`.
- No `ums`, `wget` or `bootmeth`; it has `fastboot usb` and `tftpboot`. Its USB
  Ethernet gadget (`ping`) shows on the host as a CDC Ethernet device, `1f3a:1010`,
  with the fixed address `de:ad:be:ef:00:00`; giving it an address on the host is a
  change to the host's network settings.

## A reboot that came back in FEL

The first `reboot` from the stock system came back through U-Boot. The second,
after a boot that U-Boot's USB Ethernet had run in, came back in FEL, with nothing
on the console; a software reset from FEL (`fel_reset.py now`) came back in FEL
again. The RTC's general-purpose registers `0x07090200`, `…204` and `…208` read 0
(read only; nothing was written there), so no boot-to-FEL flag was set. Only a power
cycle brings the board back.

The cause is not known. The same kernel's first warm reboot reached U-Boot, so the
kernel alone does not explain it (a card left at 1.8 V, say, would have shown the
first time too). What differed before the second: a session at the U-Boot prompt
that brought up its USB Ethernet gadget, then a manual `boot`. The first test after
the power cycle is several plain reboots from the stock system, U-Boot untouched.

2026-12-06: the first power cycle came back in FEL too, with nothing on the console;
with the card reseated, the next one booted to the login prompt. Its first plain
`sudo reboot`, nothing done at U-Boot, came back in FEL again. So a cold boot reads
the card and a warm reset from Linux does not: the card left in a state a warm reset
does not undo, such as 1.8 V signalling, fits again, and is still to be shown.

Later the same night:

- **Power:** with the console adapter's USB left in, a replug of the board's power
  came back in FEL twice; with the adapter unplugged as well, the next one booted
  without the card being touched. Consistent, in two runs, with the adapter feeding
  the board through its TX wire, which idles high, so that a replug is not a power
  cycle.
- **The card's mode:** the stock system runs it at 1.8 V, `sd uhs SDR12`, 25 MHz;
  the device tree's SD node (`/soc@3000000/sdmmc@4020000`) lists `sd-uhs-sdr50`,
  `sd-uhs-sdr104` and `sd-uhs-ddr50`, besides `cap-sd-highspeed`.
- **Its supply** is `axp8191-dc1sw2`, shared with the fan and others, so Linux does
  not switch the card off before a reboot.
- `reset` at the U-Boot prompt, the card not yet switched by Linux, came back through
  Allwinner's first stage to U-Boot.
- The stock kernel booted by hand from U-Boot with those three properties removed
  (`fdt rm`) ran the card at 3.3 V, legacy timing, 25 MHz: no slower. Its `reboot`
  then printed `reboot: Restarting system` and nothing after it, with no FEL device
  on USB: neither a boot nor FEL, one run. That boot also had other arguments than
  `extlinux.conf`'s.
- The console log, read again, shows two of the earlier reboots from Linux reaching
  U-Boot, one with `Card did not respond to voltage select! : -110` from U-Boot's own
  card driver before it read the card anyway. The captures were not timestamped
  then, so which reboot ended in FEL is not certain for every case; they are now.

## Why a reboot did not come back (2026-12-06)

Each run below boots Radxa's kernel, initrd and arguments from `extlinux.conf` by
hand at the U-Boot prompt (`target/a7z/boot33.sh`), the one change being the SD
node's three `sd-uhs-*` properties removed; the card then runs at 3.3 V.

| Run | What ends the boot | Back to U-Boot |
|---|---|---|
| 1 | `/dev/watchdog0` opened and never fed (the dead-kernel case) | yes, 16 s later |
| 2 | the same, then `sysrq b`, Linux's immediate restart (the panic case) | yes, 17 s later |
| 3 | the same as 2, timed from `sysrq: Resetting` to Allwinner's first banner | yes, 15.2 s later |
| earlier | `reboot`, no watchdog armed | no: nothing after `reboot: Restarting system` |

- **Linux's restart does not restart this board.** Its restart handler hangs; the
  watchdog, about 16 s later, is what resets it. The watchdog's reset works every
  time.
- **The card's 1.8 V mode is what sent those resets to FEL.** A reset does not power
  the card off, so a card left at 1.8 V cannot be read by the ROM; at 3.3 V all
  three came back. The earlier reboots that came back in FEL fit this: systemd
  arms the watchdog for its reboot (`RebootWatchdogUSec`), and its reset found the
  card at 1.8 V.

For our image this means:

1. The device tree qdboot puts in the slot drops the SD node's UHS modes, so the card
   stays at 3.3 V: no slower here (25 MHz either way).
2. Every reboot of ours goes through the watchdog: PID 1 already holds it, so a
   panic or a hung kernel is reset by it. For a deliberate reboot, setting its
   timeout to the shortest it takes before `reboot(2)` makes that reset come at
   once instead of after 16 s.
3. A panic before PID 1 opens the watchdog hangs for good: U-Boot leaves the
   watchdog off (`WDT: Not starting watchdog`).

Built, 2026-12-06:

1. b2e1485 (qdboot) and 1e16f6c (boards): the profile's `dtb_remove` names the three
   properties, and the slot's `dtb` from `just install a7z` lacks them; it is the
   package's byte for byte but for those 36 bytes, now NOP tokens (both slots; `dtc`
   reads it). Not booted yet.
2. 3ccb27d (system): a restart arms the watchdog at its shortest timeout after the
   sync, then restarts through the kernel's emergency restart (`b` written to
   `/proc/sysrq-trigger`), not `reboot(2)`, which on this kernel stops the timer
   before the restart (below). That is the path of runs 2 and 3, with a timeout of
   about 1 s instead of 16 s. Not run on the board.
3. Not built: Radxa's kernel offers no way to have the timer run before PID 1
   (below).

## Radxa's watchdog driver, read in its binary (2026-12-06)

Disassembled from `vmlinuz-6.6.98-8-aw2511` with its `System.map`, both from the
locked package: `sunxi_wdt` (compatible `allwinner,wdt-v103`, the A7Z's node). Not
run.

- **Probe** stops the timer (it writes the mode register's key alone), sets the
  core's stop-on-reboot flag, gives its restart handler priority 128, and never
  reports the timer as running. Its only parameters are `sunxi_wdt.timeout` and
  `sunxi_wdt.nowayout`.
- **Shutdown:** the platform driver has a `.shutdown` hook that stops the timer the
  same way, unconditionally.
- **`reboot(2)`** runs the reboot notifiers, then every driver's shutdown hook, and
  only then the restart handlers. The core's notifier, registered for a driver with
  the stop-on-reboot flag, stops the timer at restart, halt and power-off when it is
  marked running, which opening the device does (`watchdog_start` sets the flag); the
  shutdown hook stops it again. So a timer armed before `reboot(2)` is stopped twice
  before the restart begins. `watchdog.stop_on_reboot=0` would keep the first stop
  away, not the second.
- **The restart handlers:** PSCI's has priority 129 and runs first; if it never
  returns, as the runs above suggest, the driver's own (128) is never reached.
- **Panic and `sysrq b`** go through the emergency restart, which runs neither the
  notifiers nor the shutdown hooks: the timer runs on, which is runs 2 and 3 above.
  Our restart takes this path (3ccb27d).
- The stock reboots that came back in FEL cannot then have been reset by a timer
  systemd armed before `reboot(2)`, as said above; what reset them is not known.

What follows:

- The run that checks 3ccb27d: our image at 3.3 V, a restart (a failed trial, say),
  timed from `sysrq: Resetting` to Allwinner's first banner, a few times. About 1 s:
  the timer reset the board. At once: the emergency restart itself worked. Never:
  the timer did not survive, against this reading.
- **Before PID 1** (consequence 3) the timer cannot be running: probe stops it, so
  `watchdog.handle_boot_enabled` (on in this kernel) and `watchdog.open_timeout` have
  nothing to act on, and a timer a U-Boot of ours armed would be stopped at probe
  too. With this driver, the earliest guard is PID 1 opening the device itself at its
  start, which leaves a panic before PID 1 unguarded.

This bears on the A/B scheme: a trial that fails is ended by a warm reboot or the
watchdog. Whether either reaches U-Boot again on this board, and whether the
kernel can be kept from switching the card to 1.8 V, is to be found out before the
scheme is trusted here.

## The image qdboot builds for it (`boards/a7z.toml`)

- The 1,496,221 bytes at 128 KiB of `out/qdos-a7z.img` are byte-identical to the same
  range of Radxa's `rsdk-r9` image (checked against its SHA-512).
- The blob names one environment file, `uboot.env`, and has no `redund` string: its
  environment is most likely not redundant, so `env import -c` takes the 4-byte CRC
  header `boot.cmd` writes. Seen on the board only when a trial runs.

## Review of 2026-12-05, by Opus 5.5 in the main session

Of the A7Z profile and qdboot's Debian source (f051e73 and before):

- `openpgp.rs` read whole: packets and subpackets bounds-checked; the signed text is
  the dash-unescaped lines without trailing white space, joined by CRLF, and only that
  text is returned; the hash covers the text, the hashed part and the `04 FF` trailer
  with its length (RFC 4880, 5.2.4); PKCS #1 v1.5 through `rsa` with the digest's
  prefix; unknown critical subpackets, other signature types, algorithms and hashes
  refused; the issuer subpackets only choose the key to try.
- `apk.rs`: `Release` is read only from the verified text; `Packages` and each `.deb`
  are checked by size and SHA-256 before they are parsed; a build trusts the lock and
  re-checks the cache; each component of a `Filename` must be a `Name` (no `..`, no
  `/`), so it cannot leave the cache.
- Found: the first signer, called unidentified, is Radxa's 2025 key, the stock image's
  default keyring; now pinned too (516bd0d), with a test that it verifies alone.
- Left to the user: our own verifier rather than a crate, and `ring` (C and assembly)
  in the build tool for HTTPS.

Not seen: DP Alt Mode, Wi-Fi, power draw.

## Our image on the board (2026-12-07)

Run by Opus 5.5 in the main session, with `out/qdos-a7z.img` from `just install a7z`
at 865c199.

- **Writing it:** over U-Boot's fastboot, `fastboot flash 0:0`, the whole card.
  Radxa's U-Boot 2026.04 exposes the card as `0:0` with a 32 MiB buffer, and the
  Android client sends the image as sparse pieces: 195 s for the 1 GiB. Read back in
  U-Boot, its CRC32 is 85982e38, the file's.
- **The boot:** the card boots through Radxa's SPL and U-Boot and our `boot.scr`, slot
  A, to "System ready", with the 10 s watchdog held. The second state copy reads
  "bad CRC", as it should on a fresh image (v2=0).
- **The root was not mounted,** and nothing said so: no "Mounted root", no "Failed to
  mount", so no commit timer, and the failure log had nowhere to go ("supervisor:
  failure log: no root to keep it"). A/B cannot work without it. The daemon compared
  `qd.root` with the `PARTUUID` in the partition's uevent, which Linux adds only since
  6.13 (74f4a8dc0dd8, "block: add partition uuid into uevent as "PARTUUID"", October
  2024). Radxa's kernel is 6.6.98: its `Image` has the format strings `PARTN=%` and
  `PARTNAME=%s` and no `PARTUUID=%s`. QEMU runs Alpine's 6.18, so the smoke tests never
  saw it. Fixed in 07cde82, 244e285 and 79315fd: the daemon reads the GUID from the
  disk's GPT itself, on every kernel, so QEMU runs the same code, only for a partition
  named `data`, and waits at most 5 s for it. For partition 6 of this image
  the reader gives `e3f1553c-8fb3-4836-b77b-24b8e1c48358`, which U-Boot's `part uuid
  mmc 0:6` printed on the board and the image's `direct.cmdline` holds. On the board,
  the image built at 01030ed (written the same way, CRC32 14b416fe read back equal)
  logs "Mounted root mmcblk1p6 at /qdos (read-write)" 45 ms after "System ready", with
  no warning; Linux names the card `mmcblk1`. Slot A was already the committed slot,
  so that boot wrote no state.
- **An update, end to end.** A bundle (version 2, 33,944,723 bytes, signed with the
  development key; its image built from 7558f46, its initrd 48 bytes larger than slot
  A's) was written raw at the start of a spare microSD card in a USB card reader, read
  back equal. Plugged into the board's USB-C port while our image ran, the reader came
  up as `sda`, and the daemon logged "Bundle 1e833d92 version 2 on sda: written to
  slot B, armed". The USB-C port works in host mode. After a power cycle, with the
  reader left in:
  - `boot.scr`: "state copy2: seq=2 slot=A next=B (v1=1 v2=1)", "trial of B consumed:
    wrote seq=3 next=A at block 28000", then slot B with `qd.trial`. Radxa's U-Boot
    takes our 4-byte `env import -c` header and writes the card.
  - The daemon: "Booted slot B", "System ready", "Mounted root mmcblk1p6",
    "Bundle 1e833d92 version 2 on sda: ignored, a trial is running", and 30.0 s after
    "System ready", "Committed slot B".
- **A rollback, then the update again.** A second bundle (version 3, image built from
  0acd329) was written to the card the same way. With slot B committed, the daemon
  logged "Bundle a0647b2b version 3 on sda: written to slot A, armed". Then:
  - A power cycle: "state copy1: seq=5 slot=B next=A", "trial of A consumed: wrote
    seq=6 next=B at block 28800", then slot A with `qd.trial` and "Booted slot A".
    Power was cut there, before the commit.
  - The next boot: "state copy2: seq=6 slot=B next=B", slot B without `qd.trial`, and
    the daemon: "Bundle a0647b2b version 3: its trial in slot A did not commit", then
    "Slot A armed again (attempt 2 of 3)" 3 s after "System ready".
  - One more power cycle, left alone: "state copy1: seq=7 slot=B next=A", "trial of A
    consumed: wrote seq=8 next=B", slot A with `qd.trial`, the bundle "ignored, a
    trial is running", and "Committed slot A" 30.0 s after "System ready".

  Every reset here was a power cut. A trial that resets on its own, by a panic, ran
  later (below, "A trial that crashes").
- **The T4-S3 on the USB-C port.** When the T4 was unplugged and plugged in again,
  the daemon logged "Companion ended: exit code 1" and "starting again in 1 s if its
  device is there". 4.7 s later, once the T4 was back, it logged "Started the
  companion on ttyACM0" (uid 1001, no capabilities). Then it logged "hello version 1,
  identity 27387fc3", the firmware the image carries, and "Companion up" 1.3 s after
  the start.
- **Our boot does not start the ARISC,** the power-management core. Radxa's
  extlinux boot prints "Starting ARISC" and "[SCP] INFO: injected trained DRAM
  parameters: clk=708 type=8 para1=311a para2=20001001 tpr13=6067". Our `boot.scr`
  prints neither. Its U-Boot has the command `sunxi_boot_arisc` ("Load and run arisc
  cpu"), and the messages "Sunxi System Reset: SCP error" and "Sunxi System Off: SCP
  error".
- **With the ARISC running** (slot A booted by hand: the slot's `dtb` loaded at
  `fdt_addr_r`, then `sunxi_boot_arisc`, which injects the parameters above, then
  `booti`; `sysrq_always_enabled` added):
  - Power-off works. SysRq `i` at 15 s of uptime made the supervisor power off
    after an early failure. Linux printed "reboot: Power down", and the board, its
    LEDs and the T4 it feeds went dark. Nothing came on the console for 45 s,
    although the watchdog was still armed with a timeout of about 10 s.
  - Restart works. SysRq `i` past the 30 s settle window made the supervisor reboot
    after a failure, with the 1 s watchdog armed. The first stage's banner appeared
    0.68 s after "sysrq: Resetting", before the watchdog's 1 s, and the board booted
    from the card. Without the ARISC the same restart hung until the watchdog reset
    the board 1.05 s after "Resetting".
  - The first restart run came back in FEL, with the console adapter's TX wired
    straight to the board. With a 2 kΩ resistor in series on that wire, the run
    above came back from the card. The first power-on with the resistor and the
    adapter's USB left in also booted, where before that replug came back in FEL
    twice. So the ARISC's reset is likely a cold one that the adapter's TX wire
    upset, and the resistor stops the adapter feeding the board. One run each.
  - Suspend is untested: our image has no way to ask for it yet.
- **The image built at e2297ec,** written with fastboot (CRC32 0df46aab read back
  equal). Its `boot.scr` starts the ARISC, its `uboot.env` drops the countdown and
  the USB scan, and its development command line has `sysrq_always_enabled`.
  - First boot: "Loading Environment from FAT... OK", no USB start, the ARISC
    started in 0.3 s. "System ready" came 34.9 s after the first stage's banner.
  - The restart, five times in a row with no hands: SysRq `i` past the settle window,
    "rebooting after a failure", then the first stage's banner 0.70 s after "sysrq:
    Resetting" each time (0.696 to 0.700 s). Each boot came back from the card to
    "System ready" and mounted the root. None came back in FEL.
  - A trial that crashes. Bundle version 4, built at e2297ec, came from the card
    reader and was "written to slot B, armed". A SysRq restart booted it as a trial:
    "trial of B consumed: wrote seq=3 next=A", then "Booted slot B". SysRq `c` at
    9.5 s of uptime gave "Kernel panic - not syncing: sysrq triggered crash" and
    "Rebooting in 5 seconds..". The board reset through the ARISC and came back from
    the card in slot A ("seq=3 slot=A next=A"). The daemon logged "Bundle ea6db1ad
    version 4: its trial in slot B did not commit" and armed B again; the next boot
    read "seq=4 slot=A next=B". One more SysRq restart booted the trial ("wrote seq=5
    next=A"), and "Committed slot B" came 30 s after "System ready". No hands were
    needed after the reader was plugged in.
- **U-Boot runs the card at 25 MHz in legacy mode.** `mmc info` gives "SD version
  1.0", "Mode: MMC legacy", 4-bit, so a slot loads at 5.7 MiB/s. Its I2C bus 0
  (`i2c@2510000`) answered `i2c probe` with no device. Bus 1 is the PMIC's and was not
  probed.
- **Where a boot's 42 s go** (power-on to "System ready", 2026-12-07):
  - DRAM training: 16.7 s;
  - the rest of the first stage, plus TF-A: 0.7 s;
  - U-Boot's USB start and scan: 4.5 s;
  - its 3 s autoboot countdown: 3.0 s;
  - the rest of U-Boot: about 1.3 s;
  - loading the slot: 5.2 s;
  - the kernel to "Booted slot": 9.3 s;
  - the daemon to "System ready": 0.7 s.

  U-Boot looks for `uboot.env` on partition 1 and does not find it. An environment
  there could drop the countdown and the USB scan.
- **`uboot.env`, tried with U-Boot's own `saveenv`:** `setenv bootdelay 0; setenv
  preboot; saveenv` wrote a 65,536-byte `uboot.env` to partition 1. It has a 4-byte
  CRC and the variables right after it, with no flag byte. On the next boot U-Boot
  printed "Loading Environment from FAT... OK", did not start USB, and counted down
  from 0. Keys sent from U-Boot's banner on still stopped it at the prompt. A boot
  left alone went from U-Boot's banner to `boot.scr` in 1.7 s instead of 9.3 s. From
  the first stage's banner, "System ready" came at 34.4 s, 7.6 s sooner than before.
- **SysRq** is off by default in Radxa's kernel (`CONFIG_MAGIC_SYSRQ_DEFAULT_ENABLE=0`):
  a serial BREAK does nothing unless the command line has `sysrq_always_enabled`.
  `/proc/sysrq-trigger`, which the restart uses, is not affected.
- **The restart** (3ccb27d), timed from a boot by hand with `sysrq_always_enabled` and
  SysRq `i` at 47.7 s uptime: "watchdog armed for the restart: 1 s", then "sysrq:
  Resetting" 0.639 s after the BREAK, then the first-stage loader's first line
  ("SPL-2.0 - preboot") at 1.694 s, 1.05 s later. The emergency restart hung and the
  1 s watchdog reset the board, as on the stock kernel. The board came back to slot A
  and "System ready" with no help.
- The first-stage loader trains the LPDDR4 for about 16.7 s on every boot, before
  U-Boot's SPL banner. The board has 8 GiB.
- The next boot did not report "The last boot ended in a watchdog reset", though that
  reset was the watchdog's: it went unreported, as mainline's `sunxi_wdt`, which sets
  no boot status (`WDIOC_GETBOOTSTATUS`), would leave it. On this board a watchdog
  reset is not detected, and the next boot cannot tell a restart from one. Whether
  Radxa's `sunxi_wdt` reports it in some other way is not known.
