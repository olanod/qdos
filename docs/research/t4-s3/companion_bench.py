"""Plays PID 1 for the companion binary on the laptop (as `hw/companion.rs` does on the
device): the T4-S3's tty raw as fd 3, a seqpacket socket as fd 4; prints the decoded
reports.

Usage: companion_bench.py <qdos-companion> <tty> <seconds>
           [<image> <flash-bytes> <identity> [<tries> [<kill-after>]]]

With an image (a merged image as `just firmware` writes it), it is flashed, as the
daemon would, when the MCU says hello with another identity than <identity> (what
`cargo run -p esprom -- identity <image>` prints) or is silent: at most <tries> times
(1 by default). The image goes as a read-only descriptor with the command, as the
daemon sends it. With <kill-after>, the companion is killed that many seconds after
it reports that a flash began, and the bench ends."""
import os, socket, subprocess, sys, termios, time, tty as ttymod, fcntl
binary, path, seconds = sys.argv[1], sys.argv[2], float(sys.argv[3])
image = sys.argv[4] if len(sys.argv) > 4 else None
if image:
    flash_size, expected = int(sys.argv[5], 0), bytes.fromhex(sys.argv[6])
    tries = int(sys.argv[7]) if len(sys.argv) > 7 else 1
    kill_after = float(sys.argv[8]) if len(sys.argv) > 8 else None
fd = os.open(path, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
ttymod.setraw(fd); attrs = termios.tcgetattr(fd); attrs[3] &= ~termios.ECHO; termios.tcsetattr(fd, termios.TCSANOW, attrs)
theirs, ours = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
hi_tty, hi_sock = fcntl.fcntl(fd, fcntl.F_DUPFD, 20), fcntl.fcntl(theirs.fileno(), fcntl.F_DUPFD, 21)
theirs.close(); os.close(fd)
os.dup2(hi_tty, 3); os.dup2(hi_sock, 4); os.close(hi_tty); os.close(hi_sock)
child = subprocess.Popen([binary], pass_fds=(3, 4), env={}, stdin=subprocess.DEVNULL)
os.close(3); os.close(4)
ours.settimeout(0.2); start = time.monotonic()
# companion::Fault, in its order.
FAULTS = ["Image", "Lines", "NoRom", "Chip", "Reply", "Refused", "Mismatch", "Tty"]
def varint(b, i):
    v = s = 0
    while True:
        v |= (b[i] & 0x7f) << s; i += 1
        if b[i - 1] < 0x80: return v, i
        s += 7
def encode(v):
    out = bytearray()
    while True:
        out.append(v & 0x7f | (0x80 if v > 0x7f else 0)); v >>= 7
        if not v: return bytes(out)
def flash(why):
    global tries
    if not image or tries == 0: return
    tries -= 1
    print("       flashing %s: %s" % (image, why))
    file = os.open(image, os.O_RDONLY | os.O_CLOEXEC)
    # Command::Flash { flash_size }: variant 0, then the size.
    socket.send_fds(ours, [b"\0" + encode(flash_size)], [file]); os.close(file)
killed_at = None
while time.monotonic() - start < seconds:
    if killed_at and time.monotonic() >= killed_at:
        child.kill(); print("%6.2f killed it mid-flash" % (time.monotonic() - start)); break
    try:
        d = ours.recv(64)
    except socket.timeout:
        if child.poll() is not None: break
        continue
    if not d: break
    t = time.monotonic() - start
    if d[0] == 0:
        v, i = varint(d, 1); identity = d[i:i + 32]
        print("%6.2f Hello version %d identity %s" % (t, v, identity.hex()))
        if image and identity != expected: flash("another identity")
    elif d[0] == 6:
        print("%6.2f FlashFailed(%s)" % (t, FAULTS[d[1]] if d[1] < len(FAULTS) else d[1]))
    else:
        print("%6.2f %s" % (t, {1: "Up", 2: "Down", 3: "Silent", 4: "Flashing", 5: "Flashed"}.get(d[0], d.hex())))
        if d[0] == 3: flash("silent")
        if d[0] == 4 and image and kill_after is not None: killed_at = time.monotonic() + kill_after
child.kill(); print("companion exit", child.wait())
