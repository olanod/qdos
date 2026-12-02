#!/usr/bin/env python3
"""U-Boot env blob tool. ubenv.py write <out> <size> [--redund FLAGS] k=v...   |  ubenv.py read <file> <size> [--redund] [--offset N]"""
import sys, struct, zlib
def esc(v): return v.replace('\\', '\\\\')
def build(size, kv, flags=None):
    hdr = 5 if flags is not None else 4
    data = b''.join(f'{k}={esc(v)}'.encode() + b'\0' for k, v in sorted(kv)) + b'\0'
    assert len(data) <= size - hdr
    data = data.ljust(size - hdr, b'\0')
    out = struct.pack('<I', zlib.crc32(data))
    if flags is not None: out += bytes([flags])
    return out + data
def parse(blob, redund=False):
    hdr = 5 if redund else 4
    crc, data = struct.unpack_from('<I', blob)[0], blob[hdr:]
    ok = zlib.crc32(data) == crc
    out, i = [], 0
    while i < len(data) and data[i]:
        j = data.index(b'\0', i); out.append(data[i:j].decode(errors='replace')); i = j+1
    return ok, (blob[4] if redund else None), out
if sys.argv[1] == 'write':
    size = int(sys.argv[3], 0); args = sys.argv[4:]; flags = None
    if args and args[0] == '--redund': flags = int(args[1]); args = args[2:]
    open(sys.argv[2], 'wb').write(build(size, [a.split('=', 1) for a in args], flags))
else:
    size = int(sys.argv[3], 0); a = sys.argv[4:]; off = int(a[a.index('--offset')+1], 0) if '--offset' in a else 0
    f = open(sys.argv[2], 'rb'); f.seek(off); ok, fl, kv = parse(f.read(size), '--redund' in a)
    print(f'crc_ok={ok} flags={fl} nvars={len(kv)}'); [print('  ' + x) for x in kv]
