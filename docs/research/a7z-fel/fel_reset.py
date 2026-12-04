"""Resets the A733 from FEL through its watchdog, with no button.

    python3 -I fel_reset.py

Runs xfel's A733 `payload_write32` (chips/a733.c, read 2026-12-04) in the scratchpad
for one write only: 0x16aa0001 to 0x02050008, the watchdog sunxi-tools uses for the
A523 and, in PR #223, for the A733 (`wd_a523_compat`); U-Boot's header for this SoC
family puts the watchdog at 0x02050000. Then it watches the USB bus: the device
leaving shows the reset, and a new FEL device shows the ROM came back to FEL (no boot
medium), while none means something else booted.
"""
import glob, importlib.util, os, struct, sys, time

spec = importlib.util.spec_from_file_location("fel", os.path.join(os.path.dirname(os.path.abspath(__file__)), "fel_read32.py"))
fel_mod = importlib.util.module_from_spec(spec)
sys.dont_write_bytecode = True
spec.loader.exec_module(fel_mod)
require, SCRATCH = fel_mod.require, fel_mod.SCRATCH

WRITABLE = {0x02050008: 0x16AA0001}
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


def main():
    fel = fel_mod.Fel()
    try:
        v = fel.version()
        require(struct.unpack_from("<I", v, 8)[0] == 0x00190300, "not an A733")
        (addr, value), = WRITABLE.items()
        fel.write(SCRATCH.start, STUB + struct.pack("<II", addr, value))
        before = devices()
        print("before:", sorted(before))
        fel.request(fel_mod.FEL_EXEC, SCRATCH.start)
        try:
            fel.status()
            print("exec answered")
        except Exception as e:  # the reset may come before the status
            print("exec: no status (%s)" % e)
    finally:
        try:
            fel.close()
        except OSError as e:
            print("close:", e)
    start = time.monotonic()
    seen = before
    while time.monotonic() - start < 15:
        now = devices()
        if now != seen:
            print("%.2f s: %s" % (time.monotonic() - start, sorted(now)))
            seen = now
        time.sleep(0.05)
    print("after 15 s:", sorted(seen), "(same device)" if seen == before else "")


if __name__ == "__main__":
    main()
