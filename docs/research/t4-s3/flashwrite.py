#!/usr/bin/env python3
"""What the T4-S3's ROM does with flash writes. THIS ONE WRITES FLASH.

It erases and writes only inside 0x800000..0xa00000, which the factory firmware's
partition table (ending at 0x400000) does not use. The chip must be in download mode
(`bench.py enter`). FLASH_BEGIN and FLASH_DATA are as esptool v5.7.0 sends them to an
ESP32-S3's ROM (loader.py, read 2026-12-04); it sends no FLASH_END.

    flashwrite.py noparams      a write past 2 MiB before SPI_SET_PARAMS (right after `enter`)
    flashwrite.py basic         8 KiB, the ROM's MD5 against ours, and the bytes read back
    flashwrite.py short         a last block shorter than 1 KiB
    flashwrite.py badsum        a block with a wrong checksum, then the right one
    flashwrite.py badsum2       what the ROM takes after a wrong checksum
    flashwrite.py badseq        a block out of sequence
    flashwrite.py anded         what `unaligned` left behind
    flashwrite.py unaligned     a write that starts inside a 4 KiB sector that holds data
    flashwrite.py speed         1 MiB, erase and write timed
"""

import hashlib
import importlib.util
import os
import struct
import sys
import time

spec = importlib.util.spec_from_file_location("bench", os.path.join(os.path.dirname(__file__), "bench.py"))
bench = importlib.util.module_from_spec(spec)
sys.dont_write_bytecode = True
spec.loader.exec_module(bench)
log = bench.log

FLASH_BEGIN, FLASH_DATA = 0x02, 0x03
BLOCK = 0x400
LOW, HIGH = 0x80_0000, 0xA0_0000
FLASH = 0x100_0000


def pattern(seed, size):
    out, x = bytearray(), seed
    while len(out) < size:
        x = (x * 1103515245 + 12345) & 0xFFFF_FFFF
        out += struct.pack("<I", x)
    return bytes(out[:size])


def params(port):
    port.command(bench.SPI_SET_PARAMS, struct.pack("<IIIIII", 0, FLASH, 64 * 1024, 4 * 1024, 256, 0xFFFF))


def begin(port, offset, size):
    assert LOW <= offset and offset + size <= HIGH, "outside the scratch range"
    blocks = (size + BLOCK - 1) // BLOCK
    start = time.monotonic()
    port.command(FLASH_BEGIN, struct.pack("<IIIII", size, blocks, BLOCK, offset, 0), timeout=3 + 40 * size / 2**20)
    return time.monotonic() - start


def data(port, seq, block, chk=None):
    block = block + b"\xff" * (BLOCK - len(block))
    if chk is None:
        chk = 0xEF
        for b in block:
            chk ^= b
    port.command(FLASH_DATA, struct.pack("<IIII", len(block), seq, 0, 0) + block, chk=chk)


def write(port, offset, image):
    took = begin(port, offset, len(image))
    start = time.monotonic()
    for seq in range(0, len(image), BLOCK):
        data(port, seq // BLOCK, image[seq : seq + BLOCK])
    return took, time.monotonic() - start


def md5(port, offset, size):
    start = time.monotonic()
    digest = port.command(bench.SPI_FLASH_MD5, struct.pack("<IIII", offset, size, 0, 0), timeout=3 + 8 * size / 2**20, want=32)[1]
    return digest.decode(), time.monotonic() - start


def read(port, offset, size):
    out, quiet = b"", port.quiet
    port.quiet = True
    while len(out) < size:
        n = min(64, size - len(out))
        out += port.command(bench.READ_FLASH_SLOW, struct.pack("<II", offset + len(out), n), want=64)[1][:n]
    port.quiet = quiet
    return out


def check(port, offset, image, what):
    rom, took = md5(port, offset, len(image))
    ours = hashlib.md5(image).hexdigest()
    log(f"{what}: the ROM's MD5 {rom} {'equals' if rom == ours else 'DIFFERS FROM'} ours, in {took:.2f} s")


def describe(got, names):
    """Which known content each KiB of `got` holds."""
    out = []
    for i in range(0, len(got), BLOCK):
        piece = got[i : i + BLOCK]
        label = next((n for n, d in names.items() if d[i : i + BLOCK] == piece), None)
        out.append(label or ("ff" if piece == b"\xff" * len(piece) else "other"))
    return " ".join(out)


def attempt(what, f):
    try:
        f()
        log(f"{what}: accepted")
        return True
    except RuntimeError as e:
        log(f"{what}: {e}")
        return False


def main(step):
    port = bench.Port()
    port.sync()
    log(f"== {step}")
    if step == "noparams":
        port.spi_attach()
        image = pattern(1, BLOCK)
        if attempt("begin at 0x800000 before SPI_SET_PARAMS", lambda: begin(port, 0x80_0000, BLOCK)):
            attempt("data", lambda: data(port, 0, image))
        attempt("md5 before SPI_SET_PARAMS", lambda: md5(port, 0x80_0000, BLOCK))
        params(port)
        log(f"after SPI_SET_PARAMS the first KiB at 0x800000 is: {describe(read(port, 0x80_0000, BLOCK), {'the block': image})}")
    else:
        params(port)
        port.spi_attach()
    if step == "basic":
        image = pattern(2, 0x2000)
        erase, took = write(port, 0x81_0000, image)
        log(f"basic: begin took {erase:.3f} s, 8 blocks {took:.3f} s")
        check(port, 0x81_0000, image, "basic")
        log(f"basic: read back {'equal' if read(port, 0x81_0000, len(image)) == image else 'DIFFERENT'}")
    elif step == "short":
        image = pattern(3, 0x500)
        write(port, 0x85_0000, image)
        check(port, 0x85_0000, image, "short")
        got = read(port, 0x85_0000, 0x1000)
        log(f"short: after the image's 0x500 bytes, {'all ff' if got[0x500:] == b'\xff' * 0xB00 else 'not all ff'} to the sector's end")
    elif step == "badsum":
        image = pattern(4, BLOCK)
        begin(port, 0x82_0000, BLOCK)
        right = 0xEF
        for b in image:
            right ^= b
        attempt("badsum: a block with one bit of its checksum wrong", lambda: data(port, 0, image, chk=right ^ 1))
        log(f"badsum: the KiB now holds: {describe(read(port, 0x82_0000, BLOCK), {'the block': image})}")
        attempt("badsum: the same block with its checksum", lambda: data(port, 0, image))
        check(port, 0x82_0000, image, "badsum")
    elif step == "badsum2":
        image = pattern(9, 2 * BLOCK)
        right = 0xEF
        for b in image[:BLOCK]:
            right ^= b
        begin(port, 0x86_0000, len(image))
        attempt("badsum2: block 0 with a wrong checksum", lambda: data(port, 0, image[:BLOCK], chk=right ^ 1))
        attempt("badsum2: block 1", lambda: data(port, 1, image[BLOCK:]))
        attempt("badsum2: block 0 with its checksum", lambda: data(port, 0, image[:BLOCK]))
        attempt("badsum2: block 1 again", lambda: data(port, 1, image[BLOCK:]))
        names = {f"b{i}@{j}": b"\0" * (j * BLOCK) + image[i * BLOCK : (i + 1) * BLOCK] for i in range(2) for j in range(4)}
        log(f"badsum2: the 4 KiB hold: {describe(read(port, 0x86_0000, 4 * BLOCK), names)}")
    elif step == "anded":
        first, second = pattern(6, 0x2000), pattern(7, BLOCK)
        got = read(port, 0x84_0800, BLOCK)
        both = bytes(a & b for a, b in zip(first[0x800:0xC00], second))
        log(f"anded: the KiB at 0x840800 is {'the AND of the two writes' if got == both else 'something else'}")
    elif step == "badseq":
        image = pattern(5, 4 * BLOCK)
        begin(port, 0x83_0000, len(image))
        attempt("badseq: block 2 sent first", lambda: data(port, 2, image[2 * BLOCK : 3 * BLOCK]))
        for seq in range(4):
            attempt(f"badseq: block {seq}", lambda: data(port, seq, image[seq * BLOCK : (seq + 1) * BLOCK]))
        got = read(port, 0x83_0000, 8 * BLOCK)
        names = {f"b{i}@{j}": b"\0" * (j * BLOCK) + image[i * BLOCK : (i + 1) * BLOCK] for i in range(4) for j in range(8)}
        log(f"badseq: the 8 KiB hold: {describe(got, names)}")
    elif step == "unaligned":
        first, second = pattern(6, 0x2000), pattern(7, BLOCK)
        write(port, 0x84_0000, first)
        check(port, 0x84_0000, first, "unaligned: the first write")
        attempt("unaligned: begin at 0x840800 for 1 KiB", lambda: begin(port, 0x84_0800, BLOCK))
        attempt("unaligned: its block", lambda: data(port, 0, second))
        got = read(port, 0x84_0000, 0x2000)
        log(f"unaligned: the 8 KiB hold: {describe(got, {'first': first, 'second': b'\0' * 0x800 + second})}")
    elif step == "speed":
        image = pattern(8, 2**20)
        port.quiet = True
        erase, took = write(port, 0x90_0000, image)
        port.quiet = False
        log(f"speed: 1 MiB: begin (the erase) {erase:.2f} s, 1024 blocks {took:.2f} s")
        check(port, 0x90_0000, image, "speed")
    port.close()


if __name__ == "__main__":
    main(sys.argv[1])
