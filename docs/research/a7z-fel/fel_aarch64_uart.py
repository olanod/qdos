"""Our own AArch64 code prints on the A7Z's console, started from FEL.

    python3 -I fel_aarch64_uart.py

`uart.s` beside this, assembled with `llvm-mc -triple=aarch64` and checked with
`llvm-objdump` (PROGRAM below is its `.text`), does on its own what `fel_uart.py`
did through the ROM's stubs: opens UART0's gate and reset, puts PB9 and PB10 on it
with PB10 pulled up, sets 115200 8N1 from the 24 MHz crystal, sends TEXT, waits for
the transmitter to empty, stores MARKER at 0x60000 and resets through `srst`, which
brings the board back into FEL. It is entered as `fel_aarch64.py` enters its
program: RVBAR takes 0x60100, then RMR the AArch64 and reset-request bits.

It refuses to start unless UART0's gate and reset read 0, as the ROM leaves them
after a reset: then the line can only come from the program. The console is read
through the CH343 on the header while the board resets.
"""
import importlib.util, os, select, struct, sys, time

here = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True


def load(name):
    spec = importlib.util.spec_from_file_location(name, os.path.join(here, name + ".py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


reset, entry, uart = load("fel_reset"), load("fel_aarch64"), load("fel_uart")
# fel_uart's client, which may read its registers.
fel_mod = uart.fel_mod
require, SCRATCH = fel_mod.require, fel_mod.SCRATCH

MARKER_AT, ENTRY, MARKER = entry.MARKER_AT, entry.ENTRY, 0xC0DEA641
TEXT = b"qdos: printed by our own AArch64 code on the A733\r\n"
PROGRAM = bytes.fromhex(
    "80050058010040b9e28300322100022a010000b920050058010040b9215c1412"
    "024480522100022a010000b9a0040058010040b921740a1221000c32010000b9"
    "004aa0d261108052010c00b9a1018052010000b91f0400b961008052010c00b9"
    "e1008052010800b9a303001061144038a1000034021440b9e2ff2f36010000b9"
    "fbffff17021440b9e2ff3736c000a0d2c1010018010000b99f3f03d5a0010058"
    "c1010018010000b90000001400000000002e0002000000000401000200000000"
    "300100020000000041a6dec00000000008000502000000000100aa1671646f73"
    "3a207072696e746564206279206f7572206f776e204141726368363420636f64"
    "65206f6e2074686520413733330d0a00"
)
require(PROGRAM.endswith(TEXT + b"\0"), "the program's text")
SRAM = range(MARKER_AT, ENTRY + 0x200)


def main():
    import termios, tty
    path = uart.console()
    fd = os.open(path, os.O_RDONLY | os.O_NOCTTY | os.O_NONBLOCK)
    tty.setraw(fd)
    attrs = termios.tcgetattr(fd)
    attrs[4] = attrs[5] = termios.B115200
    termios.tcsetattr(fd, termios.TCSANOW, attrs)
    termios.tcflush(fd, termios.TCIFLUSH)
    fel = fel_mod.Fel()
    fel.writable.append(SRAM)
    try:
        require(struct.unpack_from("<I", fel.version(), 8)[0] == 0x00190300, "not an A733")
        gate = fel.read32(uart.UART_GATE)
        require(gate == 0, "UART0 is already set up (0x%x): reset into FEL first (fel_reset.py now)" % gate)
        fel.write(MARKER_AT, bytes(16))
        fel.write(ENTRY, PROGRAM)
        require(fel.read(ENTRY, len(PROGRAM)) == PROGRAM, "the program did not read back")
        before = reset.devices()
        print("program at 0x%x (%d bytes), UART0 off; before: %s" % (ENTRY, len(PROGRAM), sorted(before)))
        fel.write(SCRATCH.start, entry.THUNK)
        fel.request(fel_mod.FEL_EXEC, SCRATCH.start)
        try:
            fel.status()
            print("exec answered")
        except Exception as e:
            print("exec: no status (%s)" % e)
    finally:
        try:
            fel.close()
        except OSError as e:
            print("close:", e)
    reset.watch(before, 10)
    got = b""
    while select.select([fd], [], [], 0.2)[0]:
        got += os.read(fd, 4096)
    os.close(fd)
    print("%s read: %r" % (path, got))
    time.sleep(0.5)
    fel = fel_mod.Fel()
    try:
        word = struct.unpack("<4I", fel.read(MARKER_AT, 16))[0]
        print("0x%x = 0x%08x" % (MARKER_AT, word))
    finally:
        fel.close()
    print("printed by the program" if TEXT in got and word == MARKER else "NOT shown")


if __name__ == "__main__":
    main()
