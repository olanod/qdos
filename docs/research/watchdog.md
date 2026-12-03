# What the watchdog does at each ending (2026-12-03)

Before the daemon gets a watchdog: what the timer does when its holder ends in each
way, measured in QEMU, and read in the kernel source for the drivers of the boards.
It decides who has to own the device and whether anyone has to disarm it.

## What was done

A test init (`watchdog/init.c`, C, static) booted as the only program of an initrd,
with the `i6300esb` module from the locked `linux-virt` 6.18.66 package for x86_64.
`watchdog/run.py` starts QEMU 11.1.3 (`-M q35 -device i6300esb -no-reboot`), asks its
monitor for the VM's status twice a second, and prints how the run ended. The mode
comes from the kernel command line (`exp=…`). Nothing in the tree was changed.

The drivers were read at v6.18: `watchdog_dev.c`, `watchdog_core.c`, `i6300esb.c`,
`sunxi_wdt.c`, `bcm2835_wdt.c`, `imx2_wdt.c`.

## Measured on i6300esb

The device was opened and its timeout set to 10 s in every mode.

| Mode | What the init does | Result |
|---|---|---|
| — | load the module with `finit_module` | no dependency; `/dev/watchdog` exists at once |
| — | ask the driver | identity `i6300ESB timer`; options: set timeout, keep-alive, magic close; default 30 s; 1 to 1024 s are granted, 2048 is refused |
| `nofeed` | never feeds | fires 10 to 11.5 s after the open |
| `feed` | feeds every 2 s for 24 s | does not fire |
| `close` | closes without the magic character | kernel: `watchdog: watchdog0: watchdog did not stop!`; fires 10 s later |
| `killed` | a child holds the device and feeds; it is killed at 5 s | same kernel line; fires at 15 to 16.5 s |
| `magic` | writes `V`, closes | stopped: nothing in 25 s |
| `reopen` | closes without the magic; 3 s later opens again, writes `V`, closes | stopped: nothing in 25 s |
| `panic` | feeds once at 2 s, then `sysrq-c` with `panic=0` | fires at 13.5 s: a dead kernel is reset |
| `halt` | closes without the magic, then halts the machine | does not fire in 30 s |
| `halt-disarm` | disarms as in `reopen`, then halts | does not fire in 30 s |

How the expiry looks from outside:

- With QEMU's default action (reset) and `-no-reboot`, QEMU exits with code 0, as it
  does for any reboot of the guest. Nothing tells the two apart.
- With `-action watchdog=pause`, the monitor's `info status` answers
  `VM status: paused (watchdog)`.
- Without `-no-reboot` the guest boots again, and the driver then reports the cause:
  `WDIOC_GETBOOTSTATUS` has `WDIOF_CARDRESET` set in the boot after an expiry, and
  not in a first boot.

## Read in the source

- **Closing** (`watchdog_release`): the timer is stopped only if `V` was the last
  thing written, or if the driver does not declare the magic close. Otherwise the
  core logs `watchdog did not stop!`, feeds once, and the timer runs on. All four
  drivers declare the magic close.
- **Halt, power-off and restart** (`watchdog_stop_on_reboot`): a driver that asks for
  it has its timer stopped by the kernel on all three. `i6300esb`, `sunxi_wdt` and
  `bcm2835_wdt` ask for it, which is the `halt` row above. So on these the watchdog
  does not turn a power-off into a reset, and it does not guard a restart that hangs
  in the kernel either.

| Driver | Board | Default | Range | Can be stopped | At shutdown |
|---|---|---|---|---|---|
| `i6300esb` | QEMU x86 | 30 s | 1 to 2046 s | yes | stopped by the kernel |
| `sunxi_wdt` (`allwinner,sun55i-a523-wdt`; the A733 is not checked) | Cubie A7Z | 16 s | 1 to 16 s | yes | stopped by the kernel |
| `bcm2835_wdt` | Pi Zero 2 W | 15 s | from 1 s; the hardware counts about 16 s and the core feeds for longer ones | yes | stopped by the kernel; the same driver is the board's power-off |
| `imx2_wdt` | Librem 5 | 60 s | 1 to 128 s | no: once started, the kernel feeds it while nobody has it open | set to 128 s, then left running |

## What follows for the daemon

- A timeout of 10 s is inside every driver's range.
- When the process holding the device is killed, the timer runs on. Whoever ends the
  machine after that has one timeout to do it in, or has to open the device again
  and stop it; opening it again works.
- The final sync has no bound, so a timer left running through it can reset the
  machine in the middle of a power-off.
- A hang leaves no log, but on drivers that record it the next boot can say that the
  watchdog ended the last one.
- Alpine's `linux-virt` for aarch64 has no watchdog support (uboot-ab.md, §5), so in
  QEMU only the x86 board can show any of this.

## Not done

- No real board was touched: the three board rows are from reading the source.
- Whether the A733 uses the A523's watchdog node.
- A watchdog started by U-Boot before the kernel (`watchdog.open_timeout=`).
