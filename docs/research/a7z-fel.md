# The A7Z's ROM answers over USB (2026-12-03)

One read-only query, to learn whether this host can reach the Cubie A7Z's boot ROM
without a serial console, a kernel driver or an external tool. It can.

## What was done

The board was attached by USB and already in the ROM's USB mode ("FEL"): `lsusb`
listed `1f3a:efe8 Allwinner Technology sunxi SoC OTG connector in FEL/flashing mode`.
Its device node was readable and writable by every user.

`a7z-fel/fel_version.py` sends the ROM's version request (`AW_FEL_VERSION`, 0x001)
through the kernel's usbfs ioctls and prints the answer. The framing was taken from
the sunxi-tools source read the same day (`fel_lib.c`, `soc_info.h`), not from
memory: a 32-byte `AWUC` request before each transfer, a 13-byte `AWUS` response
after it, and an 8-byte status at the end. Nothing was written to the board's memory
and nothing was executed on it.

## The answer

```
node /dev/bus/usb/003/043 descriptors 50 bytes; bulk in 0x82 out 0x01
raw 415755534246455800031900010000000100440800e80e000000000000000000
signature b'AWUSBFEX' soc_id 0x1903 unknown_0a 0x1 protocol 1 bytes 0x44 0x08 scratchpad 0xee800
status ffff000000000000
```

- The SoC id is `0x1903`. sunxi-tools has no entry for it: its newest is the A523
  (`0x1890`). So `sunxi-fel` as published would treat the A733 as unknown.
- The ROM's USB device is USB 1.1 with 64-byte packets, and it enumerated at full
  speed (12 Mbit/s) behind this host's hub. A bootloader of about 1 MB is a second or
  two at that speed; a kernel and an initrd are not worth sending this way.

## What it does not show

- Reading or writing the board's memory, and running code on it, were not tried. For
  the A523 the tool needs the SoC's SRAM layout, the addresses the ROM's own buffers
  must be moved away from, and the register that starts 64-bit code; none of that is
  known here for the A733.
- Why the board was in this mode (no card, or the button) was not checked.
- The serial console was not used: this host has no USB serial driver loaded until it
  is rebooted.

## Why it matters

The ROM can be given a bootloader to run from RAM over this link. If that works on
the A733, a U-Boot under development is tried without writing a card, and a board
with a broken card or bootloader is recovered from the host. Whether to build that
into qdboot is a decision for track D, after the stock image has been booted.

# What is known of FEL on the A733 (read 2026-12-04)

From the sources of sunxi-tools (master, PR #223, PRs #257–259, deece's commit
f179dd2), xfel (master, `chips/a733.c`), Radxa's build tree and published notes, read
on 2026-12-04. The full notes, with every source, are kept outside git in
`target/research/a733-fel-research.md`. "Reported" means a third party's result,
not one seen here.

- **Tools.** sunxi-tools master has no A733 entry. Two unmerged layouts give one:
  PR #223, and f179dd2 (SPL at `0x47000`, swap `0x47000..0x48C00`, scratch
  `0x71000` or `0xEE800`, RVBAR `0x08001004`, watchdog `0x02050008 <- 0x16aa0001`).
  f179dd2 is reported working on an A7Z. xfel master reads and writes words through
  small stubs and reads the SID and eFuses, with no DRAM init, no reset and no
  64-bit jump. Allwinner's own tools are closed.
- **Protocol.** The same as the older chips: AWUC/AWUS framing, commands `0x001`
  version, `0x101` write, `0x102` exec (AArch32, returns with `bx lr`), `0x103` read.
  One change: the A733's ROM answers a read it refuses with an 8-byte status in place
  of the data (sunxi-tools PR #259). AArch64 is reached through RVBAR and RMR.
- **DRAM.** No open DRAM init exists for the A733, upstream or elsewhere. Every
  working path runs an Allwinner blob: vendor boot0 from a card, with a key on the
  UART to enter FEL with DRAM up, or Radxa's mainline-derived SPL, which calls
  `ddr.bin` and as shipped (296 KiB) fits neither FEL layout. So a U-Boot of our own
  loaded over FEL waits on DRAM, and DRAM waits on a blob.
- **What can write lasting state.** Only code we run: the eFuses (through the SID at
  `0x03006000..0x030063FF` and the switch at `0x07090204`) and the storage
  controllers. The four ROM commands write RAM only. Our scripts refuse those
  addresses; the first ones write nothing but the scratchpad.
- **Leaving FEL.** A stub that writes the watchdog, or a power cycle.

## The first code on the chip

`a7z-fel/fel_read32.py`: writes a 16-byte pattern to the scratchpad the ROM reports
(`0xEE800`) and reads it back, then runs xfel's 48-byte `payload_read32` there (decoded
in the script: cache and TLB maintenance, one load, one store, `bx lr`) for the chip id
(`0x03006200..0x0300620C`) and the word xfel and sunxi-tools read as the secure-boot
state (`0x030060A0`, zero meaning not fused; not confirmed for the A733). Every write
and the exec are asserted inside `0xEE800..0xEE840`, every read target inside that
fixed list.

Run 2026-12-04, after a udev rule gave group `users` the node
(`/etc/udev/rules.d/60-allwinner-fel.rules`: `1f3a:efe8`, mode 0660):

```
version: soc 0x00190300 scratchpad 0xee800
pattern written and read back: equal
0x03006200..0x0300620c: four words, not all zero (in target/research/a7z-fel-read32.log only)
0x030060a0 = 0x00000000  secure-boot word
version after: b'AWUSBFEX'
```

- The ROM takes writes and reads of its scratchpad, and runs code of ours there five
  times in a row, each returning to FEL with the ROM still answering.
- The secure-boot word reads 0: not secure-fused, if this word means on the A733 what
  it means on the chips before it (not confirmed). Unsigned code and the RMR jump are
  then open to us.
- The chip id is this board's serial number, so it is kept out of git.
- A mistake of ours on the way: the first runs copied the reply buffer before the
  transfer filled it, saw zeros, and stopped mid-command. The ROM then stays a phase
  behind (it gave a status where data was due, once with state `0x01`) until a whole
  request is run through again; two version requests brought it back. No power cycle
  was needed. A client must finish or drain every command it starts.

## Leaving FEL without the button

`a7z-fel/fel_reset.py` runs xfel's 44-byte `payload_write32` in the scratchpad, only
for the words its table allows. `now` writes `0x16aa0001` to `0x02050008`, the value
and address sunxi-tools uses for the A523 and, in PR #223, for the A733. Radxa's U-Boot
for the A733 names that register `srst`, a software reset, in a watchdog block at
`0x02050000` (`ctl` +0x10, `cfg` +0x14, `mode` +0x18). The script then watches the
USB bus. Four runs on 2026-12-04, each after a scratchpad round trip:

| Run | Exec status | Device gone | FEL device back |
|---|---|---|---|
| 1 | answered | 0.25 s | 1.76 s, new device number |
| 2 | answered | 0.25 s | 1.76 s |
| 3 | answered | 0.25 s | 1.82 s |
| 4 | answered | 0.05 s | 1.81 s |

- The ROM answers the exec before the reset, then the board resets and is
  back in FEL in under 2 s. The ROM found nothing to boot (the board's boot media
  were not looked at), so a reset brings it back to us.
- After each reset the new device took the udev rule's group, and the scratchpad
  round trip held.
- So the host can reset the board from FEL, and any code it loads can be followed by
  a reset with no one at the board. A board that boots something from a card would
  leave FEL on reset instead; this one did not.

- The watchdog proper is not understood yet. `long` writes `cfg` (reset the whole
  system), `mode` with interval `0xb` (16 s in Linux's table for the older chips) and
  a restart; the board reset 0.66 s after the first write, not 16 s. The interval's
  encoding or the counter's clock differs here. Writing `mode` alone with interval
  `0xb` at `0x02050008`, before `srst` was known, reset at once as `now` does.

## 64-bit code, seen without a console

SRAM A2 keeps its contents across that reset: 16 bytes written at `0x60000` read back
unchanged after it (and before they were written they held leftovers, not zeros, so
the ROM does not clear it).

`a7z-fel/fel_aarch64.py` uses that as its witness. It clears 16 bytes at `0x60000` and
writes an AArch64 program of eight instructions at `0x60100`: store `0xc0dea640` at
`0x60000`, `dsb sy`, then write `srst`. Then it runs sunxi-tools' RMR thunk in the
scratchpad: RVBAR (`0x08001004`) takes `0x60100`, and RMR the AArch64 and
reset-request bits. Every word was disassembled with `llvm-mc` before the first run.

| Run | Exec status | Gone | Back in FEL | `0x60000` after |
|---|---|---|---|---|
| 1 | answered | 0.25 s | 1.76 s | `0xc0dea640` |
| 2 | answered | 0.20 s | 1.76 s | `0xc0dea640` |
| 3 | answered | 0.10 s | 1.66 s | `0xc0dea640` |
| control: same program written, a plain `srst`, no RMR | answered | 0.05 s | 1.87 s | `0x00000000` |

- Our AArch64 code runs on the A733, entered through RVBAR and RMR from FEL, and can
  reset the board back into FEL. The control shows the marker comes from the
  program, not from the reset.
- With no console, a value left in SRAM is enough to see what such code did.
- The RVBAR address of PR #223 holds on this board.

## The console, from FEL (2026-12-05)

With the console on the header (`research/a7z-stock.md`), `a7z-fel/fel_uart.py` sets
UART0 up word by word through the read and write stubs, as Radxa's U-Boot SPL does
for its console, and sends one line. The A733 entry of sunxi-tools PR #258 has the
same gate, pin layout, function and UART. A read-only pass came first; every
write is read back, and a clock, gate or pin that does not take its value stops the
script before the UART is touched.

| Register | Read in FEL | Written |
|---|---|---|
| `0x02002538` APB UART clock | `0x00000000` | `0` (24 MHz, M = N = 1) |
| `0x02002e00` UART gates and resets | `0x00000000` | `0x00010001`: UART0's gate open, out of reset |
| `0x02000104` PB8-15 functions | `0x00000fff` | `0x0000022f`: PB9 and PB10 to function 2 |
| `0x02000130` PB0-15 pulls | `0x00000000` | `0x00100000`: PB10 pulled up |
| `0x02000040` PIO power mode | `0x0aaaaaaa` | not written |

Then LCR `0x83`, divisor 13, LCR `0x03`, FIFOs on: LSR read `0x60`, and the console
read back the line whole, `qdos: our first words on the A7Z's console, through FEL`.

- The addresses hold: the CCU at `0x02002000`, the pin controller's bank B at
  `0x02000100` (`0x80` a bank, after a virtual port at `+0x80`), UART0 at
  `0x02500000`, 115200 from the 24 MHz crystal.
- In FEL the ROM leaves UART0 gated and in reset and its pins disabled (`0xf`);
  PB11-15 read 0, as if bank B had only PB0-10.
- The host did each access through the ROM; no program of ours ran on its own.

Then our own code did it. `a7z-fel/uart.s`, 272 bytes of AArch64 assembled with
`llvm-mc` and read back with `llvm-objdump`, makes the same writes itself, sends its
line, waits for the transmitter to empty, stores `0xc0dea641` at `0x60000` and
resets through `srst`. `a7z-fel/fel_aarch64_uart.py` enters it at `0x60100` as
`fel_aarch64.py` does (RVBAR, then RMR), and refuses to unless UART0's gate and
reset read 0, as the ROM leaves them after a reset, so the line can only come from
the program. Before the first run the board was reset into FEL and `fel_uart.py
--read` showed every register back at its FEL value.

| Run | Gone | Back in FEL | Console | `0x60000` after |
|---|---|---|---|---|
| 1 | 0.10 s | 1.92 s | `qdos: printed by our own AArch64 code on the A733` | `0xc0dea641` |
| 2 | | 1.92 s | the same | `0xc0dea641` |
| 3 | | 1.92 s | the same | `0xc0dea641` |

- 64-bit code of ours, loaded and started over USB, brings up the console and
  prints on it, then hands the board back to FEL. That is the shape of an SPL of
  ours: anything it does can now be seen.

## What it does not show

- DRAM, or any load bigger than 64 bytes. The swap-thunk SPL path, and so a U-Boot
  SPL, can now be seen on the console; DRAM needs Allwinner's blob.
- Why the watchdog's 16 s interval did not hold.
- What `0x030060A0` means on the A733.
