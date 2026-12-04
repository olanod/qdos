"""Runs 64-bit code of ours on the A733, seen with no serial console.

    python3 -I fel_aarch64.py

1. Clears 16 bytes of SRAM A2 at MARKER_AT, which a watchdog reset leaves as it is
   (seen 2026-12-04), and writes an AArch64 program at ENTRY: it stores MARKER at
   MARKER_AT, then writes the software-reset register.
2. Asks for a warm reset into AArch64 at ENTRY, with sunxi-tools' `aw_rmr_request`
   thunk (fel.c): RVBAR (0x08001004 for the A733, PR #223) takes ENTRY, then RMR the
   AA64 and reset-request bits.
3. Waits for the board to come back in FEL and reads MARKER_AT. MARKER there means the
   64-bit program ran; any other value means it did not.

If the program never runs, the board stays in a wfi loop until it is power-cycled.
Every word below was disassembled with llvm-mc before the first run.
"""
import importlib.util, os, struct, sys, time

here = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True


def load(name):
    spec = importlib.util.spec_from_file_location(name, os.path.join(here, name + ".py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


fel_mod, reset = load("fel_read32"), load("fel_reset")
require, SCRATCH = fel_mod.require, fel_mod.SCRATCH

RVBAR = 0x08001004
MARKER_AT, ENTRY, MARKER = 0x60000, 0x60100, 0xC0DEA640
SRAM = range(MARKER_AT, MARKER_AT + 0x200)

PROGRAM = struct.pack(
    "<8I4I",
    0x18000100,  # ldr w0, +0x20      MARKER_AT
    0x18000101,  # ldr w1, +0x20      MARKER
    0xB9000001,  # str w1, [x0]
    0xD5033F9F,  # dsb sy
    0x180000C0,  # ldr w0, +0x18      srst
    0x180000C1,  # ldr w1, +0x18      its key and bit
    0xB9000001,  # str w1, [x0]
    0x14000000,  # b .
    MARKER_AT, MARKER, *reset.MODES["now"][0],
)
RMR_MODE = 1 << 1 | 1  # reset request, AArch64
THUNK = struct.pack(
    "<12I3I",
    0xE59F0028,  # ldr r0, [pc, #40]   RVBAR
    0xE59F1028,  # ldr r1, [pc, #40]   ENTRY
    0xE5801000,  # str r1, [r0]
    0xF57FF04F,  # dsb sy
    0xF57FF06F,  # isb sy
    0xE59F101C,  # ldr r1, [pc, #28]   RMR_MODE
    0xEE1C0F50,  # mrc p15, 0, r0, c12, c0, 2
    0xE1800001,  # orr r0, r0, r1
    0xEE0C0F50,  # mcr p15, 0, r0, c12, c0, 2
    0xF57FF06F,  # isb sy
    0xE320F003,  # wfi
    0xEAFFFFFD,  # b <wfi>
    RVBAR, ENTRY, RMR_MODE,
)


def main():
    fel = fel_mod.Fel()
    fel.writable.append(SRAM)
    try:
        require(struct.unpack_from("<I", fel.version(), 8)[0] == 0x00190300, "not an A733")
        fel.write(MARKER_AT, bytes(16))
        fel.write(ENTRY, PROGRAM)
        require(fel.read(ENTRY, len(PROGRAM)) == PROGRAM, "the program did not read back")
        require(fel.read(MARKER_AT, 16) == bytes(16), "the marker was not cleared")
        before = reset.devices()
        print("program at 0x%x, marker cleared; before: %s" % (ENTRY, sorted(before)))
        fel.write(SCRATCH.start, THUNK)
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
    reset.watch(before, 20)
    time.sleep(0.5)
    fel = fel_mod.Fel()
    try:
        word = struct.unpack("<4I", fel.read(MARKER_AT, 16))[0]
        print("0x%x = 0x%08x: %s" % (MARKER_AT, word, "the 64-bit program ran" if word == MARKER else "it did not run"))
    finally:
        fel.close()


if __name__ == "__main__":
    main()
