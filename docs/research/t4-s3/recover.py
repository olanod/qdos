#!/usr/bin/env python3
"""How surely and how fast the host gets the T4-S3's ROM from whatever its flash runs.

    recover.py N [hold-ms] [wdt] [swd]

N times: reset to the flash's firmware, let it run for a random 0.2 to 1.5 s, send the
sequence into download mode and sync at once, with no wait for the ROM's text. Each
attempt logs the time from the reset (the change to DTR=0 RTS=1) to the first sync
reply. The lines stay at DTR=0 RTS=1 for hold-ms (100 by default, as esptool) before
they are released. With `wdt` the RTC watchdog is then switched off at once, with
`swd` the super watchdog is given back to the hardware's feeding, and with either the
session is held for 6 s to see that it lives.

It writes no flash. Its only register writes are bench.py's, to the two watchdogs.
"""

import importlib.util
import os
import random
import statistics
import struct
import sys
import time

spec = importlib.util.spec_from_file_location("bench", os.path.join(os.path.dirname(__file__), "bench.py"))
bench = importlib.util.module_from_spec(spec)
sys.dont_write_bytecode = True
spec.loader.exec_module(bench)
log = bench.log

SYNC_FRAME = b"\xc0" + struct.pack("<BBHI", 0, bench.SYNC, 36, 0) + b"\x07\x07\x12\x20" + b"\x55" * 32 + b"\xc0"


def attempt(hold, wdt, swd):
    """Seconds from the reset to the first sync reply and to the watchdog being off; raises if the ROM is not there."""
    bench.wait(15)
    port = bench.Port()
    port.quiet = True
    try:
        bench.run(port)
        port.read(random.uniform(0.2, 1.5))
        for dtr, rts, pause in ((0, 0, 0.1), (1, 0, 0.1), (1, 1, 0)):
            port.lines(dtr, rts)
            time.sleep(pause)
        port.lines(0, 1)
        edge = time.monotonic()
        time.sleep(hold)
        port.lines(0, 0)
        seen = b""
        while b"\xc0\x01\x08" not in seen:
            if port.gone or time.monotonic() - edge > 3:
                raise RuntimeError(f"no sync reply; the chip sent {bench.show(seen[-60:])}")
            port.write(SYNC_FRAME)
            seen += port.read(0.02)
        synced = time.monotonic() - edge
        off = None
        if wdt:
            port.write_reg(bench.WDTWPROTECT, 0x50D8_3AA1)
            port.write_reg(bench.WDTCONFIG0, 0)
            port.write_reg(bench.WDTWPROTECT, 0)
        if swd:
            port.write_reg(bench.SWD_WPROTECT, 0x8F1D_312A)
            conf = port.read_reg(bench.SWD_CONF)
            port.write_reg(bench.SWD_CONF, conf | 1 << 31)
            port.write_reg(bench.SWD_WPROTECT, 0)
            log(f"swd_conf was {conf:08x}")
        if wdt or swd:
            off = time.monotonic() - edge
        port.read(0.3)  # the rest of the sync replies
        port.buf = b""
        if port.command(bench.GET_SECURITY_INFO, want=20)[1][12:16] != struct.pack("<I", 9):
            raise RuntimeError("security info names another chip")
        for _ in range(6 if off else 0):
            time.sleep(1)
            port.read_reg(bench.WDTCONFIG0)
        return synced, off
    finally:
        port.close()


def main(args):
    count = int(args.pop(0))
    wdt, swd = "wdt" in args, "swd" in args
    hold = next((int(a) for a in args if a.isdigit()), 100) / 1000
    times, offs, failed = [], [], 0
    for i in range(count):
        try:
            synced, off = attempt(hold, wdt, swd)
            times.append(synced)
            offs += [off] if off else []
            log(f"attempt {i + 1}: sync reply {synced * 1000:.0f} ms after the reset" + (f", watchdog off at {off * 1000:.0f} ms, alive 6 s later" if off else ""))
        except (RuntimeError, OSError) as e:
            failed += 1
            log(f"attempt {i + 1}: FAILED: {e}")
            time.sleep(2)
    for name, values in (("sync reply", times), ("watchdog off", offs)):
        if values:
            ms = sorted(v * 1000 for v in values)
            log(f"summary: {name} after {ms[0]:.0f} to {ms[-1]:.0f} ms, median {statistics.median(ms):.0f}")
    log(f"summary: {count - failed} of {count} reached the ROM, hold {hold * 1000:.0f} ms")


if __name__ == "__main__":
    main(sys.argv[1:])
