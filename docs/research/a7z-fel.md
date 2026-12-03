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
