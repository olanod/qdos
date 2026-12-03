# exp5: A/B with raw two-copy state partitions on stock U-Boot (2026-12-03)

The transcripts and tools this file cites (`exp5/t/`, `exp5/tools/`, under `target/research/uboot/`) are not in the repository; the final script is kept as `uboot-ab/boot-exp5.txt`. The disk images were deleted after the run.

Everything below ran in QEMU 11.1.3 (`-M virt -cpu max,pauth-impdef=on -smp 2 -m 1024`, TCG) with two stock Alpine U-Boot builds, used as `-bios`:
- **edge** `u-boot-qemu-2026.10-r2` (the earlier work)
- **stable** `u-boot-qemu-2026.04-r1` (Alpine v3.24, `latest-stable`). Downloaded to `uboot/apk-stable-aarch64/`; apk size matches the APKINDEX (`S:582966`).

The kernel is Alpine `linux-virt` 7.3.7 (`Image`, uncompressed). Nothing was built except the test init (C, static, aarch64).

Paths below are relative to `target/research/uboot/exp5/`. Every transcript `t/<item>-<edge|stable>.txt` has a timestamp on each line, `virtio_blk_handle_write` trace lines tagged with partition and phase, QMP events, and a summary of writes per boot and phase.

Tools:
- `tools/mkdisk.py`: GPT + FAT32 image builder (`sfdisk`, `mkfs.fat`, and `../scripts/fatput.py`)
- `tools/init.c`: the test init
- `tools/run.py`: QEMU harness with kill-on-marker for power-cut emulation
- `tools/suite.py`: all scenarios
- `tools/digest.py`: transcript filter

## Results

Status is the same on edge and stable unless the row says otherwise. The suffix `-<b>` in the transcript names means both `-edge` and `-stable` exist.

Edge and stable were compared mechanically on the final set of transcripts, on the decision lines only (`QD:`, `INIT:`, panics, GPT and partition lines, write errors; the summaries were excluded). The two builds gave the same set of lines in every scenario. The only differences were the order in which kernel and init console lines interleave, and the exact moment of a harness kill.

Script versions: most scenarios ran with the final script **minus** its `--`-stripping line (added for item 13; see there). That line only changes `bootargs` just before `booti`. After adding it, 4a, 7, 13 (panic) and 13 (`--`) were rerun on both builds; the earlier `--` transcripts are kept in `t/pre-gsub/`.

| # | What | Status | Transcripts |
|---|---|---|---|
| 1 | `part start` by number and by name; `${devtype} read/write`; `env import -c` / `env export -c -s`; blobs written by Linux are accepted by U-Boot and vice versa, at both copy positions | **VERIFIED** (`part uuid` by name: FAILED, see below) | `item1-probe-<b>`, `item4a-<b>`, `item4a-mirror-<b>` |
| 2 | Choice between copies: newer wins in either position, ties, hex compare, copy 1 or copy 2 corrupt (flipped byte, all zero, all 0xFF), both corrupt | **VERIFIED** (15 cases) | `item2-*-<b>` |
| 3 | A normal boot writes nothing | **VERIFIED**: 0 write requests in 2 boots, and the image is byte-identical to the pristine copy | `item3-boot1-<b>`, `item3-boot2-<b>` |
| 4a | Arm, consume, commit, then a steady boot, in one QEMU process; also mirrored (copy 2 current at start) | **VERIFIED** | `item4a-<b>`, `item4a-mirror-<b>` |
| 4b | Bad trial: back on A with `next=A`; the init detects the failed trial | **VERIFIED** | `item4b-<b>` |
| 4c | B `/Image` missing, or garbage: falls back to A in the same boot | **VERIFIED** (both) | `item4c-missing-<b>`, `item4c-garbage-<b>` |
| 4d | Power cut after the arm write; torn arm write; cut after the consume write; torn consume write | **VERIFIED** (the spec's "first 512 bytes new" tear cannot be observed; see below) | `item4d-*-<b>` |
| 5 | The same on Alpine stable (2026.04) | **VERIFIED**: no functional difference | all `*-stable` |
| 6 | Timing | **VERIFIED** (measured; numbers below) | `item6-tiny-<b>`, `item6-pad-<b>` |
| 7 | `bootargs` from the slot's `/cmdline` via `env import -t`; the whitelist leaves other variables alone | **VERIFIED** | `item7-cmdline-<b>`, `item7-probe-<b>` |
| 8 | `qd.root=<uuid>` from `part uuid`; `PARTUUID` and `PARTNAME` in `/sys/class/block/vda6/uevent` | **VERIFIED** (both keys are exposed) | any boot, e.g. `item4a-<b>` |
| 9 | Script falls off its end | **VERIFIED**: bootstd goes on to DHCP/TFTP, then stops at the `=>` prompt. A trailing `reset` stops that. | `item9-fallthrough-nic-<b>`, `item9-fallthrough-nonic-<b>`, `item9-reset-<b>` |
| 10 | Consume write fails (`readonly=on`): boot the committed slot | **VERIFIED** | `item10-readonly-<b>` |
| 11 | Damaged primary GPT | **VERIFIED** (U-Boot uses a backup at the disk's end; Linux needs `gpt`; nothing works if the backup is not at the end) | `item11-*-<b>` |
| 12a | Slot B block 0 zeroed | **VERIFIED**: `load` fails and A boots in the same boot | `item12a-<b>` |
| 12b | Slot B: old block 0, first 20 MiB of a different image | **VERIFIED**, and **dangerous**: `load` and `booti` succeed and the mixed kernel is started | `item12b-<b>` |
| 13 | Forced parameters appended after `/cmdline`; init exits → panic → reset → committed slot | **VERIFIED**, with one script change: a slot's `--` disabled the forced parameters until the script stripped it | `item7-cmdline-<b>`, `item13-panic-<b>`, `item13-panic0-<b>`, `item13-dashdash-<b>`, `item13-gsub-probe-<b>`, `t/pre-gsub/` |

### 1. Raw state I/O in the script
- `part start virtio 0 2 v` and `part start virtio 0 state1 v` both work and set plain hex (`14800`).
  - `part number virtio 0 slot-b v` gives `0x5`. A `0x5` partition number is accepted by `load virtio 0:0x5`.
  - **`part uuid virtio 0:data v` fails** ("Bad partition specification"), on both builds. The `<dev>:<part>` form takes numbers only. The script therefore runs `part number ... data` first.
- **`${devtype} read/write` act on the "current" device**, according to the command's help text (`virtio device [dev] - show or set current virtio block device`; the read/write usage takes no device argument). The script therefore runs `${devtype} dev ${devnum}` first. Only device 0 was tested, so whether a non-zero boot device needs it is NOT RUN. It will matter on the A733 when both SD and eMMC are present.
  - A command name taken from a variable (`${devtype} dev 0`) works in hush.
- `env import -c <addr> 0x1000 seq slot next` is selective. Without `-d` it does **not** delete listed names that are missing from the blob (SOURCE: `lib/hashtable.c`, `H_NOCLEAR`). The script therefore clears `seq/slot/next` before each import and copies the result into per-copy names (`qd_seq1` and so on).
- Beyond the CRC, a copy is valid only if `seq` is non-empty and `slot` and `next` are each `A` or `B`.
- **Cross-format check:** U-Boot read the Linux-written copy 2 (`seq=2 slot=A next=B`), and Linux read U-Boot's copy 1 (`seq=3 slot=A next=A`) with a good CRC.
  - After 4a, both copies are **byte-identical** to the host builder's `blob(seq, slot, next)`. That covers the U-Boot export (copy 1, seq 3) and the Linux write (copy 2, seq 4).
  - **Both write positions:** in 4a, U-Boot writes copy 1 and Linux writes copy 2. `item4a-mirror` starts with copy 2 current (`--state1 0,A,A --state2 1,A,A`). There Linux arms into p2 (sector 83968), U-Boot consumes into p3 (sector 86016, "at block 15000"), Linux commits into p2, and the final boot writes nothing.
- hush features checked: `elif`, `test ... -o ...`, `&&` chains, and `test 0x10 -gt 0xf` (base-0 parsing). `setexpr` emits bare hex (`f + 1` → `10`).

### 2. Choosing between the copies (all boots in report mode; 0 U-Boot writes in each)
| case | copy1 | copy2 | picked | booted |
|---|---|---|---|---|
| newer2 | 1,A,A | 2,B,B | copy2 | B |
| newer1 | 5,B,B | 4,A,A | copy1 | B |
| hex | 9,A,A | a,B,B | copy2 | B |
| hex2 | f,A,A | 10,B,B | copy2 (a string compare would pick copy 1) | B |
| tie | 3,A,A | 3,B,B | copy1 (tie rule) | A |
| flip1 / zero1 / ff1 | corrupt | 4,A,A or 4,B,B | copy2 | as copy2 |
| flip2 / zero2 / ff2 | 5,B,B | corrupt | copy1 | B |
| bothflip / bothzero / bothff | corrupt | corrupt | none | A + `qd.state=lost` |
| lost-noA | zero | ff, and A has no `/Image` | none | B + `qd.state=lost` |

"flip" XORs one data byte (offset 6) of an otherwise valid blob.

### 3. Normal boot writes nothing
- `item3-boot1` (first boot of a pristine image) and `item3-boot2` (second boot): `U-Boot wrote 0 request(s); Linux wrote 0`.
- `cmp` of the pristine image against the image after both boots: 0 differing bytes.
- Boot 3 of 4a (a steady committed slot, inside one process) also wrote nothing.
- With p1 typed "basic data", the `efi_mgr` bootmeth prints "Cannot persist EFI variables without system partition" and writes nothing.

### 4a. Block-write trace of the full cycle (`item4a-edge.txt`; stable identical)
```
p2 state1 @83968, p3 state2 @86016, p6 data @612352 (512 B sectors)
boot 1 (A, committed)  U-Boot: none
                       Linux:  sector 86016 n 8  (p3 state2: arm, seq=2 next=B)   sector 612352 n 8 (p6: test init's "armed" record)
boot 2 (trial of B)    U-Boot: sector 83968 n 8  (p2 state1: "QD: trial of B consumed: wrote seq=3 next=A at block 14800")
                       Linux:  sector 86016 n 8  (p3 state2: commit, seq=4 slot=B next=B)
boot 3 (B, committed)  U-Boot: none;  Linux: none  -> "INIT: STEADY slot B committed, nothing written", poweroff
QMP: RESET, RESET, SHUTDOWN
```
- U-Boot's consume is exactly one 8-sector request to the older copy.
- Each Linux state write is one 4 KiB request: `pwrite` + `fsync` on `/dev/vdaN`, with no filesystem.

### 4b and 4c
- **4b:** A arms, and U-Boot consumes (writes `seq=3 next=A`). B boots and reboots without committing. The next boot runs A from copy 1 (`seq=3 slot=A next=A`) with no write.
  - A's init reads its own record on p6 ("armed B at seq 2"), sees `slot=A next=A seq=3 > 2`, and prints `TRIAL OF B FAILED`.
  - The state alone cannot tell "failed trial" from "never armed". Only `seq` advancing past the armed seq shows it, so the arming side must remember that seq. This test keeps it raw on p6.
- **4c missing:** `Failed to load '/Image'` → `QD: slot B failed` → A boots in the same boot.
- **4c garbage** (4 MiB of random bytes): `load` succeeds, then `Bad Linux ARM64 Image magic!` → `booti` returns → A boots in the same boot. Both cases end in A printing TRIAL FAILED.

### 4d. Power cuts
- **Kill right after the arm write** (`killarm`): on the next power-on, U-Boot consumes, B boots and commits, then B boots with no writes. The armed state survived.
- **Torn arm write:**
  - The spec's tear (first 512 bytes new, rest old) is **byte-identical to the new blob**. Both blobs are about 25 bytes of content followed by zero padding, so under 512 B sector atomicity the 4 KiB state write is effectively atomic. Logged in the harness notes of `item4d-tornarm-run1-*`.
  - To exercise the CRC path, the test tore inside sector 0 instead (10 bytes new: CRC + `next=B`, rest old). Copy 2 is rejected (`v2=0`), and copy 1 (`seq=1 A/A`) boots A with no trial.
  - A's init reports `ARM WAS LOST (state seq 1 < armed seq 2)`.
- **Kill right after U-Boot's consume write** (`killconsume`): the next boot is committed A. The trial was used up although B never ran. This is the intended "one attempt" semantics.
- **Torn consume write** (copy 1 torn the same way): copy 2 (`seq=2 next=B`) is current again, so **B gets a second attempt**. U-Boot consumes again, B commits, and B is steady.
  - Safe, but a trial can run more than once if U-Boot's own write is torn.

### 5. Alpine stable (2026.04-r1) vs edge (2026.10-r2)
- No command or behaviour difference that the script depends on. Every scenario gave the same decisions.
- Cosmetic differences on stable only:
  - "Bloblist at 0 not found (err=-2)" and "alloc space exhausted" before the banner;
  - `virtio dev` prints `1af4` instead of `00001af4`.
- Both builds:
  - same bootmeths (`extlinux`, `script`, `efi_mgr`, `efi`, `qfw`, `pxe`, `vbe_simple`), `boot_targets=qfw usb scsi virtio nvme dhcp`, `bootdelay=2`;
  - no `hash`/`sha256` command, and `crc32 -v` (verify) is not supported.

### 6. Timing (TCG, `-cpu max,pauth-impdef=on -smp 2`, 1 GiB)
- Measured on a host with load average 8 from other work, so the outliers are host noise. Boot loop: committed A, whose init reboots at once. 5 cycles each.
- All rows load the 38 MB uncompressed `Image`.

Host noise only adds time, so the minimum is the best estimate.

| | banner → next banner: min / median (max) | banner → `Starting kernel`: min / max |
|---|---|---|
| tiny initrd (0.9 MB), edge | 5.60 / 5.63 s (6.21) | 2.78 / 3.09 s |
| tiny initrd, stable | 5.12 / 5.55 s (6.47) | 2.55 / 2.95 s |
| 35 MB initrd (34 MiB random filler, uncompressed cpio), edge | 5.79 / 6.99 s (15.72) | 2.64 / 4.21 s |
| 35 MB initrd, stable | 5.39 / 5.98 s (9.28) | 2.61 / 3.34 s |

The 15.7 s outlier spent its extra time inside Linux's initramfs unpack: host noise, not U-Boot.

- U-Boot alone (banner → `Starting kernel`) is about 2.6–3.0 s:
  - **2.0 s of that is the stock `bootdelay=2`**;
  - about 0.5 s is U-Boot init plus bootflow scanning;
  - the script (state reads and loads) runs from 0.06 s to 0.45 s.
- Linux from `Starting kernel` to `/init` is about 2.4 s. The 35 MB initrd adds about 0.4–0.5 s to unpack.

### 7 and 13. Command line from the slot plus forced parameters
- Slot A's `/cmdline`: `bootargs=console=ttyAMA0 loglevel=7 qd.from=slot-a-cmdline qd.slot=B panic=0`, plus lines `bootcmd=…`, `seq=ff` and `slot=B`.
- `/proc/cmdline`:
  `console=ttyAMA0 loglevel=7 qd.from=slot-a-cmdline qd.slot=B panic=0 panic=5 watchdog.open_timeout=60 qd.slot=A qd.root=9f0c5a8e-…`
  - The forced parameters come last.
  - The import is whitelisted to `bootargs`, so the other lines are ignored. At the prompt on the same disk (`item7-probe-<b>`): `setenv slot X; setenv seq 1`, load `/cmdline`, `env import -t … bootargs`. Afterwards `slot=X seq=1 bootcmd=bootflow scan -lb`, and only `bootargs` changed.
  - **A slot can still put its own `qd.slot=` earlier.** Our init must take the **last** occurrence (the test init does).
- **13, panic:** A arms. B's init returns, giving "Kernel panic - not syncing: Attempted to kill init!" and then "Rebooting in 5 seconds..". About 5 s later the next banner appears; QMP shows `RESET guest-reset`. A boots (committed), and its init reports TRIAL OF B FAILED.
- **`panic=0` from the slot** (`item13-panic0`): the cmdline is `… panic=0 panic=5 …`. The last value wins: "Rebooting in 5 seconds..", then A.
- **Obstacle: `--` in the slot's `/cmdline`** (`t/pre-gsub/item13-dashdash-<b>`).
  - With `bootargs=console=ttyAMA0 --`, the forced parameters still appear in `/proc/cmdline`. But the kernel passes everything after `--` to init, so `panic=5` and `watchdog.open_timeout=60` were never applied.
  - The panic printed "end Kernel panic" with no "Rebooting", and the machine **hung** until the harness timeout (150 s).
  - A slot can therefore neutralise the forced parameters without leaving them out. This is a misconfiguration hazard rather than a security hole, since the slot's own kernel could do the same.
- **Smallest fix (in the final script):** `setexpr bootargs gsub "(^| )--( |$)" " " "${bootargs}"` before appending. `setexpr gsub` exists on both builds.
  - Tested at the prompt (`item13-gsub-probe-<b>`): `console=ttyAMA0 -- foo` → `console=ttyAMA0 foo`; a trailing `--` is removed; `--b` is kept.
  - End to end (`item13-dashdash-<b>`): `console=ttyAMA0  panic=5 …`, "Rebooting in 5 seconds..", then A with TRIAL FAILED.

### 8. Partition identity
- `qd.root=9f0c5a8e-3d2b-4c6a-b1e7-2a4d6f8e0c16` (p6's GPT partition GUID) reaches the command line.
- `/sys/class/block/vda6/uevent` (kernel 7.3.7):
  `MAJOR=253 MINOR=6 DEVNAME=vda6 DEVTYPE=partition DISKSEQ=1 PARTN=6 PARTNAME=data PARTUUID=9f0c5a8e-3d2b-4c6a-b1e7-2a4d6f8e0c16`
  - **Both `PARTNAME` and `PARTUUID` are there.** The test init finds `state1`, `state2` and `data` by `PARTNAME`.

### 9. Falling off the end (both slots unbootable)
- **Without the final `reset`** (`item9-fallthrough-*`), the script returns and bootflow carries on:
  - With a NIC: it scans `virtio-net#32.bootdev`, DHCP binds, and it TFTPs `0A00020F.img` from 10.0.2.2. slirp refused it, so then "No more bootdevs".
  - **It then sits at the `=>` prompt forever** (harness timeout 150 s). Without a NIC it goes straight to "No more bootdevs" and the prompt.
  - So on a LAN, a DHCP/TFTP server could supply the kernel.
- **With `reset`** (final script): a reset loop of about 3.3 s per cycle with **zero writes** (`item9-reset-*`, 3 cycles shown).
- A `reset` in the script cannot cover a missing or corrupt `boot.scr`. In that case bootstd still falls through to network and then the prompt. Closing that needs our own env (`boot_targets`, `bootcmd`) or our own build.

### 10. Consume write fails (`-drive …,readonly=on`)
```
QD: state copy2: seq=2 slot=A next=B (v1=1 v2=1)
virtio write: device 0 block # 83968, count 8 ... -5 blocks written: ERROR      (QMP: BLOCK_IO_ERROR "Operation not permitted")
QD: could not record the trial; booting committed slot A
```
- The `${devtype} write` exit status is reliable. The script boots the committed slot, not the trial.

### 11. Damaged primary GPT (one byte of the disk GUID in the LBA 1 header flipped)
| case | U-Boot | Linux (default) | Linux with `gpt` on the cmdline |
|---|---|---|---|
| primary bad, backup at the disk's last LBA | uses the backup **silently** (no message, no repair write); the script runs, A boots | **no partitions** (no `vda:` line), so the init cannot find state | `Primary GPT is invalid, using alternate GPT.`, and all 6 partitions are found |
| image written to a 64 MiB larger disk, primary intact | fine | warns `GPT:Alternate GPT header not at the end of the disk` and uses the primary | n/a |
| larger disk **and** primary bad (backup not at the last LBA) | finds no partitions, so no script; "No more bootdevs" and **stops at `=>`** | no partitions | **no partitions** |

- Linux checks the backup GPT only with the `gpt` parameter (`force_gpt`), and only at the last LBA.
- Recommendations:
  - add `gpt` to the forced parameters;
  - have the installer or first boot move the backup GPT to the end of the real disk. An image written to a larger card has no usable backup until then.
- Linux view transcripts: `item11-*-linux-*`, with the damaged disk attached as `vdb`. Results with `gpt`: `item11-gpt-*`.

### 12. Half-written slot B (trial of B pending; A good)
- **(a) Block 0 zeroed:** `load` fails at once (no FAT), `QD: slot B failed`, and A boots in the same boot.
  - The FAT32 backup boot sector (partition sector 6) was intact (`55aa`, `mkfs.fat`, `FAT32`). U-Boot does not fall back to it, which is what makes "wipe block 0" sufficient.
- **(b) Old block 0, then the first 20 MiB of a different image** (same FAT geometry, `linux-lts` 7.3.7 `Image`, 40 MB):
  - The new image's FATs and directory are in the first 2 MiB, so U-Boot reads a 40 MB `/Image`: about 18 MB of new bytes and the rest old.
  - `load` succeeds, `booti` accepts the header and prints "Starting kernel ...". After that came `"Synchronous Abort" handler, esr 0x02000000` (still on U-Boot's vectors), then `Resetting CPU`.
  - The reset was luck. The trial had already been consumed, so the next boot was A.
  - A different mix could hang in the kernel with no way back, because stock U-Boot starts no watchdog.
- **Conclusion:**
  - "Wipe block 0 first, write it last" is **enough to make an interrupted slot write unloadable**, as (a) shows. The block-0 wipe must be flushed before the bulk write, and the final block-0 write must come after an `fsync` of the bulk.
  - It does **not** protect against a slot that is complete but wrong, nor against writing without the wipe, as (b) shows.
  - Content verification would need a FIT image with hashes (or signatures) or a custom build. Stock has no `hash` command and no `crc32 -v`.

## State blob layout (what both sides wrote)
- 4096 bytes at block 0 of p2 (`state1`) and of p3 (`state2`).
- `ENV_REDUNDANT` is off in both builds, so the header is 4 bytes:
```
0    le32  crc32(bytes[4..4096])        (zlib/IEEE)
4    "next=X\0seq=H\0slot=Y\0" "\0"     keys sorted as U-Boot exports them; H = lowercase hex, no 0x
...  zero padding to 4096
e.g. d4 d6 26 3d  "next=A\0seq=3\0slot=A\0"  (copy written by U-Boot in 4a)
```
- Valid means: the CRC matches, `seq` is non-empty hex, and `slot` and `next` are each `A` or `B`.
- Current copy: the valid copy with the higher `seq`. A tie goes to copy 1. If none is valid, the state is lost.
- Writers always write the other copy (the older or invalid one) with `seq+1`.
- Partition type for p2/p3: a private GUID, `a52e0907-a206-405b-8066-c3e3327cdb54`. **Do not use U-Boot's env type GUID `3de21764-…`.** On a build with `ENV_IS_IN_MMC` + `PARTITION_TYPE_GUID`, U-Boot would treat that partition as its own environment, and `saveenv` would overwrite our state.

## Final script (`exp5/boot.txt`; wrapped by `../scripts/mkscr.py`)
```
echo "QD: boot.scr on ${devtype} ${devnum}:${distro_bootpart}"
setenv qd_dev "${devtype} ${devnum}"
setenv qd_b1 0x48000000
setenv qd_b2 0x48001000
setenv qd_bw 0x48002000
setenv qd_cl 0x48003000
${devtype} dev ${devnum}
setenv qd_v1 0
setenv qd_v2 0
if part start ${qd_dev} state1 qd_lba1 && part start ${qd_dev} state2 qd_lba2; then
  setenv seq; setenv slot; setenv next
  if ${devtype} read ${qd_b1} ${qd_lba1} 8 && env import -c ${qd_b1} 0x1000 seq slot next; then
    if test -n "${seq}" && test "${slot}" = A -o "${slot}" = B && test "${next}" = A -o "${next}" = B; then
      setenv qd_v1 1; setenv qd_seq1 ${seq}; setenv qd_slot1 ${slot}; setenv qd_next1 ${next}
    fi
  fi
  setenv seq; setenv slot; setenv next
  if ${devtype} read ${qd_b2} ${qd_lba2} 8 && env import -c ${qd_b2} 0x1000 seq slot next; then
    if test -n "${seq}" && test "${slot}" = A -o "${slot}" = B && test "${next}" = A -o "${next}" = B; then
      setenv qd_v2 1; setenv qd_seq2 ${seq}; setenv qd_slot2 ${slot}; setenv qd_next2 ${next}
    fi
  fi
fi
setenv qd_cur 0
if test ${qd_v1} = 1; then setenv qd_cur 1; fi
if test ${qd_v2} = 1; then
  if test ${qd_cur} = 0; then setenv qd_cur 2; elif test 0x${qd_seq2} -gt 0x${qd_seq1}; then setenv qd_cur 2; fi
fi
setenv qd_extra
if test ${qd_cur} = 1; then
  setenv seq ${qd_seq1}; setenv slot ${qd_slot1}; setenv next ${qd_next1}; setenv qd_old ${qd_lba2}
elif test ${qd_cur} = 2; then
  setenv seq ${qd_seq2}; setenv slot ${qd_slot2}; setenv next ${qd_next2}; setenv qd_old ${qd_lba1}
else
  echo "QD: no valid state copy (v1=${qd_v1} v2=${qd_v2}); trying A then B"
  setenv slot A; setenv next A; setenv qd_extra " qd.state=lost"
fi
if test ${slot} = A; then setenv qd_other B; else setenv qd_other A; fi
setenv qd_order "${slot} ${qd_other}"
if test ${qd_cur} != 0; then
  echo "QD: state copy${qd_cur}: seq=${seq} slot=${slot} next=${next} (v1=${qd_v1} v2=${qd_v2})"
  if test "${next}" != "${slot}"; then
    setexpr seq ${seq} + 1
    setenv qd_trial ${next}
    setenv next ${slot}
    if env export -c -s 0x1000 ${qd_bw} seq slot next && ${devtype} write ${qd_bw} ${qd_old} 8; then
      echo "QD: trial of ${qd_trial} consumed: wrote seq=${seq} next=${next} at block ${qd_old}"
      setenv qd_order "${qd_trial} ${slot}"
    else
      echo "QD: could not record the trial; booting committed slot ${slot}"
    fi
  fi
fi
part number ${qd_dev} data qd_dpn
part uuid ${qd_dev}:${qd_dpn} qd_root
for s in ${qd_order}; do
  if test ${s} = A; then setenv qd_p slot-a; else setenv qd_p slot-b; fi
  part number ${qd_dev} ${qd_p} qd_pn
  echo "QD: trying slot ${s} (${qd_p} = ${qd_dev}:${qd_pn})"
  setenv bootargs "console=ttyAMA0"
  if load ${qd_dev}:${qd_pn} ${qd_cl} /cmdline; then env import -t ${qd_cl} ${filesize} bootargs; fi
  if load ${qd_dev}:${qd_pn} ${kernel_addr_r} /Image && load ${qd_dev}:${qd_pn} ${ramdisk_addr_r} /initrd; then
    setexpr bootargs gsub "(^| )--( |$)" " " "${bootargs}"
    setenv bootargs "${bootargs} panic=5 watchdog.open_timeout=60 qd.slot=${s} qd.root=${qd_root}${qd_extra}"
    echo "QD: booting slot ${s}: ${bootargs}"
    booti ${kernel_addr_r} ${ramdisk_addr_r}:${filesize} ${fdtcontroladdr}
  fi
  echo "QD: slot ${s} failed"
done
echo "QD: no slot booted; resetting"
reset
```
- QEMU-specific parts:
  - the default `console=ttyAMA0`, used when a slot has no `/cmdline`;
  - `${fdtcontroladdr}`. On the A733 the DTB comes from somewhere else (`fdt_addr_r`).
- The 8-block counts assume 512 B blocks.

## Changes from the scheme as given, and why
1. **`${devtype} dev ${devnum}` before the raw reads and writes.** The blk commands use the current device.
2. **`part uuid` by number.** It rejects partition names, so the script runs `part number … data` first.
3. **Script-side validation beyond the CRC** (field values), **and clearing variables before each import.** `env import` without `-d` keeps stale values.
4. **A tie on `seq` picks copy 1**, in both the script and the init.
5. **A failed consume write boots the committed slot** (item 10).
6. **Forced parameters appended last** (item 13), and the init reads the **last** `qd.slot=`.
7. **Final `reset`** instead of falling off the end (item 9).
8. **Strip a standalone `--` from the slot's bootargs** before appending the forced parameters (item 13). Without it, a slot's `--` turned them into init arguments, and the panic hung instead of resetting.

Not changed, but recommended:
- Add **`gpt`** to the forced parameters (item 11).
- Relocate the backup GPT at install or first boot.
- **Content verification of the slot** (FIT with hashes, or a custom build with `hash`), plus a **U-Boot-armed watchdog**. Item 12b shows a loadable but wrong kernel can be started, and only luck brought it back.

## Surprising or worth knowing
- A trial's single attempt is consumed before the kernel runs. A power cut between the consume and B's init costs the trial (`killconsume`).
- A torn **consume** write gives the trial a second attempt (`tornconsume`).
- A trial boot and a fallback boot look the same to the init: in both, the state says `slot=A next=A` and the running slot is B. The fallback case is "A failed to load while committed". If that matters, the script could add something like `qd.boot=trial|fallback` (not done).
- With this blob layout, all meaningful bytes sit in the first 512 B sector, so a 512 B tear cannot corrupt a copy.
- The kernel exposes `PARTNAME` and `PARTUUID` in the partition uevent, so no blkid is needed.
- Stock `bootdelay=2` is most of U-Boot's time, and it lets anyone on the serial console reach the prompt.
