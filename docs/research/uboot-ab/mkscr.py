#!/usr/bin/env python3
"""Equivalent of `mkimage -A arm64 -O linux -T script -C none -n NAME -d in.txt out.scr`.
Legacy header (64 bytes, all fields big-endian) + payload = be32 len, be32 0, script text (padded to 4)."""
import struct, sys, zlib, time
src, out = sys.argv[1], sys.argv[2]; name = (sys.argv[3] if len(sys.argv) > 3 else 'boot script').encode()[:32]
text = open(src, 'rb').read()
payload = struct.pack('>II', len(text), 0) + text + b'\0' * (-len(text) % 4)
IH_MAGIC, IH_OS_LINUX, IH_ARCH_ARM64, IH_TYPE_SCRIPT, IH_COMP_NONE = 0x27051956, 5, 22, 6, 0
def hdr(hcrc): return struct.pack('>7I4B32s', IH_MAGIC, hcrc, int(time.time()), len(payload), 0, 0,
                                  zlib.crc32(payload), IH_OS_LINUX, IH_ARCH_ARM64, IH_TYPE_SCRIPT, IH_COMP_NONE, name)
h = hdr(0); h = hdr(zlib.crc32(h)); assert len(h) == 64
open(out, 'wb').write(h + payload)
