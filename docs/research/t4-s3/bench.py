#!/usr/bin/env python3
"""Bench steps for the T4-S3's ROM download mode over its USB serial port.

Standard library only. Steps run in the order given and share nothing but the board:

    bench.py wait open 3 enter info

It cannot write flash or eFuses: the only ROM commands it sends are SYNC, READ_REG,
GET_SECURITY_INFO, SPI_SET_PARAMS, SPI_ATTACH, READ_FLASH_SLOW and SPI_FLASH_MD5, plus WRITE_REG to
the addresses in WRITABLE and no other. Framing, opcodes, registers and the line
sequences are from esptool v5.7.0 (loader.py, targets/esp32s3.py) and esp-pylib
d21553f (serial_reset.py), read 2026-12-04.

Steps:
  status            the board's tty and USB device number, without opening anything
  wait [s]          until the tty exists (default 600 s)
  open [s]          open, read for s seconds (default 3), close
  lines D,R ...     open, set DTR,RTS to each pair in turn (100 ms apart), read 1 s
  enter             the sequence into download mode, then read the ROM's text
  run               reset to the flash's firmware, then read its text
  info              sync, security info, eFuse words, boot and watchdog registers
  idle [s]          sync, then one READ_REG a second for s seconds (default 30)
  clear-force       WRITE_REG: clear the forced-download bit
  wdt-off           WRITE_REG: esptool's disable_watchdogs for USB-Serial-JTAG
  params size       SPI_SET_PARAMS: tell the ROM the flash chip's size (kept in its RAM)
  md5 addr len      SPI_ATTACH, then the ROM's MD5 of a flash range
  read addr len f   SPI_ATTACH, then READ_FLASH_SLOW into file f
"""

import errno
import fcntl
import glob
import os
import select
import struct
import sys
import termios
import time

VID, PID = "303a", "1001"
T0 = time.monotonic()

EFUSE = 0x6000_7000
RTC = 0x6000_8000
OPTION1 = RTC + 0x12C  # bit 0: download mode forced
WDTCONFIG0 = RTC + 0x98
WDTWPROTECT = RTC + 0xB0
SWD_CONF = RTC + 0xB4
SWD_WPROTECT = RTC + 0xB8
GPIO_STRAP = 0x6000_4038
WRITABLE = {OPTION1, WDTCONFIG0, WDTWPROTECT, SWD_CONF, SWD_WPROTECT}

SYNC, WRITE_REG, READ_REG, SPI_SET_PARAMS, SPI_ATTACH = 0x08, 0x09, 0x0A, 0x0B, 0x0D
READ_FLASH_SLOW, SPI_FLASH_MD5, GET_SECURITY_INFO = 0x0E, 0x13, 0x14


def log(msg):
    print(f"+{time.monotonic() - T0:8.3f} {msg}", flush=True)


def show(data):
    text = "".join(chr(b) if 32 <= b < 127 else "." for b in data)
    return f"{data.hex()} |{text}|"


def find():
    """(tty path, sysfs USB device directory) of the board, or None."""
    for tty in sorted(glob.glob("/sys/class/tty/ttyACM*")):
        usb = os.path.dirname(os.path.realpath(tty + "/device"))
        try:
            ids = [open(f"{usb}/{f}").read().strip() for f in ("idVendor", "idProduct")]
        except OSError:
            continue
        if ids == [VID, PID]:
            return "/dev/" + os.path.basename(tty), usb
    return None


def status():
    found = find()
    if not found:
        log("status: no board")
        return None
    tty, usb = found
    devnum = open(usb + "/devnum").read().strip()
    log(f"status: {tty} usb {os.path.basename(usb)} devnum {devnum}")
    return found


def wait(seconds=600.0):
    deadline = time.monotonic() + seconds
    while not find():
        if time.monotonic() > deadline:
            sys.exit(f"no board after {seconds} s")
        time.sleep(0.02)
    return status()


class Port:
    def __init__(self):
        found = find()
        if not found:
            sys.exit("no board")
        self.tty = found[0]
        deadline = time.monotonic() + 2
        while True:  # the node is root's alone until udev has set its group
            try:
                self.fd = os.open(self.tty, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
                break
            except (PermissionError, FileNotFoundError):
                if time.monotonic() > deadline:
                    raise
                time.sleep(0.01)
        # Raw at once: the default line discipline echoes what the chip prints back to it.
        attrs = termios.tcgetattr(self.fd)
        attrs[0] = attrs[1] = attrs[3] = 0
        attrs[2] = termios.CS8 | termios.CREAD | termios.CLOCAL | termios.HUPCL
        attrs[4] = attrs[5] = termios.B115200
        attrs[6][termios.VMIN] = attrs[6][termios.VTIME] = 0
        termios.tcsetattr(self.fd, termios.TCSANOW, attrs)
        self.buf = b""
        self.gone = False
        self.quiet = False
        log(f"opened {self.tty}: {self.lines_text()}")

    def lines_text(self):
        bits = struct.unpack("I", fcntl.ioctl(self.fd, termios.TIOCMGET, bytes(4)))[0]
        return f"DTR={int(bool(bits & termios.TIOCM_DTR))} RTS={int(bool(bits & termios.TIOCM_RTS))}"

    def lines(self, dtr, rts):
        """Both lines in one request: the driver sends the whole state each time."""
        bits = struct.unpack("I", fcntl.ioctl(self.fd, termios.TIOCMGET, bytes(4)))[0]
        bits &= ~(termios.TIOCM_DTR | termios.TIOCM_RTS)
        bits |= (termios.TIOCM_DTR if dtr else 0) | (termios.TIOCM_RTS if rts else 0)
        try:
            fcntl.ioctl(self.fd, termios.TIOCMSET, struct.pack("I", bits))
            log(f"lines: DTR={dtr} RTS={rts}")
        except OSError as e:
            log(f"lines: DTR={dtr} RTS={rts} failed: {e}")
            self.gone = True

    def read(self, seconds, first=False):
        """What arrives within `seconds`, or only the first of it, or less if the tty goes away."""
        out = b""
        deadline = time.monotonic() + seconds
        while not self.gone and (left := deadline - time.monotonic()) > 0:
            ready = select.select([self.fd], [], [], left)[0]
            if not ready:
                break
            try:
                chunk = os.read(self.fd, 4096)
            except OSError as e:
                if e.errno == errno.EAGAIN:
                    continue
                log(f"read failed: {e}")
                self.gone = True
                break
            if not chunk:
                log("read: end of file (the tty hung up)")
                self.gone = True
                break
            out += chunk
            if first:
                break
        return out

    def dump(self, seconds, what="rx"):
        data = self.read(seconds)
        for line in data.splitlines(keepends=True) or [b""]:
            if line:
                log(f"{what}: {show(line)}")
        if not data:
            log(f"{what}: nothing in {seconds} s")
        return data

    def write(self, data):
        while data:
            select.select([], [self.fd], [], 3)
            try:
                n = os.write(self.fd, data)
            except BlockingIOError:
                continue
            data = data[n:]

    def close(self):
        os.close(self.fd)
        log(f"closed {self.tty}")

    # The ROM's protocol.

    def frame(self, timeout):
        """One SLIP frame's content, or None. Bytes outside a frame are logged as text."""
        deadline = time.monotonic() + timeout
        while True:
            start = self.buf.find(b"\xc0")
            if start != 0 and self.buf:
                text, self.buf = (self.buf[:start], self.buf[start:]) if start > 0 else (self.buf, b"")
                log(f"text: {show(text)}")
            end = self.buf.find(b"\xc0", 1)
            if end == 1:  # two delimiters in a row: the second one opens a frame
                self.buf = self.buf[1:]
            elif end > 1:
                raw, self.buf = self.buf[: end + 1], self.buf[end + 1 :]
                if not self.quiet:
                    log(f"rx: {raw.hex()}")
                return raw[1:-1].replace(b"\xdb\xdc", b"\xc0").replace(b"\xdb\xdd", b"\xdb")
            else:
                left = deadline - time.monotonic()
                if left <= 0 or self.gone:
                    return None
                self.buf += self.read(left, first=True)

    def send(self, op, data=b"", chk=0):
        packet = struct.pack("<BBHI", 0, op, len(data), chk) + data
        raw = b"\xc0" + packet.replace(b"\xdb", b"\xdb\xdd").replace(b"\xc0", b"\xdb\xdc") + b"\xc0"
        if not self.quiet:
            log(f"tx: {raw.hex()}")
        self.write(raw)

    def command(self, op, data=b"", timeout=3.0, want=0, chk=0):
        """(value, the first `want` bytes of data). A reply ends with status, error and two more bytes."""
        self.send(op, data, chk)
        deadline = time.monotonic() + timeout
        while (packet := self.frame(deadline - time.monotonic())) is not None:
            if len(packet) < 8:
                continue
            direction, got, size, value = struct.unpack("<BBHI", packet[:8])
            if direction != 1 or got != op:
                continue
            body = packet[8:]
            if len(body) != size or len(body) < want + 2:
                raise RuntimeError(f"op {op:#x}: reply of {len(body)} bytes, header says {size}")
            if body[want]:
                raise RuntimeError(f"op {op:#x}: status {body[want]} error {body[want + 1]:#x}")
            return value, body[:want]
        raise RuntimeError(f"op {op:#x}: no reply in {timeout} s")

    def sync(self):
        for attempt in range(8):
            self.buf = b""
            self.read(0.02)
            self.send(SYNC, b"\x07\x07\x12\x20" + b"\x55" * 32)
            replies = 0
            while (packet := self.frame(0.2)) is not None:
                replies += len(packet) >= 8 and packet[0] == 1 and packet[1] == SYNC
            if replies:
                log(f"sync: {replies} replies on attempt {attempt + 1}")
                return
        raise RuntimeError("no sync")

    def read_reg(self, addr):
        return self.command(READ_REG, struct.pack("<I", addr))[0]

    def write_reg(self, addr, value, mask=0xFFFF_FFFF):
        if addr not in WRITABLE:
            raise RuntimeError(f"{addr:#x} is not in the list of writable registers")
        self.command(WRITE_REG, struct.pack("<IIII", addr, value, mask, 0))

    def spi_attach(self):
        self.command(SPI_ATTACH, bytes(8))


def enter(port):
    """Into download mode: the flag is set at DTR=1 RTS=0, and DTR=0 RTS=1 resets."""
    for dtr, rts, pause in ((0, 0, 0.1), (1, 0, 0.1), (1, 1, 0), (0, 1, 0.1), (0, 0, 0)):
        port.lines(dtr, rts)
        time.sleep(pause)


def run(port):
    for dtr, rts, pause in ((0, 0, 0.1), (0, 1, 0.2), (0, 0, 0)):
        port.lines(dtr, rts)
        time.sleep(pause)


def after_reset(port):
    """Read what the chip prints after a reset, across a tty that goes and comes back."""
    data = port.dump(1.5, "boot")
    if port.gone:
        port.close()
        time.sleep(0.05)
        wait(10)
        port = Port()
        data += port.dump(1.5, "boot")
    status()
    return port, data


def info(port):
    port.sync()
    flags, body = port.command(GET_SECURITY_INFO, want=20)
    sec = struct.unpack("<IB7sII", body)
    log(f"security: flags {sec[0]:#x} crypt_cnt {sec[1]} purposes {sec[2].hex()} chip_id {sec[3]} api {sec[4]}")
    for name, base, count in (("efuse block0", EFUSE + 0x2C, 6), ("efuse block1", EFUSE + 0x44, 6), ("efuse block2", EFUSE + 0x5C, 8)):
        log(f"{name}: " + " ".join(f"{port.read_reg(base + 4 * i):08x}" for i in range(count)))
    for name, addr in (("option1", OPTION1), ("gpio_strap", GPIO_STRAP), ("wdtconfig0", WDTCONFIG0), ("swd_conf", SWD_CONF)):
        log(f"{name}: {port.read_reg(addr):08x}")


def idle(port, seconds):
    port.sync()
    for i in range(int(seconds)):
        try:
            value = port.read_reg(WDTCONFIG0)
        except (RuntimeError, OSError) as e:
            log(f"idle: lost the ROM after {i} s: {e}")
            return
        if port.gone:
            log(f"idle: the tty went away after {i} s")
            return
        log(f"idle: {i} s, wdtconfig0 {value:08x}")
        text = port.read(1.0)
        if text:
            log(f"idle: unexpected bytes {show(text)}")


def main(args):
    port = None

    def opened():
        nonlocal port
        if port and port.gone:
            port.close()
            port = None
        port = port or Port()
        return port

    def number(default):
        return float(args.pop(0)) if args and args[0].replace(".", "").isdigit() else default

    while args:
        step = args.pop(0)
        log(f"== {step}")
        if step == "status":
            status()
        elif step == "wait":
            wait(number(600.0))
        elif step == "open":
            opened().dump(number(3.0))
            port.close()
            port = None
        elif step == "lines":
            while args and "," in args[0]:
                dtr, rts = (int(x) for x in args.pop(0).split(","))
                opened().lines(dtr, rts)
                time.sleep(0.1)
            port, _ = after_reset(opened())
        elif step == "enter":
            enter(opened())
            port, _ = after_reset(port)
        elif step == "run":
            run(opened())
            port, _ = after_reset(port)
        elif step == "info":
            info(opened())
        elif step == "idle":
            idle(opened(), number(30.0))
        elif step == "clear-force":
            opened().sync()
            log(f"option1 before: {port.read_reg(OPTION1):08x}")
            port.write_reg(OPTION1, 0, 1)
            log(f"option1 after: {port.read_reg(OPTION1):08x}")
        elif step == "wdt-off":
            opened().sync()
            port.write_reg(WDTWPROTECT, 0x50D8_3AA1)
            port.write_reg(WDTCONFIG0, 0)
            port.write_reg(WDTWPROTECT, 0)
            port.write_reg(SWD_WPROTECT, 0x8F1D_312A)
            port.write_reg(SWD_CONF, port.read_reg(SWD_CONF) | 1 << 31)
            port.write_reg(SWD_WPROTECT, 0)
            log(f"wdtconfig0 {port.read_reg(WDTCONFIG0):08x} swd_conf {port.read_reg(SWD_CONF):08x}")
        elif step == "params":
            size = int(args.pop(0), 0)
            opened().sync()
            port.command(SPI_SET_PARAMS, struct.pack("<IIIIII", 0, size, 64 * 1024, 4 * 1024, 256, 0xFFFF))
            log(f"params: flash of {size:#x} bytes")
        elif step == "md5":
            addr, size = int(args.pop(0), 0), int(args.pop(0), 0)
            opened().sync()
            port.spi_attach()
            start = time.monotonic()
            port.quiet = True
            try:
                digest = port.command(
                    SPI_FLASH_MD5, struct.pack("<IIII", addr, size, 0, 0), timeout=3 + size / 2**20 * 8, want=32
                )[1]
                log(f"md5 {addr:#x}+{size:#x}: {digest.decode()} in {time.monotonic() - start:.2f} s")
            except RuntimeError as e:
                log(f"md5 {addr:#x}+{size:#x}: {e} after {time.monotonic() - start:.2f} s")
            port.quiet = False
            continue
            digest = port.command(SPI_FLASH_MD5, struct.pack("<IIII", addr, size, 0, 0), timeout=3 + size / 2**20 * 8, want=32)[1]
            log(f"md5 {addr:#x}+{size:#x}: {digest.decode()} in {time.monotonic() - start:.2f} s")
        elif step == "read":
            addr, size, path = int(args.pop(0), 0), int(args.pop(0), 0), args.pop(0)
            opened().sync()
            port.spi_attach()
            start, data, port.quiet = time.monotonic(), b"", size > 256
            while len(data) < size:
                n = min(64, size - len(data))
                data += port.command(READ_FLASH_SLOW, struct.pack("<II", addr + len(data), n), want=64)[1][:n]
            with open(path, "wb") as f:
                f.write(data)
            log(f"read {addr:#x}+{size:#x} into {path} in {time.monotonic() - start:.2f} s")
        else:
            sys.exit(f"unknown step {step}")
    if port:
        port.close()


if __name__ == "__main__":
    main(sys.argv[1:] or ["status"])
