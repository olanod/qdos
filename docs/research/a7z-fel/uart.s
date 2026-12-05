    .text
_start:
    ldr  x0, =0x02002e00        // UART gates and resets
    ldr  w1, [x0]
    mov  w2, #0x10001           // UART0: gate open, out of reset
    orr  w1, w1, w2
    str  w1, [x0]
    ldr  x0, =0x02000104        // PB8-15 functions
    ldr  w1, [x0]
    and  w1, w1, #0xfffff00f
    mov  w2, #0x220             // PB9, PB10: function 2
    orr  w1, w1, w2
    str  w1, [x0]
    ldr  x0, =0x02000130        // PB0-15 pulls
    ldr  w1, [x0]
    and  w1, w1, #0xffcfffff
    orr  w1, w1, #0x100000      // PB10 pulled up
    str  w1, [x0]
    ldr  x0, =0x02500000        // UART0
    mov  w1, #0x83
    str  w1, [x0, #0x0c]        // LCR: divisor latch, 8N1
    mov  w1, #13
    str  w1, [x0]               // DLL: 24 MHz / 16 / 13
    str  wzr, [x0, #0x04]       // DLH
    mov  w1, #3
    str  w1, [x0, #0x0c]        // LCR: 8N1
    mov  w1, #7
    str  w1, [x0, #0x08]        // FCR: FIFOs on and emptied
    adr  x3, text
next:
    ldrb w1, [x3], #1
    cbz  w1, drain
room:
    ldr  w2, [x0, #0x14]        // LSR
    tbz  w2, #5, room           // until THR is empty
    str  w1, [x0]
    b    next
drain:
    ldr  w2, [x0, #0x14]
    tbz  w2, #6, drain          // until the transmitter is empty
    ldr  x0, =0x60000
    ldr  w1, =0xc0dea641        // the marker: printed
    str  w1, [x0]
    dsb  sy
    ldr  x0, =0x02050008        // srst
    ldr  w1, =0x16aa0001
    str  w1, [x0]
halt:
    b    halt
    .ltorg
text:
    .asciz "qdos: printed by our own AArch64 code on the A733\r\n"
