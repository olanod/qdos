"""Resets the A733 from FEL through its watchdog, with no button.

    python3 -I fel_reset.py [now|long]

Runs xfel's A733 `payload_write32` (chips/a733.c, read 2026-12-04) in the scratchpad,
once for each word in WRITES and for no other. The registers are the watchdog block
at 0x02050000 as Radxa's U-Boot (dlan17 tree, `arch-sunxi/watchdog.h`, `reset_cpu`)
lays it out for the A733: `srst` at +0x08, `ctl` +0x10, `cfg` +0x14, `mode` +0x18.

- `now`: 0x16aa0001 to `srst`, the software reset (sunxi-tools' `wd_a523_compat`).
- `long`: the watchdog proper, armed for 16 s: `cfg` to reset the whole system,
  `mode` with interval 0xb (16 s in Linux's table for these chips), then a restart.

Then it watches the USB bus: the device leaving shows the reset, and a new FEL device
shows the ROM came back to FEL (no boot medium), while none means something else
booted.
"""
import glob, importlib.util, os, struct, sys, time

spec = importlib.util.spec_from_file_location("fel", os.path.join(os.path.dirname(os.path.abspath(__file__)), "fel_read32.py"))
fel_mod = importlib.util.module_from_spec(spec)
sys.dont_write_bytecode = True
spec.loader.exec_module(fel_mod)
require, SCRATCH = fel_mod.require, fel_mod.SCRATCH

SRST, CTL, CFG, MODE = 0x02050008, 0x02050010, 0x02050014, 0x02050018
MODES = {
    "now": [(SRST, 0x16AA0001)],
    "long": [(CFG, 0x16AA0001), (MODE, 0x16AA00B1), (CTL, 0x0A57 << 1 | 1)],
}
WRITES = {w for writes in MODES.values() for w in writes}
# ARM, little-endian words: the same cache and TLB maintenance as the read stub, then
#   ldr r0, [pc, #8]      the address, at +0x2c
#   ldr r1, [pc, #8]      the value, at +0x30
#   str r1, [r0]
#   bx  lr
STUB = bytes.fromhex(
    "0000a0e3170f08ee150f07eed50f07ee9a0f07ee950f07eeffffffea08009fe508109fe5001080e51eff2fe1"
)
require(len(STUB) == 0x2C, "stub length")


def devices():
    found = set()
    for d in glob.glob("/sys/bus/usb/devices/*"):
        try:
            if open(d + "/idVendor").read().strip() == fel_mod.VID:
                found.add((open(d + "/busnum").read().strip(), open(d + "/devnum").read().strip()))
        except OSError:
            pass
    return found


def write32(fel, addr, value):
    """One of WRITES, through the stub."""
    require((addr, value) in WRITES, "write of 0x%x to 0x%x" % (value, addr))
    fel.write(SCRATCH.start, STUB + struct.pack("<II", addr, value))
    fel.request(fel_mod.FEL_EXEC, SCRATCH.start)
    try:
        fel.status()
        print("exec answered")
    except Exception as e:  # the reset may come before the status
        print("exec: no status (%s)" % e)


def watch(before, seconds):
    """Prints each change of the Allwinner devices on the bus for `seconds`."""
    start = time.monotonic()
    seen = before
    while time.monotonic() - start < seconds:
        now = devices()
        if now != seen:
            print("%.2f s: %s" % (time.monotonic() - start, sorted(now)))
            seen = now
        time.sleep(0.05)
    print("after %d s:" % seconds, sorted(seen), "(same device)" if seen == before else "")


def main(mode):
    fel = fel_mod.Fel()
    try:
        require(struct.unpack_from("<I", fel.version(), 8)[0] == 0x00190300, "not an A733")
        before = devices()
        print("before:", sorted(before))
        for addr, value in mode:
            write32(fel, addr, value)
    finally:
        try:
            fel.close()
        except OSError as e:
            print("close:", e)
    watch(before, 25 if mode == MODES["long"] else 15)


if __name__ == "__main__":
    main(MODES[sys.argv[1] if len(sys.argv) > 1 else "now"])
