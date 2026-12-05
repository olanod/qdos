"""Prints a line on the A7Z's console from FEL, and reads it back on the host.

    python3 -I fel_uart.py --read     reads the registers below, writes nothing
    python3 -I fel_uart.py [text]

The ROM leaves UART0 off and prints nothing (research/a7z-stock.md). Through the
read and write stubs, one word at a time, this does what Radxa's U-Boot SPL does for
its console on the A733 (dlan17 tree: `clock_init_uart` in clock_sun50i_h6.c,
`gpio_init` in board.c, sunxi_gpio.h, cpu_sunxi_ncat2.h), then writes the text to
UART0, a DesignWare 16550 with 4-byte registers at 0x02500000 (sun60i-a733.dtsi):

- CCU 0x02002000 + 0x538, the APB UART clock: the 24 MHz crystal, M = N = 1 (0).
- CCU + 0xe00, the UARTs' gates and resets: bit 0 opens UART0's gate, bit 16 takes
  it out of reset.
- PIO 0x02000000, bank B at +0x100 (a virtual port at +0x80 before bank A, 0x80 a
  bank): config register 1 (+0x04) holds PB8-15, 4 bits each, and PB9 (TX) and
  PB10 (RX) go to function 2; pull register 0 (+0x30) holds PB0-15, 2 bits each,
  and PB10 is pulled up (1).
- UART: 8N1 at 115200 from 24 MHz is divisor 13 (0.2 % fast); FIFOs on.

Each register is read and printed before it is written, and only its own bits
change; a clock, gate or pin that does not read back as written stops it before
the UART is touched. The A733 entry of sunxi-tools pull request 258 (its UART
hello world) has the same gate, pin layout, function and UART; it leaves the APB
UART clock as it is. Nothing here runs on the chip on its own: the host writes the
registers word by word, and the ROM's stubs do each access. The console is read through the CH343 on the header (found by its USB ids)
while the text goes out, so the output shows whether it arrived.
"""
import glob, importlib.util, os, select, struct, sys, termios, time, tty

here = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True


def load(name):
    spec = importlib.util.spec_from_file_location(name, os.path.join(here, name + ".py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


fel_mod, reset_mod = load("fel_read32"), load("fel_reset")
require, SCRATCH = fel_mod.require, fel_mod.SCRATCH

UART_CLK, UART_GATE = 0x02002538, 0x02002E00
PB_CFG1, PB_PULL0, PIO_POW_MODE = 0x02000104, 0x02000130, 0x02000040
UART = 0x02500000
THR = DLL = UART + 0x00
DLH = UART + 0x04
FCR = UART + 0x08
LCR = UART + 0x0C
LSR = UART + 0x14
USR = UART + 0x7C

fel_mod.READABLE.update({
    UART_CLK: "APB UART clock", UART_GATE: "UART gates and resets",
    PB_CFG1: "PB8-15 functions", PB_PULL0: "PB0-15 pulls", PIO_POW_MODE: "PIO power mode",
    LCR: "UART0 LCR", LSR: "UART0 LSR", USR: "UART0 USR",
})
WRITABLE = {UART_CLK, UART_GATE, PB_CFG1, PB_PULL0, THR, DLH, FCR, LCR}


def write32(fel, addr, value):
    require(addr in WRITABLE, "write of 0x%x to 0x%x" % (value, addr))
    fel.write(SCRATCH.start, reset_mod.STUB + struct.pack("<II", addr, value))
    fel.exec(SCRATCH.start)


def change(fel, addr, mask, bits):
    """Sets the bits `mask` of `addr` to `bits`, prints before and after, and stops
    unless they read back."""
    old = fel.read32(addr)
    write32(fel, addr, old & ~mask | bits)
    new = fel.read32(addr)
    print("0x%08x %-22s 0x%08x -> 0x%08x" % (addr, fel_mod.READABLE[addr], old, new))
    require(new & mask == bits, "0x%x did not take 0x%x" % (addr, bits))


def console():
    for t in glob.glob("/sys/class/tty/ttyACM*"):
        d = os.path.realpath(t + "/device/..")
        try:
            if open(d + "/idVendor").read().strip() == "1a86" and open(d + "/idProduct").read().strip() == "55d3":
                return "/dev/" + os.path.basename(t)
        except OSError:
            pass
    sys.exit("no CH343 on USB")


def main(text):
    path = console()
    fd = os.open(path, os.O_RDONLY | os.O_NOCTTY | os.O_NONBLOCK)
    tty.setraw(fd)
    attrs = termios.tcgetattr(fd)
    attrs[4] = attrs[5] = termios.B115200
    termios.tcsetattr(fd, termios.TCSANOW, attrs)
    termios.tcflush(fd, termios.TCIFLUSH)
    fel = fel_mod.Fel()
    try:
        require(struct.unpack_from("<I", fel.version(), 8)[0] == 0x00190300, "not an A733")
        if text is None:
            for addr in (PIO_POW_MODE, UART_CLK, UART_GATE, PB_CFG1, PB_PULL0):
                print("0x%08x %-22s 0x%08x" % (addr, fel_mod.READABLE[addr], fel.read32(addr)))
            return
        print("0x%08x %-22s 0x%08x" % (PIO_POW_MODE, "PIO power mode", fel.read32(PIO_POW_MODE)))
        change(fel, UART_CLK, 0xFFFFFFFF, 0)
        change(fel, UART_GATE, 1 << 16 | 1, 1 << 16 | 1)
        change(fel, PB_CFG1, 0xFF << 4, 0x22 << 4)
        change(fel, PB_PULL0, 3 << 20, 1 << 20)
        print("UART0 USR 0x%x LSR 0x%x" % (fel.read32(USR), fel.read32(LSR)))
        write32(fel, LCR, 0x83)  # divisor latch, 8N1
        require(fel.read32(LCR) == 0x83, "LCR did not take 0x83 (busy?)")
        write32(fel, DLL, 13)
        write32(fel, DLH, 0)
        write32(fel, LCR, 0x03)
        write32(fel, FCR, 0x07)  # FIFOs on and emptied
        print("UART0 LCR 0x%x LSR 0x%x" % (fel.read32(LCR), fel.read32(LSR)))
        for byte in text.encode() + b"\r\n":
            deadline = time.monotonic() + 1
            while not fel.read32(LSR) & 0x20:  # THR empty
                require(time.monotonic() < deadline, "the UART does not take bytes")
            write32(fel, THR, byte)
    finally:
        fel.close()
    if text is None:
        os.close(fd)
        return
    got, end = b"", time.monotonic() + 1
    while time.monotonic() < end:
        if select.select([fd], [], [], 0.1)[0]:
            got += os.read(fd, 4096)
    os.close(fd)
    print("%s read: %r" % (path, got))
    print("arrived" if (text.encode() + b"\r\n") in got else "NOT arrived")


if __name__ == "__main__":
    arg = sys.argv[1] if len(sys.argv) > 1 else "qdos: our first words on the A7Z's console, through FEL"
    main(None if arg == "--read" else arg)
