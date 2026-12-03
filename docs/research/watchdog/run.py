#!/usr/bin/env python3
"""Runs one mode of the throwaway watchdog init and reports how QEMU ended."""
import subprocess, sys, time, os, select
mode, action, limit = sys.argv[1], sys.argv[2], float(sys.argv[3])
here = os.path.dirname(os.path.abspath(__file__))
log = f"{here}/{mode}-{action}.log"
args = ["qemu-system-x86_64", "-M", "q35", "-cpu", "host", "-enable-kvm", "-m", "256",
        "-kernel", f"{here}/vmlinuz", "-initrd", f"{here}/initrd.cpio",
        "-device", "i6300esb", "-display", "none", "-serial", f"file:{log}",
        "-monitor", "stdio", "-no-reboot",
        "-append", f"console=ttyS0 quiet panic=0 exp={mode}"]
if action != "default":
    args += ["-action", f"watchdog={action}"]
q = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
os.set_blocking(q.stdout.fileno(), False)
start, status, out = time.time(), None, ""
while time.time() - start < limit:
    if q.poll() is not None:
        break
    try:
        q.stdin.write("info status\n"); q.stdin.flush()
    except BrokenPipeError:
        break
    time.sleep(0.5)
    try:
        out += q.stdout.read() or ""
    except TypeError:
        pass
    lines = [l.strip() for l in out.splitlines() if l.startswith("VM status")]
    if lines and lines[-1] != status:
        status = lines[-1]
        print(f"  monitor at {time.time()-start:5.1f} s: {status}")
    if status and "paused" in status:
        break
ended = q.poll()
print(f"  qemu after {time.time()-start:5.1f} s: " + ("still running" if ended is None else f"exited with {ended}"))
if ended is None:
    q.kill(); q.wait()
exp = [l.rstrip() for l in open(log, errors="replace") if "EXP" in l or "atchdog" in l or "panic" in l.lower()]
for l in exp[:8] + (["  ..."] if len(exp) > 14 else []) + exp[-6:] if len(exp) > 14 else exp:
    print("   ", l[:150])
