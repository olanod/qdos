"""Read-only probe: ask an Allwinner ROM in FEL mode for its version (AW_FEL_VERSION).
Protocol as in sunxi-tools fel_lib.c / soc_info.h. Uses usbfs ioctls, no libusb."""
import ctypes, fcntl, glob, os, struct, sys

VID, PID = "1f3a", "efe8"
CLAIM, RELEASE, BULK = 0x8004550F, 0x80045510, 0xC0185502
TIMEOUT_MS = 2000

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
    """The bulk IN and OUT endpoint addresses in the raw descriptors."""
    ep_in = ep_out = None
    i = 0
    while i + 2 <= len(desc) and desc[i]:
        length, kind = desc[i], desc[i + 1]
        if kind == 5 and desc[i + 3] & 3 == 2:
            if desc[i + 2] & 0x80: ep_in = desc[i + 2]
            else: ep_out = desc[i + 2]
        i += length
    return ep_in, ep_out

def bulk(fd, ep, buf):
    n = fcntl.ioctl(fd, BULK, Bulk(ep, len(buf), TIMEOUT_MS, ctypes.addressof(buf)))
    return n

def out(fd, ep, data):
    buf = ctypes.create_string_buffer(data, len(data))
    n = bulk(fd, ep, buf)
    assert n == len(data), (n, len(data))

def inn(fd, ep, length):
    buf = ctypes.create_string_buffer(length)
    n = bulk(fd, ep, buf)
    return buf.raw[:n]

def usb_request(fd, ep_out, kind, length):
    out(fd, ep_out, struct.pack("<8sIIHI10s", b"AWUC", length, 0x0C000000, kind, length, b""))

def usb_write(fd, eps, data):
    usb_request(fd, eps[1], 0x12, len(data)); out(fd, eps[1], data)
    r = inn(fd, eps[0], 13); assert r[:4] == b"AWUS", r

def usb_read(fd, eps, length):
    usb_request(fd, eps[1], 0x11, length); data = inn(fd, eps[0], length)
    r = inn(fd, eps[0], 13); assert r[:4] == b"AWUS", r
    return data

path = node()
fd = os.open(path, os.O_RDWR)
desc = os.read(fd, 4096)
eps = endpoints(desc)
print("node", path, "descriptors", len(desc), "bytes; bulk in 0x%02x out 0x%02x" % eps)
fcntl.ioctl(fd, CLAIM, struct.pack("I", 0))
try:
    usb_write(fd, eps, struct.pack("<IIII", 0x001, 0, 0, 0))   # AW_FEL_VERSION
    v = usb_read(fd, eps, 32)
    status = usb_read(fd, eps, 8)
    sig, soc, unk, proto, u12, u13, scratch, p0, p1 = struct.unpack("<8sIIHBBI2I", v)
    print("raw", v.hex())
    print("signature %r soc_id raw 0x%08x -> 0x%04x unknown_0a 0x%x protocol %d bytes 0x%02x 0x%02x scratchpad 0x%x pad 0x%x 0x%x"
          % (sig, soc, (soc >> 8) & 0xFFFF, unk, proto, u12, u13, scratch, p0, p1))
    print("status", status.hex())
finally:
    fcntl.ioctl(fd, RELEASE, struct.pack("I", 0))
    os.close(fd)
