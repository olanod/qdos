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

Not seen: the login (nothing was typed), DP Alt Mode, Wi-Fi, power draw.
