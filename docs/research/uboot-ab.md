# U-Boot A/B updates with automatic rollback: research notes (2026-12-02/03)

Scope: develop the boot chain in QEMU with U-Boot, then carry it to the Radxa Cubie A7Z (Allwinner A733).
Linux userspace is our own Rust code, so these notes give exact on-disk formats.

Conventions
- "U-Boot source" means tag **v2026.10** (commit `a58e2b7af42c179ace2c6210de0a219fa3f3cf3c`) on the GitHub mirror, `https://github.com/u-boot/u-boot/blob/v2026.10/<path>`. Below I write it as `U:<path>`.
- **VERIFIED** means I ran it here: QEMU 11.1.3 on the host, and Alpine edge `u-boot-qemu-2026.10-r2` (aarch64) as `-bios`.
- **SOURCE** means read in the source but not run.
- **UNCONFIRMED** means neither.
- Experiment files live under `target/research/uboot/`: `exp1/` (U-Boot prompt probe), `exp2/` (boot, A/B, write traces), `exp3/` (env format), `exp4/` (watchdog), and `scripts/` (the helper scripts and test init used).
  - That directory (580 MB of downloads, disk images and transcripts) is not in the repository. Kept next to these notes, in `uboot-ab/`: the experiment's script (`boot.txt`), the tool that wraps it as `boot.scr` (`mkscr.py`), the env reader/writer (`ubenv.py`), and two blobs written by U-Boot to test a Rust implementation against: `abstate.bin` (`/ABSTATE`, 4 KiB, from `env export -c`) and `env-flash.bin` (the 256 KiB flash environment from `saveenv`, CRC `0a2d78a9`).
- No U-Boot was built. The x86 answers come from the defconfig and docs only.
- Side note: Alpine's APKBUILD now downloads U-Boot from `git.u-boot-project.org`, and the Kconfig help links to `docs.u-boot-project.org`. The project seems to be moving domains. `docs.u-boot.org` still served the pages I fetched.

---

## TL;DR: the constraints that matter

1. **Alpine's prebuilt U-Boot is usable for QEMU aarch64 but has no `bootcount` and no watchdog.**
   - `u-boot-qemu` exists for aarch64 (`qemu_arm64`), armv7/armhf (`qemu_arm`) and riscv64 (`qemu-riscv64`, `qemu-riscv64_smode`). There is **no x86 U-Boot in Alpine at all**.
   - The aarch64 build is stock `qemu_arm64_defconfig`:
     - no `CONFIG_BOOTCOUNT_LIMIT` (the binary has no "Bootlimit" string; VERIFIED);
     - no `CONFIG_WDT` (no `wdt` command; VERIFIED);
     - environment in the second CFI pflash (`ENV_IS_IN_FLASH`), which Alpine's `linux-virt` kernel cannot write: `MTD_PHYSMAP_OF` is off.
   - It does have everything needed for **script-level A/B** (VERIFIED end to end): `load`, `booti`, `setexpr`, `env import/export -c`, `fatwrite`, `saveenv`, `test`, hush `for`/`if`.
   - `virtio read/write` and `reset` are present but were not exercised.
   - Standard boot's `script` bootmeth runs `/boot.scr` from the virtio disk without any env change.
2. **Simplest scheme that works on stock U-Boot (VERIFIED in QEMU, single copy):**
   - `boot.scr` implements RAUC's `BOOT_ORDER` / `BOOT_x_LEFT` logic.
   - State lives in a **fixed-size file on the FAT boot partition** in U-Boot binary env format, read with `env import -c` and written with `env export -c` + `fatwrite`.
   - Linux confirms by rewriting the file **in place**: same size, `pwrite` at offset 0, `fsync`.
   - Single-copy caveat: the state is rewritten on *every* boot, and a torn write falls back to the script's defaults (`A B`, 3, 3), which may pick a bad slot.
   - Untested hardening: two state files written alternately, and skipping the U-Boot write once the slot is confirmed.
   - Block-level traces (section 7) show the per-boot writes:
     - U-Boot `fatwrite` writes only the 8 data sectors of the 4 KiB file plus 1 root-directory sector.
     - Linux (mount, `pwrite`, `fsync`, `umount`) writes those same 9 sectors plus the FAT boot sector twice (dirty flag set, then cleared).
     - Neither touches the FAT or FSInfo.
   - **Do not give the boot partition the ESP type GUID.** On an ESP, Alpine's U-Boot creates `/ubootefi.var` (EFI variable store) at first boot, which allocates clusters and writes the FAT. With the "basic data" type `EBD0A0A2-…`, bootstd still runs `boot.scr` and nothing else is written.
   - It fell back from a bad slot A to B after 3 tries and kept B across power cycles. Transcript in section 7.
   - The same script ports to the A733: change `virtio` to `mmc` (the script takes these from `${devtype} ${devnum}:${distro_bootpart}`, which bootstd sets).
   - Upstream sunxi defaults the env to `ENV_IS_IN_FAT` (`uboot.env` on the first bootable/first FAT partition), so the file-on-FAT model carries over either way.
3. **Env on disk.** The format, VERIFIED byte for byte against U-Boot:
   - `le32 crc32(data)` + [redundant only: 1 flag byte] + sorted `key=value\0` entries + an extra `\0` + **zero padding to `ENV_SIZE`**.
   - The CRC covers *all* of `data`, padding included.
   - In the stored form `\` is escaped as `\\`, and a lone `\x` reads back as `x` (VERIFIED).
   - Redundancy picks the copy with valid CRC. If both are valid, the higher flag wins, with 255→0 wraparound treated as newer.
4. **Power safety.**
   - FAT has no atomic rename, so **never create, rename, truncate or extend** the env file from Linux. Overwrite a preallocated file in place.
   - Torn data is caught by the CRC. Use **two files** (`uboot.env` + `uboot-redund.env`, or two state files) and alternate between them, so one valid copy always survives.
   - U-Boot's own `fatwrite`/`saveenv` of a same-size existing file also overwrites the clusters in place (SOURCE: `U:fs/fat/fat_write.c set_contents`). It does rewrite the directory cluster holding the entry (size and date fields), so keep the env files in a directory of their own, away from the kernels.
5. **Watchdog.**
   - QEMU 11.1 `virt` accepts `-device sbsa-gwdt` and **puts it in the DTB** (`arm,sbsa-gwdt` @ 0x0f001000/0x0f000000, SPI 10, `timeout-sec = 30`; VERIFIED). `-device i6300esb` (PCI) also works on `virt` and x86.
   - Alpine **`linux-virt` aarch64 has `CONFIG_WATCHDOG` off**. Use `linux-lts` (`sbsa_gwdt.ko`, `i6300esb.ko`, `softdog.ko`) or our own kernel.
   - `linux-virt` x86_64 has `i6300esb.ko` and `iTCO_wdt.ko`, but no ib700 driver.
   - U-Boot has a driver for `sbsa-gwdt` (`CONFIG_WDT_SBSA`), but not for i6300esb, iTCO or ib700.
   - Arming the watchdog in U-Boot before Linux therefore needs a custom build on aarch64 (`WDT`, `WDT_SBSA`, `WATCHDOG_AUTOSTART`). It cannot be done on x86 with upstream drivers.
   - Linux side VERIFIED on both devices: keepalive pets for 3×2 s, then no petting, then QMP `WATCHDOG {"action":"reset"}` and a reboot.
6. **A733 (Cubie A7Z).**
   - Radxa ships Allwinner's **BSP U-Boot 2018.07** (`radxa/u-boot` branch `cubie-aiot-v1.4.6`). Its `radxa-cubie-a7z_defconfig` sets `CONFIG_DISTRO_DEFAULTS=y`. In that case `env/sunxi_flash.c` **always loads the default env** (spot-checked), so a saved env is never read back.
   - No bootcount, no watchdog autostart.
   - Upstream U-Boot has no A733 support yet.
   - The unofficial `DockSeed/a733-bootchain` (A7S) adds bootcount in an RTC GP register and the sunxi watchdog.
   - Conclusion: on hardware we will need our own U-Boot build anyway. A `boot.scr` + state-file scheme is the most portable thing to develop now.

---

## 1. U-Boot for QEMU, prebuilt (Alpine)

### Packages (VERIFIED from APKINDEX and pkgs.alpinelinux.org, 2026-12-02)

| Alpine branch | U-Boot version | `u-boot-qemu` arches | Files |
|---|---|---|---|
| edge | 2026.10-r2 | aarch64, armv7, armhf, riscv64 | aarch64: `/usr/share/u-boot/qemu_arm64/u-boot.bin` (1.5 MB); armv7: `qemu_arm/u-boot.bin`; riscv64: `qemu-riscv64/u-boot.bin`, `qemu-riscv64_smode/u-boot.bin` |
| v3.23 | 2025.10-r5 | aarch64 confirmed (riscv64/armv7 indexes not fetched) | not listed |
| v3.22 | 2025.04-r7 | aarch64 confirmed (riscv64/armv7 indexes not fetched) | not listed |

- Indexes: `https://dl-cdn.alpinelinux.org/alpine/{edge,v3.23,v3.22}/main/{aarch64,x86_64}/APKINDEX.tar.gz`. For edge only, I also fetched riscv64, armv7, armhf, x86 and loongarch64.
- x86 and x86_64 have only `u-boot` (common files) and `u-boot-tools`. **No QEMU x86 build.**
- Sources:
  - APKBUILD: https://gitlab.alpinelinux.org/alpine/aports/-/raw/master/main/u-boot/APKBUILD (last commit `ede75dd3`, 2026-11-23, "rebuild against ATF 2.14.15").
  - Its `board_configs`: `qemu:qemu_arm64` on aarch64, `qemu:qemu_arm` on arm*, `qemu:qemu-riscv64,qemu-riscv64_smode` on riscv64. There is no x86 case.
  - Contents: https://pkgs.alpinelinux.org/contents?name=u-boot-qemu&branch=edge&arch=riscv64&repo=main (and the same for armv7).
- The APKBUILD builds each board with plain `make <board>_config && make all`. **There is no config fragment**, so Alpine's `.config` equals upstream `configs/qemu_arm64_defconfig` plus Kconfig defaults.
- No `.config` is shipped, and U-Boot does not embed one. I therefore confirmed features at runtime (`help`, `printenv`, `bootmeth list`) and with `strings`.

### How to start them

- aarch64 (official doc https://docs.u-boot.org/en/latest/board/emulation/qemu-arm.html):
  ```
  qemu-system-aarch64 -machine virt -nographic -cpu cortex-a57 -bios u-boot.bin
  # persistent env: second 64 MiB pflash bank
  qemu-img create -f raw envstore.img 64M
  ... -drive if=pflash,format=raw,index=1,file=envstore.img
  ```
  - VERIFIED, including `-cpu max,pauth-impdef=on -smp 2`, which is faster for booting Linux under TCG.
  - `-bios` puts U-Boot in flash bank 0 at 0x0. `CONFIG_ENV_ADDR=0x4000000` is bank 1.
- riscv64 / armv7: `-bios u-boot.bin` on `-M virt`, by analogy with the U-Boot docs. **UNCONFIRMED** (not run).
- x86 (doc https://docs.u-boot.org/en/latest/board/emulation/qemu-x86.html):
  ```
  make qemu-x86_64_defconfig && make all
  qemu-system-x86_64 -nographic -bios u-boot.rom      # i440FX ("pc") by default
  # q35: choose the qemu-x86_q35 device tree in menuconfig
  ```
  - Linux is booted with `zboot` (bzImage).
  - The doc's example: `qfw load` then `zboot 01000000 - 04000000 <initrd size>`.

### What the Alpine aarch64 build can do (VERIFIED at the U-Boot prompt; transcript `exp1/transcript.txt`)

- **Version:** `U-Boot 2026.10 (Nov 23 2026 - 18:03:57 +0000)`, gcc (Alpine 15.2.0).
- **Default env:**
  - `bootcmd=bootflow scan -lb`, `bootdelay=2`, `boot_targets=qfw usb scsi virtio nvme dhcp`;
  - `kernel_addr_r=0x40400000`, `ramdisk_addr_r=0x44000000`, `scriptaddr=0x40200000`, `fdt_addr=0x40000000`, `fdtcontroladdr` set;
  - `Environment size: 471/262140` (so `ENV_SIZE` = 0x40000).
- **Commands present (excerpt of `help`):**
  - booting: `booti bootm bootz bootefi bootflow bootmeth bootdev`;
  - env: `env (import/export) saveenv setexpr`;
  - files and FAT: `load ls size save fatload fatls fatwrite fatmkdir fatrm`;
  - block devices: `virtio part nvme scsi`;
  - control: `source test itest reset poweroff qfw`.
- **Commands absent:** `sysboot` (but the extlinux *bootmeth* is present), `bootcount`, `wdt`, and `zboot` (x86 only).
- **Bootmeths:** `extlinux`, `script`, `efi_mgr`, `efi`, `qfw`, `pxe`, `vbe_simple`. There is **no `rauc` and no `android`**.
- **Virtio disk + GPT + FAT32** work: `virtio info`, `part list virtio 0` (shows names and type GUIDs), `fatls virtio 0:1 /A`, `load virtio 0:1 ...`.
- **`booti` refuses Alpine's `vmlinuz-virt`**, which is an *EFI zboot* image ("Linux kernel ARM64 EFI executable gzip compressed zboot Image"):
  - Setting `kernel_comp_addr_r`/`kernel_comp_size` does not help; U-Boot prints `Bad Linux ARM64 Image magic!`.
  - After extracting the gzip payload to a raw `Image`, `booti ${kernel_addr_r} ${ramdisk_addr_r}:${filesize} ${fdtcontroladdr}` boots Linux 7.3.7 with an **uncompressed newc cpio initrd**, and our `/init` runs (VERIFIED).
  - Design consequence: ship a raw `Image`. Alternatives: `Image.gz` with `kernel_comp_addr_r` set (the binary contains that help text, but I did not test it), or use `bootefi` for zboot (UNCONFIRMED).
- `strings`: no `Bootlimit`, `altbootcmd`, `upgrade_available`, `uboot.env`, `rauc` or `wdt`.

### Feature checklist (Alpine aarch64 = `qemu_arm64_defconfig` @ v2026.10)

Source for the "SOURCE" rows: `U:configs/qemu_arm64_defconfig`.

| Option | State | How established |
|---|---|---|
| `BOOTCOUNT_LIMIT`, `BOOTCOUNT_ENV` | off | VERIFIED: no command, no strings; not in defconfig; default n |
| `ENV_IS_IN_FLASH` | **on** (`ENV_ADDR=0x4000000`, `ENV_SIZE=ENV_SECT_SIZE=0x40000`) | SOURCE + VERIFIED ("Loading Environment from Flash") |
| `ENV_IS_IN_FAT`, `ENV_IS_IN_MMC` | off. `CONFIG_MMC` is explicitly off, so the MMC env cannot exist | SOURCE |
| `ENV_IS_NOWHERE` | off | SOURCE |
| `CMD_SAVEENV` / `saveenv` | on | VERIFIED |
| `WDT` | off | VERIFIED (no `wdt` command) |
| `AUTOBOOT` | on (`bootdelay=2`) | VERIFIED |
| `BOOTSTD` | on (`BOOTSTD_FULL=y`) | SOURCE + VERIFIED |
| `LEGACY_IMAGE_FORMAT`, `FIT`, `FIT_SIGNATURE` | on | SOURCE |
| `CMD_SETEXPR` | on | VERIFIED |

- x86 for comparison (`U:configs/qemu-x86_64_defconfig`, SOURCE only):
  - **`ENV_IS_IN_FAT=y`, `ENV_FAT_INTERFACE="virtio"`, `ENV_FAT_DEVICE_AND_PART="0:1"`**, `ENV_SIZE=0x40000`;
  - `BOOTSTD_FULL=y`;
  - `# CONFIG_CMD_SETEXPR is not set` (note: no `setexpr`!);
  - no bootcount, no WDT.

### The smallest custom build (if/when we want native bootcount + watchdog + FAT env)

`qemu_arm64_defconfig` plus a fragment like this. SOURCE: option names checked in `U:env/Kconfig`, `U:drivers/bootcount/Kconfig`, `U:drivers/watchdog/Kconfig`; the combination is UNCONFIRMED (not built).

```
# CONFIG_ENV_IS_IN_FLASH is not set       # FAT comes first in env_locations[] anyway (U:env/env.c)
CONFIG_ENV_IS_IN_FAT=y
CONFIG_ENV_FAT_INTERFACE="virtio"
CONFIG_ENV_FAT_DEVICE_AND_PART="0:1"
CONFIG_ENV_FAT_FILE="uboot.env"
CONFIG_ENV_REDUNDANT=y                     # adds the flag byte; second file is ENV_FAT_FILE_REDUND="uboot-redund.env"
CONFIG_ENV_SIZE=0x10000                    # same as the sunxi default
CONFIG_BOOTCOUNT_LIMIT=y
CONFIG_BOOTCOUNT_ENV=y
CONFIG_BOOTCOUNT_BOOTLIMIT=3
CONFIG_WDT=y
CONFIG_WDT_SBSA=y
CONFIG_WATCHDOG_AUTOSTART=y
CONFIG_WATCHDOG_TIMEOUT_MSECS=60000
CONFIG_CMD_WDT=y
```

- For the A733, the analogue is the board defconfig plus `BOOTCOUNT_*` and `WDT_SUNXI`.
- **Build time: UNCONFIRMED.** I did not build, because the task forbids running downloaded build scripts on the host. My estimate: a single `qemu_arm64` U-Boot build is on the order of 1–3 minutes on a modern 8+ core machine (`make -j$(nproc)`; needs gcc-aarch64, bison, flex, dtc, python3-setuptools/pyelftools, openssl-dev, gnutls-dev per Alpine's makedepends). Measure it before relying on it.

---

## 2. Boot counting and fallback in U-Boot (SOURCE)

### Code paths

| What | Where |
|---|---|
| `bootcount_inc()` / `bootcount_error()` | `U:include/bootcount.h` (lines ~100-135) |
| caller | `U:common/autoboot.c bootdelay_process()` (~l.455-485) |
| env backend | `U:drivers/bootcount/bootcount_env.c` |
| FS backend | `U:drivers/bootcount/bootcount_fs.c` |
| Kconfig | `U:drivers/bootcount/Kconfig` |
| doc | https://docs.u-boot.org/en/latest/api/bootcount.html |

### Semantics

- **Increment.**
  - In U-Boot proper, `bootdelay_process()` calls `bootcount_inc()` on *every* boot, before autoboot and so before the user can interrupt it. It does `bootcount_store(bootcount_load()+1)` and also `env_set_ulong("bootcount", n)`, which is decimal.
  - If `SPL_BOOTCOUNT_LIMIT` is on, SPL increments instead.
- **Selecting `altbootcmd`.**
  - `bootcount_error()` is true iff `bootlimit` is set and non-zero **and `bootcount > bootlimit`** (strictly greater).
  - When it is true, `altbootcmd` is run *instead of* `bootcmd`.
  - With `bootlimit=3`, boots 1-3 run `bootcmd` and boot 4 runs `altbootcmd`.
  - Every later boot also runs `altbootcmd` until someone resets the counter. A typical `altbootcmd` switches the slot, zeroes `bootcount` and `upgrade_available`, runs `saveenv`, then `run bootcmd`.
- **`upgrade_available`** (env and FS backends only):
  - `BOOTCOUNT_ENV`: `bootcount_store()` writes `bootcount` and calls `env_save()` **only if `upgrade_available` ≠ 0**. `bootcount_load()` returns 0 when `upgrade_available` = 0.
  - So with `upgrade_available=0` the counter is never saved, the env is not written on every boot, and `altbootcmd` never triggers. Set it to 1 only after installing an update.
  - `BOOTCOUNT_FS`: `upgrade_available` lives inside the 4-byte file, not in the env.
- **Who resets it.**
  - Doc: "It is the responsibility of some application code (typically a Linux application) to reset the variable `bootcount`" to 0 after a successful boot.
  - Kconfig help for `BOOTCOUNT_ENV`: userspace "must set the `upgrade_available` and `bootcount` variables to 0" once booted.
- **Number formats.**
  - `bootcount` and `bootlimit` are read with `env_get_ulong(...,10)` (decimal).
  - `setexpr` writes **hex without `0x`** (`env_set_hex`, `U:cmd/setexpr.c`).
  - `test` parses with `simple_strtol(...,0)` (auto base, `U:cmd/test.c`), so `test a -gt 0` is false. RAUC therefore writes `test 0x${BOOT_A_LEFT} -gt 0`.
  - Keep counters below 10 or always prefix `0x`.

### Backends (choice in `U:drivers/bootcount/Kconfig`; files in `U:drivers/bootcount/`)

| Backend | Where the count lives | QEMU `virt` | QEMU x86 |
|---|---|---|---|
| `BOOTCOUNT_GENERIC` | magic+count words at `SYS_BOOTCOUNT_ADDR` (magic `0xB001C041`) | needs RAM or a register that survives reset (UNCONFIRMED: does QEMU keep RAM across `system_reset`? usually yes for guest reset, no across processes) | same |
| `BOOTCOUNT_ENV` | env vars `bootcount`, `upgrade_available` | **yes**, any writable env (flash, or FAT in a custom build) | yes (FAT env) |
| `BOOTCOUNT_FS` | file `SYS_BOOTCOUNT_FS_NAME` (default `/boot/failures`) on `SYS_BOOTCOUNT_FS_INTERFACE` / `SYS_BOOTCOUNT_FS_DEVPART` (defaults `mmc`, `0:1`) | yes, with interface `virtio` (docs: tested on FAT and EXT) | yes |
| `BOOTCOUNT_RAM` | DRAM with bit-error protection | UNCONFIRMED | UNCONFIRMED |
| `BOOTCOUNT_AM33XX(_NVMEM)`, `BOOTCOUNT_AT91` | SoC-specific | no | no |
| `DM_BOOTCOUNT` + `DM_BOOTCOUNT_RTC` / `_I2C` / `_I2C_EEPROM` / `_SPI_FLASH` / `_PMIC_PFUZE100` / `_SYSCON` / `_ZYNQMP`, `BOOTCOUNT_MEM` (`compatible = "u-boot,bootcount"` register that survives soft reset) | device from DT (`/chosen/u-boot,bootcount-device`) | `BOOTCOUNT_MEM` on a spare MMIO word is conceivable but QEMU devices are reset (UNCONFIRMED) | — |

- The `BOOTCOUNT_FS` file format (`U:drivers/bootcount/bootcount_fs.c`) is 4 bytes: `{u8 magic=0xBD, u8 version=1, u8 bootcount, u8 upgrade_available}`.
  - U-Boot writes it only while `upgrade_available` ≠ 0.
  - Linux confirms by writing `BD 01 00 00`. This is the smallest possible confirm write: one sector.
- **There is no EFI-variable bootcount backend in U-Boot** (directory listing at v2026.10). That one is UNCONFIRMED beyond the listing.
- **What Linux writes to confirm:**
  - ENV backend: `bootcount=0` and `upgrade_available=0` in the env, in the env format below.
  - FS backend: the 4-byte file.
  - Our script scheme: reset `BOOT_<slot>_LEFT` (and optionally `BOOT_ORDER`) in the state blob.

---

## 3. U-Boot environment on disk (SOURCE + VERIFIED)

### Binary layout

Sources: `U:include/env_internal.h` (`env_t`), `U:env/common.c` (`env_import`, `env_check_redund`, `env_export`), `U:lib/hashtable.c` (`hexport_r`, `himport_r`).

```
single copy (CONFIG_ENV_REDUNDANT off), total CONFIG_ENV_SIZE bytes:
  0      u32  crc     = crc32(0, data, ENV_SIZE - 4)   -- standard CRC-32 (zlib/IEEE), stored in CPU byte order (LE on arm64/x86)
  4      data[ENV_SIZE-4]

redundant (CONFIG_ENV_REDUNDANT on), each copy CONFIG_ENV_SIZE bytes:
  0      u32  crc     = crc32(0, data, ENV_SIZE - 5)
  4      u8   flags
  5      data[ENV_SIZE-5]

data = "k1=v1\0k2=v2\0...kn=vn\0" "\0"  then zero bytes up to the end
```

- **CRC covers the whole data area including padding.**
  - VERIFIED: U-Boot's saved env in pflash has `stored crc = 0a2d78a9 = crc32(bytes[4:0x40000])`; data ends at offset 490; all following bytes are zero.
  - A host-generated blob (Python `zlib.crc32`) was accepted: "Loading Environment from Flash... OK", and its `bootcmd` ran (`exp3/t-b.txt`, `exp3/t-c.txt`).
  - `env export -c` blobs read back by my parser have `crc_ok=True` (`exp2`).
- **Export.**
  - `hexport_r` sorts by key (qsort `cmpkey`; VERIFIED, output is alphabetical), clears the whole buffer (`memset(res,0,size)`), and writes `key=value<sep>` with `sep = '\0'`.
  - **Backslashes are escaped as `\\` even in binary format.** VERIFIED: on disk `bs=x\\y` → `printenv` shows `bs=x\y` → re-saved as `bs=x\\y`. A lone `bt=p\q` reads as `pq`.
  - So a writer must escape `\` as `\\`, and a reader must unescape a `\` followed by a char.
- **Import** (`himport_r`) is lenient:
  - It skips leading blanks.
  - A `#...` entry is a comment.
  - `name` or `name=` (empty value) means delete.
  - It stops at the first empty string (`\0\0`) or at the end of the buffer.
  - An empty key is an error.
  - Writers should emit only `key=value` with a non-empty value and no `=` in the key.
- If the CRC is bad, U-Boot prints `*** Warning - bad CRC, using default environment` and uses the compiled-in default (VERIFIED with a blank pflash).

### Choosing between two redundant copies (`U:env/common.c env_check_redund`)

- Only one CRC is valid: use that copy.
- Neither is valid: use the default env. With `ENV_REDUNDANT_UPGRADE`, U-Boot first tries copy 1 as a *single-format* env.
- Both are valid: compare `flags` as a serial number.
  - `(255, 0)`: copy 2 wins. `(0, 255)`: copy 1 wins.
  - Otherwise the larger value wins; equal values pick copy 1.
- On save, `env_export` sets `flags = ++env_flags` (the serial of the loaded copy plus one) and writes **the other copy**.
  - FAT: `env_fat_save` writes `ENV_FAT_FILE_REDUND` when the current copy is copy 1, otherwise `ENV_FAT_FILE`, then flips `gd->env_valid`.
- **NOR flash exception** (`U:env/flash.c`): it uses boolean flags `ENV_REDUND_ACTIVE=1` / `ENV_REDUND_OBSOLETE=0` (`U:include/env.h`). Block devices and FAT use the incrementing serial.
- **libubootenv** (https://github.com/sbabic/libubootenv, master `b742439`, 2026-11-20, latest tag v0.3.8; `src/uboot_env.c`, `src/common.c`) does the same:
  - `DEVICE_FILE`, NAND and UBI use `FLAGS_INCREMENTAL` (`flags++`, with the 0xFF/0x00 wrap rule); NOR uses `FLAGS_BOOLEAN`.
  - It writes the *non-current* copy, `fsync`s, then flips.
  - It may also append a `.flags=` variable (access/type attributes) when any variable has attributes.
  - `U:tools/env/fw_env.c` (`fw_setenv`) does the same: `enum flag_scheme` with `FLAG_INCREMENTAL` (`(*flags)++`) or `FLAG_BOOLEAN` (`ENV_REDUND_ACTIVE`, then marks the old copy `ENV_REDUND_OBSOLETE`), chosen per device type (around lines 1150-1215 and 1475-1495).

### Where the env can live and how that is configured (`U:env/Kconfig`, `U:env/env.c`)

- Location priority when several are enabled (`env_locations[]`): EEPROM, EXT4, **FAT**, **FLASH**, **MMC**, SCSI, NAND, NVRAM, REMOTE, SPI_FLASH, MTD, UBI, NOWHERE.
- **`ENV_IS_IN_FAT`:**
  - `ENV_FAT_INTERFACE` (e.g. `"mmc"`, `"virtio"`), `ENV_FAT_DEVICE_AND_PART`, `ENV_FAT_FILE` (default `uboot.env`) and `ENV_FAT_FILE_REDUND` (default `uboot-redund.env`).
  - The part string can be `"D:P"`, `"D:0"`, `"D"`, `"D:auto"` (first bootable partition, else the first valid one), or `":auto"` for mmc (meaning the boot device).
  - **Defaults:** `y if ARCH_SUNXI && MMC`, with `":auto"` and `ENV_SIZE=0x10000` on sunxi.
  - The file is read with `file_fat_read(..., CONFIG_ENV_SIZE)` and written as exactly `sizeof(env_t)` = `ENV_SIZE` bytes.
- **`ENV_IS_IN_MMC`** (`U:env/mmc.c mmc_offset()`). The offset is resolved in this order:
  1. `ENV_MMC_SW_PARTITION`, or DT `/config/u-boot,mmc-env-partition` (GPT partition **name**; env at the *end* of that partition);
  2. the **first GPT partition with type GUID `3de21764-95bd-54bd-a5c3-4abe786f38a8`** ("U-Boot ENV", `U:include/part_efi.h`) when `PARTITION_TYPE_GUID` is on. A second such partition holds the redundant copy;
  3. DT `/config/u-boot,mmc-env-offset` / `u-boot,mmc-env-offset-redundant`;
  4. Kconfig `ENV_OFFSET` / `ENV_OFFSET_REDUND` (bytes, sector-aligned; `ENV_OFFSET_RELATIVE_END` counts from the end).

  `ENV_MMC_USE_DT` makes only DT count. `ENV_MMC_EMMC_HW_PARTITION` selects an eMMC boot0/boot1 hardware partition.
  - MMC env cannot be tested on QEMU `virt` with Alpine's build (MMC off). A custom build with `sdhci-pci` + `sd-card` is a plausible route (UNCONFIRMED).
- `ENV_IS_IN_SCSI` exists (by `ENV_SCSI_PART_UUID`), as do EXT4, flash and SPI. **There is no "env on a virtio raw offset" backend.**
  - A script can still use raw blocks: `virtio read/write` plus `env import/export -c`.
- `ENV_IS_NOWHERE`: the env is never stored.

### Power safety of `uboot.env` on FAT written from Linux

- FAT has no atomic rename. A crash during rename, truncate or extend can leave a lost chain, a bad size or a missing file. **Do not use write-temp-then-rename.**
- Safe pattern:
  1. Preallocate the file(s) at image build time at exactly `ENV_SIZE`, contiguous.
  2. From Linux, `open(O_RDWR)` without `O_TRUNC`, `pwrite(fd, buf, ENV_SIZE, 0)`, `fsync`.
  - Linux vfat then rewrites only the file's data clusters plus the directory entry (mtime; mount `noatime` and consider `flush`).
  - The FAT and cluster chain are untouched because the size does not change.
  - A torn write leaves a bad CRC, which U-Boot detects.
- **With a single copy, a torn write means fallback to the default env.**
  - For our A/B state that means "unknown state". Make the default safe: boot the last-known-good slot.
  - Or use two copies (`ENV_REDUNDANT`, or two state files): write the *older* copy with `flags = newer.flags + 1` (mod 256), so one valid copy always survives.
- U-Boot side (`U:fs/fat/fat_write.c`):
  - `file_fat_write_at` on an existing file updates `size` and the date in the dir entry. The date is a fixed `2000-01-01 00:00` without a DM RTC.
  - `set_contents` overwrites the existing consecutive clusters in place and only touches the FAT if the size grows or shrinks.
  - `flush_dir` rewrites the whole **directory cluster** containing the entry.
  - So put the env/state files in their own directory (e.g. `/ENV/`) to shield `/A/`, `/B/` and `boot.scr` from a torn directory write.
  - Assumption: SD/eMMC sector writes are atomic per 512 B sector. That is typical but not guaranteed. UNCONFIRMED for the A7Z's card.
- Linux's own vfat in-place overwrite: VERIFIED in QEMU. Our test init rewrote `/ABSTATE` with `pwrite` + `fsync` + `umount`, and U-Boot read it on the next boot with a valid CRC.
- The exact write sets (QEMU `-trace virtio_blk_handle_write` plus a sector diff with `scripts/secdiff.py`) are in section 7: no FAT or FSInfo writes from either side.

### Rust writer checklist

- Accept the size in bytes (`ENV_SIZE`) and whether the format is redundant.
- Serialise sorted `key=value\0` entries, escaping `\` as `\\`. Reject `=` in keys, empty keys and empty values. Add the extra `\0`, then zero-pad.
- Compute the CRC-32 (IEEE; the `crc32fast` crate is already a qdboot dependency) over all of `data`, and store it little-endian.
- Redundant: read both copies, pick the current one with the rules above, write the *other* copy with `flags = cur.flags.wrapping_add(1)`, then `fsync`.
- Test vectors: `exp3/flash1.img` (first 0x40000 bytes, U-Boot-written, CRC `0a2d78a9`) and `exp2/disk-ab.img` (`/ABSTATE`, 0x1000 bytes, written by U-Boot's `env export -c` and by our init).

---

## 4. Selecting a slot

### Option A: env variables + `bootcmd`/`altbootcmd`

- Needs a custom build (`BOOTCOUNT_LIMIT`) and a writable env.
- `bootcmd` loads `/${slot}/Image`. `altbootcmd` flips `slot`, resets `bootcount`, saves, and boots.
- Linux must write the full env, keeping every default variable. This is where `uboot.env` and the writer come in.

### Option B: `boot.scr` (works with stock bootstd; VERIFIED)

- Standard boot's `script` bootmeth (`U:boot/bootmeth_script.c`) looks for `boot.scr.uimg` then `boot.scr` under the bootstd prefixes (`/`, `/boot/`) on each partition.
- It sets `devtype`, `devnum`, `distro_bootpart`, `prefix` (and `mmc_bootdev` for MMC), then runs `cmd_source_script`.
- With Alpine's default `bootcmd=bootflow scan -lb`, our `/boot.scr` on GPT partition 1 (ESP type GUID) ran: `** Booting bootflow 'virtio-blk#33.bootdev.part_1' with script`. It also runs with p1 typed as basic data (VERIFIED). Prefer that, to stop U-Boot writing `/ubootefi.var` (section 7).
- **Legacy script image format** (`U:include/image.h struct legacy_img_hdr`; payload as written by `U:tools/mkimage.c`, lines ~683-720):
  ```
  64-byte header, every field big-endian:
    0  ih_magic = 0x27051956
    4  ih_hcrc  = crc32 of the 64-byte header with ih_hcrc = 0
    8  ih_time  (unix time)
   12  ih_size  = payload length
   16  ih_load  = 0
   20  ih_ep    = 0
   24  ih_dcrc  = crc32(payload)
   28  ih_os    = 5 (IH_OS_LINUX)
   29  ih_arch  = 22 (IH_ARCH_ARM64; ARM=2, X86_64=24)
   30  ih_type  = 6 (IH_TYPE_SCRIPT)
   31  ih_comp  = 0 (none)
   32  ih_name[32] (NUL padded)
  payload: be32 script_len, be32 0 (end of length table), script text, zero pad to 4 bytes
  ```
  - VERIFIED: generated by `scripts/mkscr.py` (no mkimage) and accepted by `source` via bootstd.
- **`source` formats** (https://docs.u-boot.org/en/latest/usage/cmd/source.html): legacy image (needs `LEGACY_IMAGE_FORMAT`; cannot be signed) and FIT (`source addr#conf` / `addr:image`; can be signed with `FIT_SIGNATURE`). **Plain text without a header is not accepted.**
  - Workaround for plain text: `load ... ${addr} ab.txt; env import -t ${addr} ${filesize}` imports `k=v` lines, then `run` them (UNCONFIRMED in practice).
- **The scheme used in the experiment** (`scripts/boot.txt`; this exact `0x` version was rerun and VERIFIED, `exp2/t-ab-0x-trace.txt`). The "no slot left → reset" branch was *not* exercised:
  ```
  setenv ab_addr 0x48000000; setenv ab_size 0x1000
  setenv ab_part ${devtype} ${devnum}:${distro_bootpart}
  if load ${ab_part} ${ab_addr} /ABSTATE && env import -c ${ab_addr} ${ab_size} BOOT_ORDER BOOT_A_LEFT BOOT_B_LEFT; then
    echo "AB: state loaded ..."
  else
    setenv BOOT_ORDER "A B"; setenv BOOT_A_LEFT 3; setenv BOOT_B_LEFT 3
  fi
  setenv ab_slot
  for s in ${BOOT_ORDER}; do
    if test -z "${ab_slot}"; then
      if test "${s}" = "A" && test 0x${BOOT_A_LEFT} -gt 0; then setexpr BOOT_A_LEFT ${BOOT_A_LEFT} - 1; setenv ab_slot A; fi
      if test "${s}" = "B" && test 0x${BOOT_B_LEFT} -gt 0; then setexpr BOOT_B_LEFT ${BOOT_B_LEFT} - 1; setenv ab_slot B; fi
    fi
  done
  if test -z "${ab_slot}"; then   # every slot exhausted: RAUC resets tries and reboots
    setenv BOOT_A_LEFT 3; setenv BOOT_B_LEFT 3
    env export -c -s ${ab_size} ${ab_addr} BOOT_ORDER BOOT_A_LEFT BOOT_B_LEFT
    fatwrite ${ab_part} ${ab_addr} /ABSTATE ${ab_size}; reset
  fi
  env export -c -s ${ab_size} ${ab_addr} BOOT_ORDER BOOT_A_LEFT BOOT_B_LEFT
  fatwrite ${ab_part} ${ab_addr} /ABSTATE ${ab_size}
  load ${ab_part} ${kernel_addr_r} /${ab_slot}/IMAGE
  load ${ab_part} ${ramdisk_addr_r} /${ab_slot}/INITRD
  setenv bootargs "console=ttyAMA0 qd.slot=${ab_slot} panic=1"
  booti ${kernel_addr_r} ${ramdisk_addr_r}:${filesize} ${fdtcontroladdr}
  reset
  ```
  - Properties:
    - No compiled-in feature beyond stock bootstd.
    - The state is a 4 KiB U-Boot-format blob our Rust code also writes.
    - U-Boot's own env is never touched, so `saveenv` and the flash env are irrelevant.
  - Notes:
    - `env import -c` requires the blob size to equal `ab_size` (the CRC covers `size-4` bytes).
    - The blob header follows the build's `CONFIG_ENV_REDUNDANT` (Kconfig help: it "changes the binary environment structure handling which is used by env import/export commands"). On Alpine's build it is 4 bytes. With the custom fragment above (`ENV_REDUNDANT=y`) it becomes 5 bytes (CRC + flag), and the Rust writer must match.
    - Listing variable names makes import and export selective.
    - `fatwrite` of the same size is in place (section 3).
  - The same state could sit in a raw GPT partition (type `3de21764-…`) via `virtio read/write` / `mmc read/write`. That avoids FAT entirely, and two such partitions give redundancy. I did not test the script side of that variant.
  - Security: legacy `boot.scr` cannot be signed. If verified boot matters later, the slot logic moves into the U-Boot env/defconfig or a signed FIT script.

### Option C: `extlinux.conf` with labels

- The extlinux bootmeth (`U:boot/bootmeth_extlinux.c`) runs `/extlinux/extlinux.conf` and boots the `default` label (or menu with timeout).
- Slot switching would mean rewriting `extlinux.conf` from Linux, which is a text file on FAT with variable size and therefore not power-safe. Fallback needs `altbootcmd` pointing at another conf: a733-bootchain uses `extlinux/extlinux-fallback.conf`.
- No built-in tries counter. `sysboot` is not in Alpine's build (only the bootmeth).

### Option D: standard boot's own A/B support

- `BOOTMETH_RAUC` (`U:boot/bootmeth_rauc.c`, PHYTEC 2025; Kconfig in `U:boot/Kconfig`):
  - Reads `BOOT_ORDER` and `BOOT_<x>_LEFT` from the env (defaults `BOOTMETH_RAUC_BOOT_ORDER="A B"`, `BOOTMETH_RAUC_DEFAULT_TRIES=3`), decrements, and runs `env_save()`.
  - Sets `raucargs=rauc.slot=<x>`, `distro_bootpart`, `distro_rootpart`.
  - Then runs that slot's own `boot.scr` from its **own boot partition** (`BOOTMETH_RAUC_PARTITIONS="1,2 3,4"` = boot,root pairs).
  - With `RESET_ALL_ZERO_TRIES`, it resets all tries and reboots when none is left.
  - **It only works on whole MMC devices** (`desc->uclass_id != UCLASS_MMC` → `-EINVAL`), so not on QEMU virtio. Its layout (separate boot partitions per slot) differs from our `/A`, `/B` in one FAT.
- Android A/B (`ANDROID_AB`, `U:boot/android_ab.c`, `bootmeth_android.c`): the `misc` partition bootloader-control struct. Heavyweight; not compiled in Alpine.
- VBE A/B/recovery (`U:boot/vbe_abrec*.c`): firmware-focused (VPL/SPL). Not explored.

### RAUC's U-Boot reference scheme

- Sources: `contrib/uboot.sh` @ `5a09bec0`, https://github.com/rauc/rauc/blob/master/contrib/uboot.sh, and https://rauc.readthedocs.io/en/latest/integration.html (U-Boot section).
- Env vars: `BOOT_ORDER="A B"` (space separated, first = primary) and `BOOT_A_LEFT=3`, `BOOT_B_LEFT=3`.
- The script initialises missing vars, then for each slot in `BOOT_ORDER` takes the first one with `0x${BOOT_x_LEFT} -gt 0`.
- It decrements that counter (`setexpr`), sets `bootargs ... rauc.slot=X`, and runs `saveenv`. If no slot is left it resets every counter to 3, runs `saveenv`, then `reset`.
- Linux side, via `fw_setenv`/libubootenv and `/etc/fw_env.config` (e.g. `/dev/mmcblk0p2 0x0000 0x4000` + `/dev/mmcblk0p2 0x4000 0x4000`), in `src/bootchooser.c` (`r_uboot_set_state` / `r_uboot_set_primary`):
  - **mark-good** sets `BOOT_x_LEFT` back to the maximum;
  - **mark-bad** sets it to 0;
  - **mark-active** moves the slot to the front of `BOOT_ORDER` and refills its tries.
  - The exact variable writes are UNCONFIRMED beyond these function names; I did not read their bodies.
- RAUC recommends a redundant env outside the bootloader partition, with `ENV_OFFSET_REDUND = ENV_OFFSET + ENV_SIZE` in their eMMC example.

---

## 5. Watchdog

### QEMU devices (`qemu-system-* -device help`, QEMU 11.1.3, VERIFIED)

| Machine | Devices |
|---|---|
| aarch64 | `i6300esb` (PCI), `sbsa-gwdt` (System) |
| x86_64 | `i6300esb` (PCI), `ib700` (ISA) |

- **`-M virt -device sbsa-gwdt` works in QEMU 11.1.3** and adds a DT node (`exp3/virt-sbsa.dtb`; MMIO at 0xf000000/0xf001000 per `info mtree`):
  ```
  watchdog@f001000 { compatible = "arm,sbsa-gwdt"; reg = <0 0xf001000 0 0x1000  0 0xf000000 0 0x1000>;
                     interrupts = <0 10 4>; timeout-sec = <30>; }
  ```
  - QEMU docs: "The SBSA Generic Watchdog Timer (GWDT) can be added to the virt machine using `-device sbsa-gwdt`"; with `wdat=on` it is described by ACPI WDAT instead (https://www.qemu.org/docs/master/system/arm/virt.html).
  - Patch series: https://patchew.org/QEMU/20260702145856.1539572-1-imammedo@redhat.com/ (v4, July 2026).
  - Exact first QEMU release: UNCONFIRMED (present in 11.1.3).
- `sbsa-ref` has a GWDT built in.
- q35's ICH9 LPC contains the TCO watchdog, which Linux `iTCO_wdt` drives (UNCONFIRMED in QEMU; not run).
- QEMU action on expiry: `-action watchdog=reset|shutdown|poweroff|inject-nmi|pause|debug|none` (default `reset`).

### Alpine kernels

Sources:
- https://gitlab.alpinelinux.org/alpine/aports/-/raw/master/main/linux-lts/virt.x86_64.config
- `.../virt.aarch64.config`
- `.../lts.aarch64.config`
- the packaged `boot/config-7.3.7-1-virt` in `linux-virt-7.3.7-r1` (aarch64) and `boot/config-7.3.7-1-lts` in `linux-lts-7.3.7-r1`, both from `dl-cdn.alpinelinux.org/alpine/edge/main/aarch64/`

| Kernel | Watchdog support |
|---|---|
| `linux-virt` aarch64 | **`# CONFIG_WATCHDOG is not set`**: no watchdog at all |
| `linux-virt` x86_64 | `WATCHDOG=y`, `WATCHDOG_CORE=y`, `WATCHDOG_SYSFS=y`, `I6300ESB_WDT=m` (`i6300esb.ko`), `ITCO_WDT=m` (`iTCO_wdt.ko`), `XEN_WDT=m`. No `IB700_WDT`, no softdog |
| `linux-lts` aarch64 (`linux-lts-7.3.7-r1`, VERIFIED from the package) | `sbsa_gwdt.ko`, `i6300esb.ko`, `softdog.ko`, `SUNXI_WATCHDOG=m`; `CONFIG_WATCHDOG_HANDLE_BOOT_ENABLED=y`, `WATCHDOG_OPEN_TIMEOUT=0`, `WATCHDOG_NOWAYOUT` not set, no pretimeout governors |

### U-Boot

- `U:drivers/watchdog/` has `sbsa_gwdt.c` (`compatible "arm,sbsa-gwdt"`, single-stage: `WOR = timeout/2`, reset at WS1), `sunxi_wdt.c`, `gpio_wdt.c`, `arm_smc_wdt.c` and others. **There is no i6300esb, iTCO or ib700 driver**, so U-Boot cannot arm a watchdog on QEMU x86 with upstream drivers.
- Framework (`U:drivers/watchdog/wdt-uclass.c`):
  - `WDT` selects `CYCLIC`.
  - `WATCHDOG_AUTOSTART` (default y except sunxi, stm32mp, snapdragon) starts it at probe and services it every `hw_margin_ms/4` (default 1 s) via the cyclic framework.
  - DT `timeout-sec` overrides `WATCHDOG_TIMEOUT_MSECS`. `u-boot,noautostart` / `u-boot,autostart` override per device.
  - U-Boot defines `wdt_stop_all()` (`wdt-uclass.c` l.175), but `U:boot/bootm.c` and `U:arch/arm/lib/bootm.c` do not call it. So a watchdog started by U-Boot most likely keeps running into Linux (SOURCE, partial: I did not trace every caller). Linux then pets it itself with `WATCHDOG_HANDLE_BOOT_ENABLED=y` until userspace opens the device.
  - The "keeps running" behaviour is UNCONFIRMED by experiment, since Alpine's build has no WDT.
- So on QEMU `virt` with a custom build (`WDT`, `WDT_SBSA`, `WATCHDOG_AUTOSTART`), U-Boot can arm the SBSA watchdog before Linux. This covers a kernel that hangs before userspace.
- With stock Alpine U-Boot, only Linux arms it. A kernel hang before our daemon starts is then not covered, unless the kernel is built with the driver built in and `WATCHDOG_HANDLE_BOOT_ENABLED`; even then it only applies once the driver probes.

### Linux `/dev/watchdog` semantics

Source: https://docs.kernel.org/watchdog/watchdog-api.html.

- **Keepalive:** any `write()` to `/dev/watchdog`, or `ioctl(WDIOC_KEEPALIVE)` (argument ignored).
- **Timeout:** `WDIOC_SETTIMEOUT` / `WDIOC_GETTIMEOUT` in seconds. The driver writes back the timeout it actually applied.
- **Magic close:** if the driver advertises `WDIOF_MAGICCLOSE`, writing `'V'` just before `close()` disarms it.
  - Closing without `'V'`, or the daemon dying, leaves it armed, so the system resets unless the device is reopened in time. This is the desired behaviour for our supervisor.
- **nowayout:** `CONFIG_WATCHDOG_NOWAYOUT=y`, or the per-driver `nowayout=1` module parameter: once started it can never be stopped (magic close and `WDIOS_DISABLECARD` are ignored).
- **Pretimeout:** `WDIOC_SETPRETIMEOUT` sets a warning N seconds *before* expiry (0 disables). It needs driver support plus a pretimeout governor (none in Alpine lts). `WDIOC_GETTIMELEFT` works only on some drivers.
- `WDIOC_SETOPTIONS` takes `WDIOS_ENABLECARD` / `WDIOS_DISABLECARD`; disable only works without nowayout.
- `WDIOC_GETSUPPORT` returns `identity` and `options`. Observed values:
  - sbsa: `'SBSA Generic Watchdog'`, `options=0x81a0` = KEEPALIVEPING 0x8000 | MAGICCLOSE 0x0100 | SETTIMEOUT 0x0080 | CARDRESET 0x0020 (`linux/watchdog.h`). No PRETIMEOUT;
  - i6300esb: `'i6300ESB timer'`, `0x8180`.
- Kernel-side defaults: `WATCHDOG_HANDLE_BOOT_ENABLED` makes the kernel pet a watchdog that was already running at boot (e.g. started by U-Boot) until userspace opens it. `watchdog.open_timeout=` (default 0 = forever) bounds that wait. Docs: https://docs.kernel.org/watchdog/watchdog-kernel-api.html (UNCONFIRMED wording; not fetched).

### Experiment (VERIFIED; `exp4/t-sbsa-gwdt.txt`, `exp4/t-i6300esb.txt`)

- Setup: QEMU direct kernel boot of `linux-lts` 7.3.7 with our init, which:
  1. loads `sbsa_gwdt.ko` / `i6300esb.ko`;
  2. opens `/dev/watchdog` and runs `WDIOC_SETTIMEOUT 5`;
  3. pets 3× at 2 s intervals;
  4. stops petting with the fd still open.
- Result, the same for both devices:
  ```
  sbsa-gwdt f001000.watchdog: Initialized with 30s timeout @ 1000000000 Hz, action=0.
  INIT: watchdog 'SBSA Generic Watchdog' timeout=5 options=0x81a0
  INIT: pet 0 (timeleft ioctl: 4 s) ... pet 2 ...
  INIT: stopped petting (fd kept open, no magic close); expecting reset
  QMP: t=11.4s WATCHDOG {"action": "reset"}  t=11.6s RESET {"guest": true, "reason": "guest-reset"}
  ```
  - i6300esb: `i6300ESB timer 0000:00:02.0: initialized. heartbeat=30 sec (nowayout=0)`, then `WATCHDOG {"action":"reset"}` at t=11.6 s.

---

## 6. The A733 side

Research by a sub-agent; I spot-checked two claims (marked ✔).

- **U-Boot tree:**
  - Radxa's A7A/A7Z use Allwinner **BSP U-Boot 2018.07**: `radxa/u-boot` branch `cubie-aiot-v1.4.6` @ `4c7078cf`, packaged as `radxa-pkg/u-boot-aw2501` tag `2018.07-17`.
  - Defconfigs: `radxa-cubie-a7a_defconfig` and `radxa-cubie-a7z_defconfig` (`CONFIG_MACH_SUN60IW2`).
  - Boot flow: boot0 → `boot_package.fex` (u-boot + BL31 + SCP), with boot0 at sector 256 and `boot_package` at sector 24576 on SD. No OP-TEE.
  - A mainline-based tree also exists: branch `u-boot-dlan17` @ `7358ae9f`, packaged as `radxa-pkg/u-boot-dlan17` `2026.04-6`. Its package builds only `radxa-cubie-a5e` / `radxa-cubie-a7s`; there is no A7Z defconfig. Its flow is SPL + closed `ddr.bin` → BL31 → U-Boot, as `u-boot-sunxi-with-spl.bin` at sector 256.
  - **Upstream U-Boot:** no `MACH_SUN60I_A733` as of `next` / `v2027.01-rc3`. The A733 series (Yixun Lan, v3 Jan 2026, https://lists.denx.de/pipermail/u-boot/2026-January/607457.html) is not merged.
- **Environment:**
  - BSP: `ENV_IS_IN_SUNXI_FLASH` (an `env` partition).
  - ✔ `configs/radxa-cubie-a7z_defconfig` has `CONFIG_DISTRO_DEFAULTS=y`, `CONFIG_SUNXI_WDT_V2=y`, `CONFIG_ANDROID_AB=y`.
  - ✔ `env/sunxi_flash.c` (around lines 356-359): `#ifdef CONFIG_DISTRO_DEFAULTS set_default_env(NULL); return 0; #endif`, so **the saved env is never loaded on A7Z BSP builds**.
  - Mainline-based tree: `ENV_IS_IN_FAT` on `":auto"`, size 0x10000 (0xF0000 offset for SPI boot), no redundancy.
- **Bootcount:**
  - Off in both Radxa trees. BSP has an unused `SUNXI_SWITCH_SYSTEM` (env A/B) option.
  - `DockSeed/a733-bootchain` @ `797a561` (unofficial, A7S, written with AI agents) patches `BOOTCOUNT_LIMIT` + `BOOTCOUNT_GENERIC` at `SYS_BOOTCOUNT_ADDR=0x0709011C` (RTC GP_DATA_REG7: survives warm reset but not power loss), with `SINGLEWORD`, `BOOTLIMIT=3`, and `altbootcmd` → `extlinux/extlinux-fallback.conf`.
- **Watchdog:**
  - BSP uses `SUNXI_WDT_V2` only for reset; it is not started (unconfirmed).
  - Mainline-based: `WATCHDOG_AUTOSTART` defaults n on sunxi, so it is not started.
  - a733-bootchain enables `WDT_SUNXI` + `WATCHDOG_AUTOSTART` (16 s) on WDT_CPUS @ 0x07021000 and leaves it running into Linux.
  - Linux: `sunxi_wdt` with `allwinner,sun55i-a523-wdt`; commit `aab55360fa11` ("preserve boot-enabled watchdog") is in v7.3+. Mainline Linux has no A733 DT (as of v7.4-rc5).
- **Kernel handoff:** distro boot (`distro_bootcmd`, `extlinux.conf` or `boot.scr`); Radxa OS uses `/boot/extlinux/extlinux.conf`. The BSP also has Android boot-image support.
- **What carries over:**
  - A `boot.scr` + state-file scheme should carry over to the mainline-based Radxa tree, which has bootstd/distro boot and `ENV_IS_IN_FAT`.
  - For the 2018.07 BSP (the only tree with an A7Z defconfig) this is UNCONFIRMED. It predates bootstd, `FAT_WRITE` is not set explicitly, and `env import -c` with a variable list is unchecked there.
  - Native `bootcount`/`altbootcmd` needs our own build either way.
  - The RTC-GPR bootcount (a733-bootchain) is attractive on hardware, because no storage write happens per boot. It does not exist on QEMU, so the env/file-based counter stays the portable choice.

---

## 7. QEMU specifics for testing

### Persistent env / state per option

| Where | How to persist across QEMU runs |
|---|---|
| Alpine `qemu_arm64` U-Boot env (flash) | `-drive if=pflash,format=raw,index=1,file=envflash.img` (a 64 MiB file). VERIFIED: `saveenv` erases and writes the file; a host-written blob in its first 0x40000 bytes is loaded. |
| FAT file (`uboot.env` via custom `ENV_IS_IN_FAT`, or our `/ABSTATE`) | Lives in the disk image (`-drive if=virtio,format=raw,file=disk.img`). Persists naturally. VERIFIED for `/ABSTATE` across two QEMU processes. |
| Raw region / U-Boot ENV GPT partition | Same disk image. |
| `BOOTCOUNT_GENERIC` / RAM | Survives `system_reset` within one QEMU process only (UNCONFIRMED). |

- Avoid `snapshot=on` on the disk, or the writes vanish at exit.

### Scripting from the host

- `scripts/ub.py` drives `-nographic` serial over stdio:
  - waits for `Hit any key to stop autoboot`, sends Enter, and runs commands at the `=> ` prompt;
  - `#SEND` sends text without waiting for a prompt (needed for `booti`);
  - `#WAIT <regex>` waits for console output;
  - `#EXIT` waits for QEMU to exit.
- For an interactive or multi-client harness, put the console on a socket: `-serial unix:/path/sock,server=on,wait=off` or `-chardev socket,id=s0,path=...,server=on,wait=off -serial chardev:s0`. Then connect from Rust/Python and expect on bytes.
- **Detecting the booted slot:** put it on the kernel command line (`qd.slot=A`) and have init print it ("INIT: BOOTED SLOT=B"). Also print U-Boot's decision ("AB: booting slot B"). Both are greppable.
- **Counting reboots from outside:**
  - QMP: `-qmp unix:/path/qmp.sock,server=on,wait=off`, connect, send `{"execute":"qmp_capabilities"}`, then read events.
    - Every guest reboot is `RESET {"guest": true, "reason": "guest-reset"}`.
    - Poweroff is `SHUTDOWN {"guest": true, "reason": "guest-shutdown"}`.
    - Watchdog expiry adds `WATCHDOG {"action": "reset"}` before the RESET.
  - Alternatively count `U-Boot 2026.10` banners on the console.
- **`-no-reboot`:**
  - It turns the first guest reset into QEMU exiting (QMP: `SHUTDOWN {"reason": "guest-reset"}`; exit status 0). VERIFIED.
  - So **do not use it for an in-process reboot-and-fallback test**: run without it and let QEMU loop, or use `-action reboot=shutdown` (equivalent).
  - It is handy for a "one boot per QEMU process" style of test, where the harness restarts QEMU and the state persists on disk.
  - Use `-action watchdog=pause|none` or `-action panic=exit-failure` to turn hangs into observable outcomes.

### Transcript: A/B fallback with stock Alpine U-Boot (`exp2/t-ab-run1.txt`, `exp2/t-ab-run2.txt`)

Setup:
- Disk: 256 MiB GPT.
  - p1 "boot": FAT32, ESP type, holding `/BOOT.SCR`, `/ABSTATE` (4 KiB), `/A/IMAGE`, `/A/INITRD` (init mode "bad": reboots without confirming), `/B/IMAGE`, `/B/INITRD` (mode "good": mounts vda1 vfat and rewrites `/ABSTATE` in place).
  - p2: 4 KiB, type U-Boot ENV GUID, unused here.
  - p3: "data".
- Command:
  ```
  qemu-system-aarch64 -M virt -cpu max,pauth-impdef=on -smp 2 -m 1024 -nographic \
    -bios u-boot-qemu-2026.10-r2/qemu_arm64/u-boot.bin -drive if=virtio,format=raw,file=disk-ab.img \
    -qmp unix:qmp.sock,server=on,wait=off
  ```

```
=== run 1
** Booting bootflow 'virtio-blk#33.bootdev.part_1' with script
AB: state loaded: ORDER=A B A_LEFT=3 B_LEFT=3
AB: booting slot A (now A_LEFT=2 B_LEFT=3)
INIT: BOOTED SLOT=A MODE=bad
INIT: slot A is bad, rebooting without confirm
AB: state loaded: ORDER=A B A_LEFT=2 B_LEFT=3
AB: booting slot A (now A_LEFT=1 B_LEFT=3)
INIT: slot A is bad, rebooting without confirm
AB: state loaded: ORDER=A B A_LEFT=1 B_LEFT=3
AB: booting slot A (now A_LEFT=0 B_LEFT=3)
INIT: slot A is bad, rebooting without confirm
AB: state loaded: ORDER=A B A_LEFT=0 B_LEFT=3
AB: booting slot B (now A_LEFT=0 B_LEFT=2)
INIT: BOOTED SLOT=B MODE=good
INIT: ABSTATE crc stored=65ae2508 computed=65ae2508 vars: [BOOT_A_LEFT=0] [BOOT_B_LEFT=2] [BOOT_ORDER=A B]
INIT: CONFIRMED slot B (crc 33fa68e7), powering off
[qemu exit status: 0]
  t=4.2s RESET {"guest": true, "reason": "guest-reset"}
  t=8.4s RESET {"guest": true, "reason": "guest-reset"}
  t=12.6s RESET {"guest": true, "reason": "guest-reset"}
  t=17.0s SHUTDOWN {"guest": true, "reason": "guest-shutdown"}
=== run 2 (new QEMU process, same disk)
AB: state loaded: ORDER=B A A_LEFT=3 B_LEFT=3
AB: booting slot B (now A_LEFT=3 B_LEFT=2)
INIT: BOOTED SLOT=B MODE=good
INIT: CONFIRMED slot B (crc 33fa68e7), powering off
  t=4.2s SHUTDOWN {"guest": true, "reason": "guest-shutdown"}
=== -no-reboot (fresh disk)
AB: booting slot A (now A_LEFT=2 B_LEFT=3)
INIT: slot A is bad, rebooting without confirm
[    1.446789] reboot: Restarting system
[qemu exit status: 0]
  t=4.1s SHUTDOWN {"guest": true, "reason": "guest-reset"}
```

- The confirm in this test init sets both counters to 3 and puts the booted slot first. A real mark-good should only refill the booted slot.
- A boot cycle (U-Boot + Linux to init) takes about 4 s under TCG on this host.

### Transcript: block writes per boot (`exp2/t-ab-0x-trace.txt`, `exp2/t-ab-basicdata.txt`)

Setup:
- QEMU `-trace virtio_blk_handle_write`.
- Partition 1 starts at LBA 2048: FAT32, 32 reserved sectors, FAT size 2017 sectors ×2, 1 sector/cluster, root dir cluster 2 = LBA 6114. `/ABSTATE` is at LBA 159547-159554.

With p1 typed as an **ESP** (`C12A7328-…`), first boot only, before `boot.scr` runs:

```
sector 159559 n1, 3274 n6, 5291 n6, 6114 n1, 159559 n1, 6114 n1, 159559 n1, 6114 n1
=> FAT copies 0/1 and the root dir change: U-Boot created /UBOOTEFI.VAR (352 bytes, the EFI variable file store) on the ESP
```

Every boot, from `boot.scr`'s `fatwrite` of the existing 4 KiB `/ABSTATE`:

```
sector 159547 nsectors 8      (file data, in place)
sector 6114   nsectors 1      (root directory cluster: dir entry size/date)
```

Linux confirm (`mount` vfat, `pread`, `pwrite` 4 KiB at 0, `fsync`, `umount`):

```
sector 2048   nsectors 1      (FAT32 boot sector: dirty flag set at mount)
sector 159547 nsectors 8
sector 6114   nsectors 1
sector 2048   nsectors 1      (dirty flag cleared at umount; byte 0x41 is 0 again afterwards)
```

- Net sector diff (`scripts/secdiff.py`) with p1 retyped to basic data (`EBD0A0A2-…`) after the full run: only LBA 6114 (5 bytes: date/time) and LBA 159547 (CRC + 2 value bytes).
- **No FAT or FSInfo sector is ever written** by U-Boot or Linux in this scheme.
- A power cut mid-mount leaves the FAT dirty flag set. That is harmless to U-Boot (UNCONFIRMED whether U-Boot checks it; it does not appear to).

### Transcript: env format (`exp3/`)

```
=> setenv bs 'x\y'      -> printenv: bs=xy   (hush strips the backslash even in single quotes)
host blob with "bs=x\\y" "bt=p\q":  Loading Environment from Flash... OK ; printenv bs=x\y  bt=pq
after saveenv the flash holds: b'bs=x\\\\y\x00bt=pq\x00'   (i.e. bytes  b s = x \ \ y NUL)
saveenv on blank flash: crc (LE) 0a2d78a9 == crc32(data[4:0x40000]); data ends at 490; rest zero
```

---

## Open / unconfirmed items

- U-Boot build time and the exact custom `.config` (not built on purpose).
- Whether U-Boot leaves `sbsa-gwdt` running into Linux in QEMU: probably, since bootm does not call `wdt_stop_all`; not run.
- RAUC's exact variable writes for mark-good/bad/active (function names only).
- `booti` with `Image.gz` + `kernel_comp_addr_r`; `bootefi` with the zboot image.
- MMC env on QEMU (`sdhci-pci` + `sd-card` plus a custom build).
- Per-sector write atomicity of the A7Z's SD card. It matters for directory-cluster rewrites.
- Whether `fatwrite` (`FAT_WRITE`) and `setexpr` are enabled in Radxa's BSP A7Z build.
  - `configs/radxa-cubie-a7z_defconfig` (branch `cubie-aiot-v1.4.6`) sets neither explicitly, so they come from Kconfig defaults plus `DISTRO_DEFAULTS`.
  - `FAT_WRITE` was default-n in 2018-era U-Boot (from memory; not checked).
  - Assume we need our own build on the A7Z anyway.
- The first QEMU release containing `-device sbsa-gwdt` on `virt` with an FDT node.
