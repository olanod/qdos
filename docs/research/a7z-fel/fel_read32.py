"""Runs code of ours on the A733 over FEL, writing nothing but the ROM's scratchpad.

    python3 -I fel_read32.py

1. Writes a 16-byte pattern to the scratchpad and reads it back.
2. Puts a 48-byte stub there (xfel's A733 `payload_read32`, chips/a733.c at master,
   read 2026-12-04, decoded below), executes it for each of a fixed list of registers,
   and reads what it stored. The stub only loads a word and stores it in the scratchpad.

It sends the ROM's FEL_VERSION, FEL_WRITE, FEL_EXEC and FEL_READ and nothing else. Every
write and the exec are inside SCRATCH, every register read is in READABLE: the chip id
and the secure-boot word. Nothing touches the eFuse controller's control registers,
flash or DRAM. Framing as in fel_version.py; the A733's refused read (an 8-byte status
in place of the data) as in sunxi-tools PR #259.
"""
import ctypes, fcntl, glob, os, struct, sys

VID, PID = "1f3a", "efe8"
CLAIM, RELEASE, BULK = 0x8004550F, 0x80045510, 0xC0185502
TIMEOUT_MS = 2000
FEL_VERSION, FEL_WRITE, FEL_EXEC, FEL_READ = 0x001, 0x101, 0x102, 0x103

SCRATCH = range(0xEE800, 0xEE840)
READABLE = {
    0x03006200: "chip id 0", 0x03006204: "chip id 1", 0x03006208: "chip id 2", 0x0300620C: "chip id 3",
    0x030060A0: "secure-boot word (xfel: 0 means not fused, unconfirmed on this SoC)",
}
# ARM, little-endian words:
#   mov r0, #0
#   mcr p15, 0, r0, c8, c7, 0     TLBIALL
#   mcr p15, 0, r0, c7, c5, 0     ICIALLU
#   mcr p15, 0, r0, c7, c5, 6     BPIALL
#   mcr p15, 0, r0, c7, c10, 4    DSB
#   mcr p15, 0, r0, c7, c5, 4     ISB
#   b   .+4
#   ldr r0, [pc, #12]             the address, at +0x30
#   add r1, pc, #12               the result's place, +0x34
#   ldr r2, [r0]
#   str r2, [r1]
#   bx  lr
STUB = bytes.fromhex(
    "0000a0e3170f08ee150f07eed50f07ee9a0f07ee950f07eeffffffea0c009fe50c108fe2002090e5002081e51eff2fe1"
)
assert len(STUB) == 0x30


def require(ok, what):
    """A guard that holds under `python -O` too, unlike assert."""
    if not ok:
        raise SystemExit("refused: " + what)


class Bulk(ctypes.Structure):
    _fields_ = [("ep", ctypes.c_uint), ("len", ctypes.c_uint), ("timeout", ctypes.c_uint), ("data", ctypes.c_void_p)]


def node():
    for d in glob.glob("/sys/bus/usb/devices/*"):
        try:
            if open(d + "/idVendor").read().strip() == VID and open(d + "/idProduct").read().strip() == PID:
                return "/dev/bus/usb/%03d/%03d" % (int(open(d + "/busnum").read()), int(open(d + "/devnum").read()))
        except OSError:
            pass
    sys.exit("no device %s:%s" % (VID, PID))


def endpoints(desc):
    ep_in = ep_out = None
    i = 0
    while i + 2 <= len(desc) and desc[i]:
        length, kind = desc[i], desc[i + 1]
        if kind == 5 and desc[i + 3] & 3 == 2:
            if desc[i + 2] & 0x80:
                ep_in = desc[i + 2]
            else:
                ep_out = desc[i + 2]
        i += length
    return ep_in, ep_out


class Fel:
    def __init__(self):
        self.writable = [SCRATCH]  # a script may add a range it has reason to write
        self.fd = os.open(node(), os.O_RDWR)
        self.ep_in, self.ep_out = endpoints(os.read(self.fd, 4096))
        fcntl.ioctl(self.fd, CLAIM, struct.pack("I", 0))

    def close(self):
        fcntl.ioctl(self.fd, RELEASE, struct.pack("I", 0))
        os.close(self.fd)

    def bulk(self, ep, buf):
        return fcntl.ioctl(self.fd, BULK, Bulk(ep, len(buf), TIMEOUT_MS, ctypes.addressof(buf)))

    def out(self, data):
        buf = ctypes.create_string_buffer(data, len(data))
        assert self.bulk(self.ep_out, buf) == len(data)

    def inn(self, length):
        buf = ctypes.create_string_buffer(length)
        n = self.bulk(self.ep_in, buf)  # before buf.raw, which copies
        return buf.raw[:n]

    def response(self):
        r = self.inn(13)
        assert r[:4] == b"AWUS" and r[12] == 0, r.hex()

    def usb_write(self, data):
        self.out(struct.pack("<8sIIHI10s", b"AWUC", len(data), 0x0C000000, 0x12, len(data), b""))
        self.out(data)
        self.response()

    def usb_read(self, length):
        self.out(struct.pack("<8sIIHI10s", b"AWUC", length, 0x0C000000, 0x11, length, b""))
        data = self.inn(max(length, 8))
        self.response()
        return data

    def status(self):
        s = self.usb_read(8)
        assert s[:2] == b"\xff\xff" and s[4] == 0, "FEL status " + s.hex()

    def request(self, cmd, addr=0, length=0):
        self.usb_write(struct.pack("<IIII", cmd, addr, length, 0))

    def version(self):
        self.request(FEL_VERSION)
        v = self.usb_read(32)
        self.status()
        return v

    def write(self, addr, data):
        ok = any(addr in r and addr + len(data) - 1 in r for r in self.writable)
        require(data and ok, "write at 0x%x" % addr)
        self.request(FEL_WRITE, addr, len(data))
        self.usb_write(data)
        self.status()

    def read(self, addr, length):
        assert length != 8, "an 8-byte read cannot be told from a refusal"
        self.request(FEL_READ, addr, length)
        data = self.usb_read(length)
        if len(data) != length:
            raise RuntimeError("read refused: " + data.hex())
        self.status()
        return data

    def exec(self, addr):
        require(addr == SCRATCH.start, "exec at 0x%x" % addr)
        self.request(FEL_EXEC, addr)
        self.status()

    def read32(self, addr):
        require(addr in READABLE, "read of 0x%x" % addr)
        self.write(SCRATCH.start, STUB + struct.pack("<I", addr))
        self.exec(SCRATCH.start)
        return struct.unpack("<I", self.read(SCRATCH.start + len(STUB) + 4, 4))[0]


def main():
    fel = Fel()
    try:
        v = fel.version()
        soc, scratch = struct.unpack_from("<I", v, 8)[0], struct.unpack_from("<I", v, 20)[0]
        print("version: soc 0x%08x scratchpad 0x%x" % (soc, scratch))
        require(soc == 0x00190300 and scratch == SCRATCH.start, "not the A733 this script was written for")
        pattern = bytes(range(0xA0, 0xB0))
        fel.write(SCRATCH.start, pattern)
        back = fel.read(SCRATCH.start, len(pattern))
        print("pattern written and read back:", "equal" if back == pattern else "DIFFERENT " + back.hex())
        for addr, name in READABLE.items():
            print("0x%08x = 0x%08x  %s" % (addr, fel.read32(addr), name))
        print("version after:", fel.version()[:8])
    finally:
        fel.close()


if __name__ == "__main__":
    main()
