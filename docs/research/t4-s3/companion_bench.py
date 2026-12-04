"""Plays PID 1 for the companion binary on the laptop (as `hw/companion.rs` does on the
device): the T4-S3's tty raw as fd 3, a seqpacket socket as fd 4; prints the decoded
reports. Usage: companion_bench.py <qdos-companion> <tty> <seconds>."""
import os, socket, subprocess, sys, termios, time, tty as ttymod
binary, path, seconds = sys.argv[1], sys.argv[2], float(sys.argv[3])
fd = os.open(path, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
ttymod.setraw(fd); attrs = termios.tcgetattr(fd); attrs[3] &= ~termios.ECHO; termios.tcsetattr(fd, termios.TCSANOW, attrs)
theirs, ours = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
import fcntl
hi_tty, hi_sock = fcntl.fcntl(fd, fcntl.F_DUPFD, 20), fcntl.fcntl(theirs.fileno(), fcntl.F_DUPFD, 21)
theirs.close(); os.close(fd)
os.dup2(hi_tty, 3); os.dup2(hi_sock, 4); os.close(hi_tty); os.close(hi_sock)
child = subprocess.Popen([binary], pass_fds=(3, 4), env={}, stdin=subprocess.DEVNULL)
os.close(3); os.close(4)
ours.settimeout(0.2); start = time.monotonic()
def varint(b, i):
    v = s = 0
    while True:
        v |= (b[i] & 0x7f) << s; i += 1
        if b[i - 1] < 0x80: return v, i
        s += 7
while time.monotonic() - start < seconds:
    try:
        d = ours.recv(64)
    except socket.timeout:
        if child.poll() is not None: break
        continue
    if not d: break
    t = time.monotonic() - start
    if d[0] == 0:
        v, i = varint(d, 1)
        print("%6.2f Hello version %d identity %s" % (t, v, d[i:i + 32].hex()))
    else:
        print("%6.2f %s" % (t, {1: "Up", 2: "Down", 3: "Silent"}.get(d[0], d.hex())))
child.kill(); print("companion exit", child.wait())
