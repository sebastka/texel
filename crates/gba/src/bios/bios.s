@ What Texel runs in place of the console's own BIOS when the player has none:
@ the calls games make (SWI) and the interrupts' entry. Written for Texel from
@ the public descriptions of what each call does; nothing of Nintendo's.
@
@ It is code for the processor rather than part of the emulator so that calls
@ take about the time they take on the console, and so that interrupts and
@ copies come in the middle of them as they do there.
@
@ bios.bin is made from it by build.sh.

    .syntax unified
    .cpu arm7tdmi
    .arm
    .text

    .equ IO, 0x04000000

@ The vectors.
    b reset
    b leave             @ an opcode that does not exist
    b call
    b leave
    b leave
    b leave
    b interrupt
    b leave

leave:
    movs pc, lr

reset:
    mov r0, #0xDF
    msr cpsr_cxsf, r0
    b soft_reset

@ What games read from the BIOS is the last word the processor fetched there.
@ Some know what it is after the start, in an interrupt and after a call: the
@ addresses marked below, and what stands there, are the console's.
@ What a call is for. (Nothing below may move: save states are made while games
@ wait in here.)
find:
    cmp r12, #(table_end - table) / 4
    movhs r12, #(table_end - table) / 4 - 1
    adr r11, table
    ldr r12, [r11, r12, lsl #2]
    mrs r11, spsr
    stmfd sp!, {r11}
    @ The caller's interrupts stay as they were; its stack is used.
    and r11, r11, #0x80
    orr r11, r11, #0x1F
    msr cpsr_cxsf, r11
    stmfd sp!, {r2, lr}
    b start

    .org 0xE4
    .word 0xE129F000    @ after the start

    .org 0x128
interrupt:
    stmfd sp!, {r0-r3, r12, lr}
    mov r0, #IO
    adr lr, 1f
    ldr pc, [r0, #-4]   @ the game's handler, at 03007FFC (by its mirror)
1:  ldmfd sp!, {r0-r3, r12, lr}
    .org 0x13C
    subs pc, lr, #4     @ seen in an interrupt

    .org 0x140
call:
    stmfd sp!, {r11, r12, lr}
    ldrb r12, [lr, #-2] @ seen after an interrupt: the call's number
    b find
    .org 0x164
start:
    nop                 @ (A call takes as long as with the console's own.)
    adr lr, 1f
    bx r12
1:  nop                 @ (here: an interrupt that ends a wait shows it)
    ldmfd sp!, {r2, lr}
    nop
waited:
    nop
    b 2f
    .org 0x188
done:
    movs pc, lr
    nop
    .word 0xE3A02004    @ seen after a call

    nop
2:  nop
    mov r12, #0xD3
    msr cpsr_cxsf, r12
    ldmfd sp!, {r11}
    msr spsr_cxsf, r11
    ldmfd sp!, {r11, r12, lr}
    b done

table:
    .word soft_reset, ram_reset, halt, stop
    .word wait_for, wait_for_vblank, div, div_arm
    .word sqrt, arctan, arctan2, cpu_set
    .word cpu_fast_set, checksum, bg_affine, obj_affine
    .word bit_unpack, lz_bytes, lz_halves, huffman
    .word runs_bytes, runs_halves, diff_bytes, diff_bytes_halves
    .word diff_halves, sound_bias, sound_init, sound_mode
    .word sound_main, sound_vsync, sound_clear, midi_frequency
    .word nothing, nothing, nothing, nothing
    .word nothing, send_game, hard_reset, custom_halt
    .word sound_vsync_off, sound_vsync_on, sound_jumps
    .word nothing
table_end:

nothing:
    bx lr

@ 00: starts the game again, or what it loaded in the large memory.
hard_reset:
    mov r0, #0xD3
    msr cpsr_cxsf, r0
    ldr sp, =0x03007FE0
    mov r0, #0xFF
    bl ram_reset
soft_reset:
    mov r0, #IO
    mov r1, #0
    strb r1, [r0, #0x208]
    ldr r2, =0x03007FFA
    ldrb r3, [r2]
    ldr r1, =0x03007E00
    mov r2, #0
    mov r0, #0x80
1:  str r2, [r1], #4
    subs r0, r0, #1
    bne 1b
    mov r0, #0xD2
    msr cpsr_cxsf, r0
    ldr sp, =0x03007FA0
    mov lr, #0
    msr spsr_cxsf, lr
    mov r0, #0xD3
    msr cpsr_cxsf, r0
    ldr sp, =0x03007FE0
    mov lr, #0
    msr spsr_cxsf, lr
    mov r0, #0x1F
    msr cpsr_cxsf, r0
    ldr sp, =0x03007F00
    cmp r3, #0
    moveq lr, #0x08000000
    movne lr, #0x02000000
    mov r0, #0
    mov r1, #0
    mov r3, #0
    mov r4, #0
    mov r5, #0
    mov r6, #0
    mov r7, #0
    mov r8, #0
    mov r9, #0
    mov r10, #0
    mov r11, #0
    mov r12, #0
    bx lr

@ 01: clears the memories and registers chosen in r0.
ram_reset:
    stmfd sp!, {r2, r4-r11, lr}
    mov r4, r0
    mov r5, #IO
    mov r0, #0x80
    strh r0, [r5]
    @ The registers first: no interrupt may come once its handler is cleared.
    mov r6, #0
    tst r4, #0x80
    beq 3f
    add r0, r5, #4      @ (DISPSTAT to BLDY)
    mov r1, #0x54
    bl clear_halves
    add r0, r5, #0xB0
    mov r1, #0x60
    bl clear_halves
    add r0, r5, #0x200
    mov r1, #0x0C
    bl clear_halves
    add r1, r5, #0x200
    mvn r0, #0
    strh r0, [r1, #2]
    mov r0, #0x100
    strh r0, [r5, #0x20]
    strh r0, [r5, #0x26]
    strh r0, [r5, #0x30]
    strh r0, [r5, #0x36]
3:  tst r4, #0x20
    beq 4f
    add r0, r5, #0x110
    add r0, r0, #0x10
    mov r1, #0x10
    bl clear_halves
    add r1, r5, #0x100
    mov r0, #0x8000
    strh r0, [r1, #0x34]
    add r0, r5, #0x140
    strh r6, [r0]
    strh r6, [r0, #0x10]
    strh r6, [r0, #0x12]
    strh r6, [r0, #0x14]
    strh r6, [r0, #0x16]
4:  tst r4, #0x40
    beq 5f
    strb r6, [r5, #0x84]
    mov r0, #0x80
    strb r0, [r5, #0x84]
    str r6, [r5, #0x80]
    mov r0, #0x80
    strb r0, [r5, #0x84]
    strh r6, [r5, #0x70]
    add r0, r5, #0x90
    mov r1, #0x10
    bl clear_halves
    mov r0, #0x40
    strb r0, [r5, #0x70]
    add r0, r5, #0x90
    mov r1, #0x10
    bl clear_halves
    strb r6, [r5, #0x70]
    strb r6, [r5, #0x84]
    mov r0, #0x880000
    add r0, r0, #0x0E
    str r0, [r5, #0x80]
    mov r0, #0x200
    strh r0, [r5, #0x88]
5:  tst r4, #0x01
    movne r0, #0x02000000
    movne r1, #0x40000
    blne clear
    tst r4, #0x02
    movne r0, #0x03000000
    movne r1, #0x7E00
    blne clear
    tst r4, #0x04
    movne r0, #0x05000000
    movne r1, #0x400
    blne clear
    tst r4, #0x08
    movne r0, #0x06000000
    movne r1, #0x18000
    blne clear
    tst r4, #0x10
    movne r0, #0x07000000
    movne r1, #0x400
    blne clear
    ldmfd sp!, {r2, r4-r11, lr}
    bx lr

@ r1 bytes at r0, 32 at a time.
clear:
    mov r2, #0
    mov r3, #0
    mov r6, #0
    mov r7, #0
    mov r8, #0
    mov r9, #0
    mov r10, #0
    mov r11, #0
1:  stmia r0!, {r2, r3, r6-r11}
    subs r1, r1, #32
    bgt 1b
    bx lr

clear_halves:
    strh r6, [r0], #2
    subs r1, r1, #2
    bne clear_halves
    bx lr

    .ltorg

@ 02, 03, 27: the processor waits.
halt:
    mov r2, #0
    b custom_halt
stop:
    mov r2, #0x80
custom_halt:
    mov r12, #IO
    strb r2, [r12, #0x301]
    bx lr

@ 04, 05: until the game's handler noted one of r1's interrupts at 03007FF8;
@ r0: not one from before.
@ (As it was: save states may be in there. See `wait_for`.)
wait_vblank:
    mov r0, #1
    mov r1, #1
wait_interrupt:
    stmfd sp!, {r4, r5, lr}
    mov r5, r0
    mov r3, #0
    mov r4, #1
    mov r12, #IO
    bl 2f
    cmp r5, #0
    bne 1f
    cmp r0, #0
    bne 3f
1:  strb r3, [r12, #0x301]
    bl 2f
    cmp r0, #0
    beq 1b
3:  ldmfd sp!, {r4, r5, lr}
    bx lr
2:  @ Which there are, which are then no more.
    strb r3, [r12, #0x208]
    ldrh r2, [r12, #-8]
    and r0, r1, r2
    bic r2, r2, r0
    strh r2, [r12, #-8]
    strb r4, [r12, #0x208]
    bx lr

@ 06, 07: r0 / r1, or the other way round. r0: the result, r1: what is left,
@ r3: the result without its sign.
div_arm:
    mov r3, r0
    mov r0, r1
    mov r1, r3
div:
    @ r12: the signs, of r0 in bit 31 and of the result in bit 30.
    eor r12, r0, r1
    mov r12, r12, lsr #1
    and r3, r0, #0x80000000
    orr r12, r12, r3
    cmp r0, #0
    rsbmi r0, r0, #0
    cmp r1, #0
    rsbmi r1, r1, #0
    moveq r3, #1        @ By 0, the console never ends for more than 1; here
    moveq r1, r0        @ 1 comes out.
    beq 3f
    mov r2, r1
    cmp r2, r0, lsr #1
1:  movls r2, r2, lsl #1
    cmpls r2, r0, lsr #1
    bls 1b
    mov r3, #0
2:  cmp r0, r2
    adc r3, r3, r3
    subcs r0, r0, r2
    cmp r2, r1
    mov r2, r2, lsr #1
    bhi 2b
    mov r1, r0
3:  movs r12, r12, lsl #1
    rsbcs r1, r1, #0
    mov r0, r3
    rsbmi r0, r0, #0
    bx lr

@ 08
sqrt:
    stmfd sp!, {r4, lr}
    mov r1, r0
    mov r0, #0
    mov r3, #0x40000000
1:  cmp r3, r1
    movhi r3, r3, lsr #2
    bhi 1b
2:  cmp r3, #0
    beq 3f
    add r4, r0, r3
    cmp r1, r4
    mov r0, r0, lsr #1
    subhs r1, r1, r4
    addhs r0, r0, r3
    mov r3, r3, lsr #2
    b 2b
3:  ldmfd sp!, {r4, lr}
    bx lr

@ 09: r0 = tan, 14 bits after the point.
arctan:
    mul r1, r0, r0
    mov r1, r1, asr #14
    rsb r1, r1, #0
    mov r3, #0xA9
    adr r12, arctan_terms
1:  mul r3, r1, r3
    ldr r2, [r12], #4
    add r3, r2, r3, asr #14
    cmp r2, #0xA200
    blt 1b
    mul r0, r3, r0
    mov r0, r0, asr #16
    bx lr
arctan_terms:
    .word 0x390, 0x91C, 0xFB6, 0x16AA, 0x2081, 0x3651, 0xA2F9

@ 0A: r0 = x, r1 = y; the whole circle is 10000h.
arctan2:
    stmfd sp!, {r4-r6, lr}
    mov r4, r0
    mov r5, r1
    cmp r5, #0
    bne 1f
    cmp r4, #0
    movge r0, #0
    movlt r0, #0x8000
    b 9f
1:  cmp r4, #0
    bne 2f
    cmp r5, #0
    movge r0, #0x4000
    movlt r0, #0xC000
    b 9f
2:  @ Which of the two is the longer way.
    movs r2, r4
    rsbmi r2, r2, #0
    movs r3, r5
    rsbmi r3, r3, #0
    cmp r2, r3
    bgt 5f
    blt 6f
    cmp r5, #0
    bgt 5f
    cmp r4, #0
    blt 6f
5:  @ y / x
    mov r0, r5, lsl #14
    mov r1, r4
    bl div
    bl arctan
    cmp r4, #0
    addlt r0, r0, #0x8000
    b 9f
6:  @ x / y
    mov r0, r4, lsl #14
    mov r1, r5
    bl div
    bl arctan
    cmp r5, #0
    rsbgt r0, r0, #0x4000
    rsblt r0, r0, #0xC000
9:  mov r0, r0, lsl #16
    mov r0, r0, lsr #16
    mov r3, #0x170
    ldmfd sp!, {r4-r6, lr}
    bx lr

@ 0B: copies or fills r2's count, by halves or words. Nothing is read from the
@ BIOS itself.
cpu_set:
    stmfd sp!, {r4-r6, lr}
    mov r3, r2, lsl #11
    movs r3, r3, lsr #11
    beq 9f
    tst r0, #0x0E000000
    beq 9f
    tst r2, #0x04000000
    beq 5f
    add r4, r0, r3, lsl #2
    tst r4, #0x0E000000
    beq 9f
    tst r2, #0x01000000
    bne 3f
1:  ldmia r0!, {r4}
    stmia r1!, {r4}
    subs r3, r3, #1
    bgt 1b
    b 9f
3:  ldmia r0!, {r4}
4:  stmia r1!, {r4}
    subs r3, r3, #1
    bgt 4b
    b 9f
5:  add r4, r0, r3, lsl #1
    tst r4, #0x0E000000
    beq 9f
    mov r5, r1
    tst r2, #0x01000000
    bne 7f
    mov r6, r0
6:  ldrh r4, [r6], #2
    strh r4, [r5], #2
    subs r3, r3, #1
    bgt 6b
    b 9f
7:  ldrh r4, [r0]
8:  strh r4, [r5], #2
    subs r3, r3, #1
    bgt 8b
9:  mov r3, #0x170
    ldmfd sp!, {r4-r6, lr}
    bx lr

@ 0C: words, 8 at a time.
cpu_fast_set:
    stmfd sp!, {r4-r10, lr}
    mov r10, r2, lsl #11
    movs r10, r10, lsr #11
    beq 9f
    add r12, r0, r10, lsl #2
    tst r0, #0x0E000000
    tstne r12, #0x0E000000
    beq 9f
    tst r2, #0x01000000
    bne 3f
1:  ldmia r0!, {r3-r9, r12}
    stmia r1!, {r3-r9, r12}
    subs r10, r10, #8
    bgt 1b
    b 9f
3:  ldr r3, [r0]
    mov r4, r3
    mov r5, r3
    mov r6, r3
    mov r7, r3
    mov r8, r3
    mov r9, r3
    mov r12, r3
4:  stmia r1!, {r3-r9, r12}
    subs r10, r10, #8
    bgt 4b
9:  ldmfd sp!, {r4-r10, lr}
    bx lr

@ 0D: what the Game Boy Advance's gives (games tell it from a Nintendo DS).
checksum:
    ldr r0, =0xBAAE187F
    mov r1, #1
    mov r3, #0x4000
    bx lr

@ r8 = sin, r9 = cos of r7, an angle whose whole circle is 10000h.
sine:
    mov r7, r7, lsl #16
    mov r7, r7, lsr #24
    ldr r12, =sines
    add r9, r7, #64
    and r9, r9, #0xFF
    mov r9, r9, lsl #1
    ldrsh r9, [r12, r9]
    mov r8, r7, lsl #1
    ldrsh r8, [r12, r8]
    bx lr

@ 0E: from r0 to r1, r2 of them.
bg_affine:
    stmfd sp!, {r4-r11, lr}
1:  cmp r2, #0
    ble 9f
    ldrh r7, [r0, #16]
    bl sine
    ldrsh r10, [r0, #12]
    ldrsh r11, [r0, #14]
    mul r3, r10, r9
    mov r3, r3, asr #14     @ A
    mul r4, r10, r8
    mov r4, r4, asr #14     @ -B
    mul r5, r11, r8
    mov r5, r5, asr #14     @ C
    mul r6, r11, r9
    mov r6, r6, asr #14     @ D
    ldrsh r10, [r0, #8]
    ldrsh r11, [r0, #10]
    ldr r12, [r0]
    mul r7, r3, r10
    sub r12, r12, r7
    mla r12, r4, r11, r12
    str r12, [r1, #8]
    ldr r12, [r0, #4]
    mul r7, r5, r10
    sub r12, r12, r7
    mul r7, r6, r11
    sub r12, r12, r7
    str r12, [r1, #12]
    rsb r4, r4, #0
    strh r3, [r1]
    strh r4, [r1, #2]
    strh r5, [r1, #4]
    strh r6, [r1, #6]
    add r0, r0, #20
    add r1, r1, #16
    sub r2, r2, #1
    b 1b
9:  ldmfd sp!, {r4-r11, lr}
    bx lr

@ 0F: the same without the centres; r3: bytes from one result to the next.
obj_affine:
    stmfd sp!, {r4-r11, lr}
1:  subs r2, r2, #1
    blt 9f
    ldrh r7, [r0, #4]
    bl sine
    ldrsh r10, [r0]
    ldrsh r11, [r0, #2]
    mul r4, r10, r9
    mov r4, r4, asr #14
    strh r4, [r1], r3
    mul r4, r10, r8
    mov r4, r4, asr #14
    rsb r4, r4, #0
    strh r4, [r1], r3
    mul r4, r11, r8
    mov r4, r4, asr #14
    strh r4, [r1], r3
    mul r4, r11, r9
    mov r4, r4, asr #14
    strh r4, [r1], r3
    add r0, r0, #8
    b 1b
9:  ldmfd sp!, {r4-r11, lr}
    bx lr

@ 10: makes values of 1, 2, 4 or 8 bits wider; written by words.
bit_unpack:
    stmfd sp!, {r4-r11, lr}
    tst r0, #0x0E000000
    beq 9f
    ldrh r3, [r2]           @ bytes
    ldrb r4, [r2, #2]       @ from
    ldrb r5, [r2, #3]       @ to
    ldr r6, [r2, #4]        @ what is added
    mov r7, #0              @ the word
    mov r8, #0              @ its bits
    mvn r12, #0
    mvn r12, r12, lsl r4
1:  subs r3, r3, #1
    blt 9f
    ldrb r9, [r0], #1
    mov r10, #8
2:  ands r11, r9, r12
    tsteq r6, #0x80000000   @ (to zeros as well)
    bicne r14, r6, #0x80000000
    addne r11, r11, r14
    orr r7, r7, r11, lsl r8
    add r8, r8, r5
    cmp r8, #32
    strhs r7, [r1], #4
    movhs r7, #0
    movhs r8, #0
    mov r9, r9, lsr r4
    subs r10, r10, r4
    bgt 2b
    b 1b
9:  ldmfd sp!, {r4-r11, lr}
    bx lr

@ The size of packed data at r0, in r2; equal: nothing to do, as when it
@ starts or ends in the BIOS.
packed_size:
    ldr r2, [r0], #4
packed_range:
    mov r3, r2, lsl #3
    add r3, r0, r3, lsr #11
    tst r0, #0x0E000000
    tstne r3, #0x0E000000
    bxeq lr
    movs r2, r2, lsr #8
    bx lr

@ 11: each run is written whole, even past the size.
lz_bytes:
    stmfd sp!, {r4-r6, lr}
    bl packed_size
    beq 9f
1:  ldrb r3, [r0], #1
    mov r4, #8
2:  tst r3, #0x80
    bne 4f
    ldrb r5, [r0], #1
    strb r5, [r1], #1
    subs r2, r2, #1
3:  ble 9f
    mov r3, r3, lsl #1
    subs r4, r4, #1
    bne 2b
    b 1b
4:  ldrb r5, [r0], #1
    ldrb r6, [r0], #1
    orr r6, r6, r5, lsl #8
    mov r5, r5, lsr #4
    add r5, r5, #3          @ how many
    sub r2, r2, r5
    bic r6, r6, #0xF000
    add r6, r6, #1
    sub r6, r1, r6          @ from where
5:  ldrb r12, [r6], #1
    strb r12, [r1], #1
    subs r5, r5, #1
    bne 5b
    cmp r2, #0
    b 3b
9:  mov r3, #0
    ldmfd sp!, {r4-r6, lr}
    bx lr

@ 12: written by halves, as video memory needs.
lz_halves:
    stmfd sp!, {r4-r8, lr}
    bl packed_size
    beq 9f
    mov r7, #0              @ the half being made
    mov r8, #0              @ its bits
1:  ldrb r3, [r0], #1
    mov r4, #8
2:  tst r3, #0x80
    bne 4f
    ldrb r5, [r0], #1
    orr r7, r7, r5, lsl r8
    eors r8, r8, #8
    strheq r7, [r1], #2
    moveq r7, #0
    subs r2, r2, #1
3:  ble 9f
    mov r3, r3, lsl #1
    subs r4, r4, #1
    bne 2b
    b 1b
4:  ldrb r5, [r0], #1
    ldrb r6, [r0], #1
    orr r6, r6, r5, lsl #8
    mov r5, r5, lsr #4
    add r5, r5, #3
    sub r2, r2, r5
    bic r6, r6, #0xF000
    add r6, r6, #1
    add r12, r1, r8, lsr #3
    sub r6, r12, r6
5:  ldrb r12, [r6], #1
    orr r7, r7, r12, lsl r8
    eors r8, r8, #8
    strheq r7, [r1], #2
    moveq r7, #0
    subs r5, r5, #1
    bne 5b
    cmp r2, #0
    b 3b
9:  ldmfd sp!, {r4-r8, lr}
    bx lr

@ 13: written by words.
huffman:
    stmfd sp!, {r4-r11, lr}
    tst r0, #0x0E000000
    beq 9f
    ldr r2, [r0], #4
    and r4, r2, #0xF        @ bits of a value
    movs r2, r2, lsr #8
    beq 9f
    ldrb r3, [r0]
    add r5, r0, #1          @ the tree's root
    add r0, r0, r3, lsl #1
    add r0, r0, #2          @ the data
    mov r6, #0              @ the word being made
    mov r7, #0              @ its bits
    ldrb r9, [r5]           @ the present node
    mov r8, r5              @ and where it is
1:  ldr r10, [r0], #4
    mov r11, #32
2:  @ Its two children: behind it, by its offset.
    and r12, r9, #0x3F
    bic r3, r8, #1
    add r3, r3, r12, lsl #1
    add r3, r3, #2
    movs r10, r10, lsl #1
    addcs r3, r3, #1
    movcc r12, #0x80
    movcs r12, #0x40
    tst r9, r12
    mov r8, r3
    ldrb r9, [r8]
    beq 4f
    @ A value.
    orr r6, r6, r9, lsl r7
    add r7, r7, r4
    mov r8, r5
    ldrb r9, [r5]
    cmp r7, #32
    blt 4f
    str r6, [r1], #4
    mov r6, #0
    mov r7, #0
    subs r2, r2, #4
    ble 9f
4:  subs r11, r11, #1
    bne 2b
    b 1b
9:  ldmfd sp!, {r4-r11, lr}
    bx lr

@ 14
runs_bytes:
    stmfd sp!, {r4, lr}
    ldmia r0!, {r2}
    bl packed_range
    beq 9f
1:  ldrb r3, [r0], #1
    tst r3, #0x80
    and r3, r3, #0x7F
    bne 3f
    add r3, r3, #1
    sub r2, r2, r3
2:  ldrb r4, [r0], #1
    strb r4, [r1], #1
    subs r3, r3, #1
    bne 2b
    cmp r2, #0
    bgt 1b
    b 9f
3:  add r3, r3, #3
    sub r2, r2, r3
    ldrb r4, [r0], #1
4:  strb r4, [r1], #1
    subs r3, r3, #1
    bne 4b
    cmp r2, #0
    bgt 1b
9:  mov r3, #0x170
    ldmfd sp!, {r4, lr}
    bx lr

@ 15
runs_halves:
    stmfd sp!, {r4-r6, lr}
    ldmia r0!, {r2}
    bl packed_range
    beq 9f
    mov r5, #0
    mov r6, #0
1:  ldrb r3, [r0], #1
    tst r3, #0x80
    and r3, r3, #0x7F
    bne 3f
    add r3, r3, #1
    sub r2, r2, r3
2:  ldrb r4, [r0], #1
    orr r5, r5, r4, lsl r6
    eors r6, r6, #8
    strheq r5, [r1], #2
    moveq r5, #0
    subs r3, r3, #1
    bne 2b
    cmp r2, #0
    bgt 1b
    b 9f
3:  add r3, r3, #3
    sub r2, r2, r3
    ldrb r4, [r0], #1
4:  orr r5, r5, r4, lsl r6
    eors r6, r6, #8
    strheq r5, [r1], #2
    moveq r5, #0
    subs r3, r3, #1
    bne 4b
    cmp r2, #0
    bgt 1b
9:  mov r3, #0x170
    ldmfd sp!, {r4-r6, lr}
    bx lr

@ 16
diff_bytes:
    stmfd sp!, {r4, lr}
    bl packed_size
    beq 9f
    mov r3, #0
1:  ldrb r4, [r0], #1
    add r3, r3, r4
    strb r3, [r1], #1
    subs r2, r2, #1
    bne 1b
9:  ldmfd sp!, {r4, lr}
    bx lr

@ 17
diff_bytes_halves:
    stmfd sp!, {r4-r6, lr}
    bl packed_size
    beq 9f
    mov r3, #0
    mov r5, #0
    mov r6, #0
1:  ldrb r4, [r0], #1
    add r3, r3, r4
    and r3, r3, #0xFF
    orr r5, r5, r3, lsl r6
    eors r6, r6, #8
    strheq r5, [r1], #2
    moveq r5, #0
    subs r2, r2, #1
    bne 1b
9:  ldmfd sp!, {r4-r6, lr}
    bx lr

@ 18
diff_halves:
    stmfd sp!, {r4, lr}
    bl packed_size
    beq 9f
    mov r3, #0
1:  ldrh r4, [r0], #2
    add r3, r3, r4
    strh r3, [r1], #2
    subs r2, r2, #2
    bgt 1b
9:  ldmfd sp!, {r4, lr}
    bx lr

@ 19: the sound's middle, step by step to 0 or 200h.
sound_bias:
    mov r12, #IO
    ldrh r1, [r12, #0x88]
    mov r3, r1, lsr #10
    mov r1, r1, lsl #22
    mov r1, r1, lsr #22
    cmp r0, #0
    movne r0, #0x200
1:  cmp r1, r0
    beq 3f
    addlt r1, r1, #2
    subgt r1, r1, #2
    orr r2, r1, r3, lsl #10
    strh r2, [r12, #0x88]
    mov r2, #8
2:  subs r2, r2, #1
    bne 2b
    b 1b
3:  bx lr

@ 1F: the rate of the sound at r0 for the key r1 and r2/256 of the next.
midi_frequency:
    stmfd sp!, {r4-r7, lr}
    ldr r4, [r0, #4]
    mov r5, r2, lsl #24
    cmp r1, #178
    movhi r1, #178
    movhi r5, #0xFF000000
    mov r6, r1
    bl 1f
    mov r7, r0
    add r6, r6, #1
    bl 1f
    sub r0, r0, r7
    umull r1, r2, r0, r5
    add r0, r7, r2
    umull r1, r2, r4, r0
    mov r0, r2
    ldmfd sp!, {r4-r7, lr}
    bx lr
1:  @ r0 = 2^(r6 / 12 - 15), 32 bits after the point.
    mov r0, r6
    mov r1, #14
2:  cmp r0, #12
    subhs r0, r0, #12
    subhs r1, r1, #1
    bhs 2b
    ldr r2, =octave
    ldr r0, [r2, r0, lsl #2]
    mov r0, r0, lsr r1
    bx lr

@ (Where 25 was before `send_game`: save states know addresses, so that what
@ is new comes at the end, and nothing moves.)
    mov r0, #1
    bx lr

@ 1A to 1E, 28, 29: plays up to 12 sounds at once, mixed for each picture into
@ a buffer that two copies feed to the two sound channels. The game gives the
@ memory for it and starts, stops and tunes the sounds there, so that what is
@ where is the console's (from the public descriptions of its parts).
    .equ WORK, 0x03007FF0   @ where the memory given is kept
    .equ IDENT, 0x68736D53  @ it is ready; one more: in use
    .equ PERIOD_LEFT, 0x04
    .equ REVERB, 0x05
    .equ VOICES, 0x06
    .equ VOLUME, 0x07
    .equ RATE, 0x08
    .equ PERIOD, 0x0B       @ pictures the buffer holds
    .equ SAMPLES, 0x10      @ for one picture
    .equ HERTZ, 0x14
    .equ STEP, 0x18         @ 2^23 / HERTZ
    .equ PLAYER, 0x20       @ the game's function for each picture, and its r0
    .equ HOOKS, 0x28        @ ten more, unless the game puts its own
    .equ VOICE, 0x50        @ the first of 12 sounds
    .equ BUFFER, 0x350      @ for the right, then the left
    .equ HALF, 0x630
    @ Each sound.
    .equ STATUS, 0x00       @ 80h: starts, 40h: ends, 10h: repeats, 0-3: how far
    .equ KIND, 0x01         @ 8: at the buffer's own rate
    .equ LOUD_RIGHT, 0x02
    .equ LOUD_LEFT, 0x03
    .equ ATTACK, 0x04
    .equ DECAY, 0x05
    .equ SUSTAIN, 0x06
    .equ RELEASE, 0x07
    .equ LEVEL, 0x09
    .equ NOW_RIGHT, 0x0A
    .equ NOW_LEFT, 0x0B
    .equ LEFT, 0x18         @ samples to its end
    .equ PART, 0x1C         @ between two samples, 23 bits
    .equ PITCH, 0x20
    .equ WAVE, 0x24
    .equ PLACE, 0x28
    .equ VOICE_SIZE, 0x40

sound_init:
    stmfd sp!, {r4, lr}
    mov r4, r0
    mov r1, #IO
    mov r2, #0
    strh r2, [r1, #0xC6]
    strh r2, [r1, #0xD2]
    mov r2, #0x8F
    strh r2, [r1, #0x84]
    ldr r2, =0xA90E
    strh r2, [r1, #0x82]
    ldrb r2, [r1, #0x89]
    and r2, r2, #0x3F
    orr r2, r2, #0x40
    strb r2, [r1, #0x89]
    add r2, r4, #BUFFER
    str r2, [r1, #0xBC]
    add r2, r2, #HALF
    str r2, [r1, #0xC8]
    add r2, r1, #0xA0
    str r2, [r1, #0xC0]
    add r2, r1, #0xA4
    str r2, [r1, #0xCC]
    ldr r1, =WORK
    str r4, [r1]
    mov r2, #0
    mov r3, #BUFFER
1:  subs r3, r3, #4
    str r2, [r4, r3]
    bne 1b
    mov r1, #8
    strb r1, [r4, #VOICES]
    mov r1, #15
    strb r1, [r4, #VOLUME]
    ldr r1, =nothing
    add r2, r4, #HOOKS
    mov r3, #10
2:  str r1, [r2], #4
    subs r3, r3, #1
    bne 2b
    mov r1, #4
    bl sound_rate
    ldr r1, =IDENT
    str r1, [r4]
    ldmfd sp!, {r4, lr}
    bx lr

@ r4: the memory, r1: the rate's number, 1 to 12.
sound_rate:
    stmfd sp!, {r5, lr}
    strb r1, [r4, #RATE]
    ldr r2, =rates - 2
    add r2, r2, r1, lsl #1
    ldrh r5, [r2]
    str r5, [r4, #SAMPLES]
    mov r0, #HALF
    mov r1, r5
    bl div
    strb r0, [r4, #PERIOD]
    ldr r0, =597275         @ pictures in 10000 seconds
    mul r0, r5, r0
    ldr r1, =10000
    add r0, r0, r1, lsr #1
    bl div
    str r0, [r4, #HERTZ]
    mov r1, r0
    mov r0, #0x01000000
    bl div
    add r0, r0, #1
    mov r0, r0, lsr #1
    str r0, [r4, #STEP]
    ldr r0, =280896
    mov r1, r5
    bl div
    mov r1, #IO
    add r1, r1, #0x100
    mov r2, #0
    strh r2, [r1, #2]
    rsb r0, r0, #0x10000
    strh r0, [r1]
    @ It starts with the picture's last line.
    mov r2, #IO
1:  ldrb r3, [r2, #6]
    cmp r3, #159
    beq 1b
2:  ldrb r3, [r2, #6]
    cmp r3, #159
    bne 2b
    mov r2, #0x80
    strh r2, [r1, #2]
    mov r2, #0
    strb r2, [r4, #PERIOD_LEFT]
    bl copies_on
    ldmfd sp!, {r5, lr}
    bx lr

copies_on:
    mov r1, #IO
    mov r2, #0
    strh r2, [r1, #0xC6]
    strh r2, [r1, #0xD2]
    mov r2, #0xB600
    strh r2, [r1, #0xC6]
    strh r2, [r1, #0xD2]
    bx lr

@ The memory in r0 if it is ready, or else not equal.
sound_work:
    ldr r0, =WORK
    ldr r0, [r0]
    movs r1, r0, lsr #25
    beq 1f
    ldr r1, [r0]
    ldr r2, =IDENT
    cmp r1, r2
    bx lr
1:  mov r2, #1
    movs r1, #1
    bx lr

sound_mode:
    stmfd sp!, {r4, r5, lr}
    mov r5, r0
    bl sound_work
    bne 9f
    mov r4, r0
    add r1, r2, #1
    str r1, [r4]
    tst r5, #0x80
    andne r1, r5, #0x7F
    strbne r1, [r4, #REVERB]
    ands r1, r5, #0xF00
    beq 1f
    mov r1, r1, lsr #8
    cmp r1, #12
    movhi r1, #12
    strb r1, [r4, #VOICES]
    bl voices_off
1:  ands r1, r5, #0xF000
    movne r1, r1, lsr #12
    strbne r1, [r4, #VOLUME]
    ands r1, r5, #0xB00000
    beq 2f
    mov r1, r1, lsr #14
    and r1, r1, #0xC0
    mov r3, #IO
    ldrb r2, [r3, #0x89]
    and r2, r2, #0x3F
    orr r2, r2, r1
    strb r2, [r3, #0x89]
2:  ands r1, r5, #0xF0000
    beq 3f
    mov r1, r1, lsr #16
    cmp r1, #12
    movhi r1, #12
    bl sound_rate
3:  ldr r1, =IDENT
    str r1, [r4]
9:  ldmfd sp!, {r4, r5, lr}
    bx lr

@ r4: the memory.
voices_off:
    add r2, r4, #VOICE
    mov r3, #12
    mov r1, #0
1:  strb r1, [r2], #VOICE_SIZE
    subs r3, r3, #1
    bne 1b
    bx lr

sound_clear:
    stmfd sp!, {r4, lr}
    bl sound_work
    moveq r4, r0
    bleq voices_off
    ldmfd sp!, {r4, lr}
    bx lr

@ In the interrupt at the end of each picture: after the buffer's last, the
@ copies start again.
sound_vsync:
    stmfd sp!, {lr}
    bl sound_work
    addne r2, r2, #1
    cmpne r1, r2
    bne 9f
    ldrb r1, [r0, #PERIOD_LEFT]
    subs r1, r1, #1
    ldrble r1, [r0, #PERIOD]
    strb r1, [r0, #PERIOD_LEFT]
    blle copies_on
9:  ldmfd sp!, {lr}
    bx lr

sound_vsync_off:
    stmfd sp!, {lr}
    mov r1, #IO
    mov r2, #0
    strh r2, [r1, #0xC6]
    strh r2, [r1, #0xD2]
    bl sound_work
    bne 9f
    add r0, r0, #BUFFER
    mov r1, #0
    mov r2, #HALF * 2
1:  subs r2, r2, #4
    str r1, [r0, r2]
    bne 1b
9:  ldmfd sp!, {lr}
    bx lr

sound_vsync_on:
    stmfd sp!, {lr}
    bl sound_work
    moveq r1, #0
    strbeq r1, [r0, #PERIOD_LEFT]
    bleq copies_on
    ldmfd sp!, {lr}
    bx lr

@ The next picture's part of the buffer.
sound_main:
    stmfd sp!, {r4-r11, lr}
    bl sound_work
    bne 9f
    mov r4, r0
    add r1, r1, #1
    str r1, [r4]
    add r1, r4, #PLAYER
    ldmia r1, {r1, r2}
    cmp r1, #0
    beq 1f
    mov r0, r2
    mov lr, pc
    bx r1
1:  @ Where: after the part that plays.
    ldr r5, [r4, #SAMPLES]
    ldrb r1, [r4, #PERIOD_LEFT]
    ldrb r2, [r4, #PERIOD]
    subs r1, r1, #1
    movle r6, #0
    subgt r1, r2, r1
    mulgt r6, r5, r1
    add r1, r4, #BUFFER
    add r6, r6, r1
    @ Silence, or what was there, lower.
    ldrb r7, [r4, #REVERB]
    cmp r7, #0
    beq 4f
    add r8, r6, r5          @ the part after, which is the oldest
    ldrb r1, [r4, #PERIOD_LEFT]
    cmp r1, #2
    addeq r8, r4, #BUFFER
    mov r9, r5
    mov r12, #HALF
    mov r0, r6
3:  ldrsb r1, [r0]
    ldrsb r2, [r0, r12]
    add r1, r1, r2
    ldrsb r2, [r8, r12]
    add r1, r1, r2
    ldrsb r2, [r8], #1
    add r1, r1, r2
    mul r2, r1, r7
    mov r1, r2, asr #9
    strb r1, [r0, r12]
    strb r1, [r0], #1
    subs r9, r9, #1
    bne 3b
    b 6f
4:  mov r1, #0
    mov r12, #HALF
    mov r0, r6
    mov r9, r5
5:  str r1, [r0, r12]
    str r1, [r0], #4
    subs r9, r9, #4
    bgt 5b
6:  @ Each sound: r4, the memory, and how many are left wait on the stack.
    ldrb r9, [r4, #VOICES]
    cmp r9, #12
    movhi r9, #12
    add r11, r4, #VOICE
7:  subs r9, r9, #1
    blt 8f
    ldrb r0, [r11, #STATUS]
    tst r0, #0xC7
    stmfdne sp!, {r4, r5, r6, r9, r11}
    blne voice
    ldmfdne sp!, {r4, r5, r6, r9, r11}
    add r11, r11, #VOICE_SIZE
    b 7b
8:  ldr r1, =IDENT
    str r1, [r4]
9:  ldmfd sp!, {r4-r11, lr}
    bx lr

@ r0: its status, r4: the memory, r5: samples, r6: where, r11: the sound.
@ Leaves "not equal".
voice:
    ldr r10, [r11, #WAVE]
    ldrb r1, [r11, #LEVEL]
    tst r0, #0x80
    beq 1f
    @ It starts.
    tst r0, #0x40
    bne voice_ends
    mov r0, #3
    ldrb r2, [r10, #3]
    tst r2, #0xC0
    orrne r0, r0, #0x10
    add r2, r10, #16
    str r2, [r11, #PLACE]
    ldr r2, [r10, #12]
    str r2, [r11, #LEFT]
    mov r1, #0
    str r1, [r11, #PART]
    b 3f
1:  tst r0, #0x40
    beq 2f
    ldrb r2, [r11, #RELEASE]
    mul r3, r2, r1
    movs r1, r3, lsr #8
    beq voice_ends
    b 5f
2:  and r2, r0, #3
    cmp r2, #2
    bhi 3f
    bne 5f
    ldrb r2, [r11, #DECAY]
    mul r3, r2, r1
    mov r1, r3, lsr #8
    ldrb r2, [r11, #SUSTAIN]
    cmp r1, r2
    bhi 5f
    movs r1, r2
    beq voice_ends
    sub r0, r0, #1
    b 5f
3:  ldrb r2, [r11, #ATTACK]
    add r1, r1, r2
    cmp r1, #0xFF
    movhs r1, #0xFF
    subhs r0, r0, #1
5:  strb r0, [r11, #STATUS]
    strb r1, [r11, #LEVEL]
    ldrb r2, [r4, #VOLUME]
    add r2, r2, #1
    mul r3, r2, r1
    mov r3, r3, lsr #4
    ldrb r2, [r11, #LOUD_LEFT]
    mul r7, r2, r3
    mov r7, r7, lsr #8
    strb r7, [r11, #NOW_LEFT]
    ldrb r2, [r11, #LOUD_RIGHT]
    mul r1, r2, r3
    mov r1, r1, lsr #8
    strb r1, [r11, #NOW_RIGHT]
    @ What one sample of the buffer moves it by, 23 bits after the point.
    ldrb r2, [r11, #KIND]
    tst r2, #8
    mov r2, #0x800000
    ldreq r8, [r11, #PITCH]
    ldreq r3, [r4, #STEP]
    muleq r2, r8, r3
    @ r0: where, r1: between two samples, r2: the step, r3: the sample's
    @ address, r4: it, r5: how far the next is from it, r6, r7: how loud,
    @ r8: how many to make, r9: how many to the end.
    mov r8, r5
    mov r0, r6
    mov r6, r1
    add r12, r11, #LEFT
    ldmia r12, {r9, r12}
    mov r1, r12
    ldr r3, [r11, #PLACE]
    stmfd sp!, {r10, r11, lr}
    mov r12, #HALF
    ldrsb r4, [r3]
    ldrsb r5, [r3, #1]
    sub r5, r5, r4
1:  mul r10, r5, r1
    add r10, r4, r10, asr #23
    mul r11, r6, r10
    ldrsb lr, [r0]
    add lr, lr, r11, asr #8
    strb lr, [r0]
    mul r11, r7, r10
    ldrsb lr, [r0, r12]
    add lr, lr, r11, asr #8
    strb lr, [r0, r12]
    add r0, r0, #1
    add r1, r1, r2
    movs r10, r1, lsr #23
    beq 2f
    bic r1, r1, r10, lsl #23
    add r3, r3, r10
    subs r9, r9, r10
    ble 3f
    ldrsb r4, [r3]
    ldrsb r5, [r3, #1]
    sub r5, r5, r4
2:  subs r8, r8, #1
    bne 1b
    ldmfd sp!, {r10, r11, lr}
    str r9, [r11, #LEFT]
    str r1, [r11, #PART]
    str r3, [r11, #PLACE]
    movs r0, #1
    bx lr
3:  @ Past its end: again from where it repeats, or no more.
    ldmia sp, {r10, r11}
    ldrb lr, [r11, #STATUS]
    tst lr, #0x10
    beq 5f
    add r10, r10, #8
    ldmia r10, {r10, lr}
    subs r10, lr, r10       @ how long the part that repeats is
    ble 5f
4:  sub r3, r3, r10
    adds r9, r9, r10
    ble 4b
    ldrsb r4, [r3]
    ldrsb r5, [r3, #1]
    sub r5, r5, r4
    b 2b
5:  ldmfd sp!, {r10, r11, lr}
voice_ends:
    mov r0, #0
    strb r0, [r11, #STATUS]
    movs r0, #1
    bx lr

@ 2A: 36 parts of the console's own music player, for games that have only the
@ rest of it. It is not here: each track ends at its first command, so that
@ such a game runs without its music.
sound_jumps:
    mov r3, #30
    ldr r1, =track_ends
1:  str r1, [r0], #4
    subs r3, r3, #1
    bne 1b
    ldr r1, =nothing
    mov r3, #5
2:  str r1, [r0], #4
    subs r3, r3, #1
    bne 2b
    ldr r1, =clear_64
    str r1, [r0]
    bx lr

track_ends:
    mov r2, #0
    strb r2, [r1]
    bx lr

clear_64:
    mov r1, #0
    mov r2, #16
1:  str r1, [r0], #4
    subs r2, r2, #1
    bne 1b
    bx lr

    .ltorg
@ Samples for a picture, at the 12 rates.
rates:
    .hword 96, 132, 176, 224, 264, 304, 352, 448, 528, 608, 672, 704

    .ltorg
    .align 2
octave:
    .word 2147483648, 2275179671, 2410468894, 2553802834
    .word 2705659852, 2866546760, 3037000500, 3217589947
    .word 3408917802, 3611622603, 3826380858, 4053909305
sines:
    .hword 0, 402, 803, 1205, 1605, 2005, 2404, 2801, 3196, 3589, 3980, 4369, 4756, 5139, 5519, 5896
    .hword 6269, 6639, 7005, 7366, 7723, 8075, 8423, 8765, 9102, 9434, 9759, 10079, 10393, 10701, 11002, 11297
    .hword 11585, 11866, 12139, 12406, 12665, 12916, 13159, 13395, 13622, 13842, 14053, 14255, 14449, 14634, 14810, 14978
    .hword 15136, 15286, 15426, 15557, 15678, 15790, 15892, 15985, 16069, 16142, 16206, 16260, 16305, 16339, 16364, 16379
    .hword 16384, 16379, 16364, 16339, 16305, 16260, 16206, 16142, 16069, 15985, 15892, 15790, 15678, 15557, 15426, 15286
    .hword 15136, 14978, 14810, 14634, 14449, 14255, 14053, 13842, 13622, 13395, 13159, 12916, 12665, 12406, 12139, 11866
    .hword 11585, 11297, 11002, 10701, 10393, 10079, 9759, 9434, 9102, 8765, 8423, 8075, 7723, 7366, 7005, 6639
    .hword 6269, 5896, 5519, 5139, 4756, 4369, 3980, 3589, 3196, 2801, 2404, 2005, 1605, 1205, 803, 402
    .hword 0, -402, -803, -1205, -1605, -2005, -2404, -2801, -3196, -3589, -3980, -4369, -4756, -5139, -5519, -5896
    .hword -6269, -6639, -7005, -7366, -7723, -8075, -8423, -8765, -9102, -9434, -9759, -10079, -10393, -10701, -11002, -11297
    .hword -11585, -11866, -12139, -12406, -12665, -12916, -13159, -13395, -13622, -13842, -14053, -14255, -14449, -14634, -14810, -14978
    .hword -15136, -15286, -15426, -15557, -15678, -15790, -15892, -15985, -16069, -16142, -16206, -16260, -16305, -16339, -16364, -16379
    .hword -16384, -16379, -16364, -16339, -16305, -16260, -16206, -16142, -16069, -15985, -15892, -15790, -15678, -15557, -15426, -15286
    .hword -15136, -14978, -14810, -14634, -14449, -14255, -14053, -13842, -13622, -13395, -13159, -12916, -12665, -12406, -12139, -11866
    .hword -11585, -11297, -11002, -10701, -10393, -10079, -9759, -9434, -9102, -8765, -8423, -8075, -7723, -7366, -7005, -6639
    .hword -6269, -5896, -5519, -5139, -4756, -4369, -3980, -3589, -3196, -2801, -2404, -2005, -1605, -1205, -803, -402

    .ltorg

@ A console without a cartridge: waits for another to send it a game over the
@ cable, and starts it. (By the public descriptions of what goes both ways.)
@ `await_game` has a fixed address: lib.rs starts there.
@
@ Each transfer brings a word of the sender's, and takes one of this
@ console's, set before. Both kinds of transfer are listened to in turn: 16
@ bits for up to four consoles, and 32 bits between two.
    .equ VARS, 0x03007F10   @ (cleared before the game starts)
    .equ KEY, 0             @ the palette, and three random bytes
    .equ LAST, 4            @ the sum of those, and three more
    .equ DONE, 8            @ for the bar: so far, the whole, and its end
    .equ SIOCNT, 0x28       @ from IO + 100h
    .equ SEND, 0x2A
    .equ MULTI0, 0x20
    .equ RCNT, 0x34
    .equ BAR, 0x06000000 + 480 * 108 + 2 * 40

    .org 0x1800
await_game:
    mov r4, #IO
    ldr r0, =0x0403
    strh r0, [r4]
    mov r0, #8          @ wakes at each picture's end as well
    strh r0, [r4, #4]
    add r4, r4, #0x100
    add r0, r4, #0x100
    mov r1, #0x81
    strh r1, [r0]
    mov r5, #1
    @ The picture.
    ldr r0, =0x10841084
    mov r1, #0x06000000
    add r2, r1, #0x12C00
1:  str r0, [r1], #4
    cmp r1, r2
    blo 1b
    ldr r0, =waiting_text
    ldr r1, =0x06000000 + 480 * 60 + 2 * 12
    bl draw
    ldr r1, =0x06000000 + 480 * 80 + 2 * 36
    bl draw
lost:
    @ Nobody for a while: the other kind. (Long enough for a game that asks
    @ once a picture, fifteen times over; most ask for 16 bits.)
    eor r5, r5, #1
idle:
    mov r0, #0
    strh r0, [r4, #RCNT]
    strh r0, [r4, #SIOCNT]
    cmp r5, #0
    movne r0, #0x1000
    moveq r0, #0x6000
    orreq r0, r0, #3
    strh r0, [r4, #SIOCNT]
    mov r0, #0
    ldr r1, =VARS
    str r0, [r1, #DONE]
    mov r9, #0
1:  cmp r5, #0
    moveq r11, #48
    movne r11, #12
    mov r0, #0
    bl swap
    mov r1, r0, lsr #8
    cmp r1, #0x62
    bne 1b
    @ Which console this is: a bit.
    mov r6, #2
    cmp r5, #0
    bne asked
    ldrh r1, [r4, #SIOCNT]
    mov r1, r1, lsr #4
    and r1, r1, #3
    mov r6, #1
    mov r6, r6, lsl r1

asked:
    orr r0, r6, #0x7200
    bl swap_slowly
    mov r1, r0, lsr #8
    cmp r1, #0x62
    beq asked
    cmp r1, #0x63
    beq keys
    cmp r1, #0x61
    bne idle
    tst r0, r6
    beq asked

    @ The game's first C0h bytes.
    mov r8, #0x02000000
    mov r7, #0x60
1:  orr r0, r6, r7, lsl #8
    bl swap_slowly
    strh r0, [r8], #2
    subs r7, r7, #1
    bne 1b
    mov r0, r6
    bl swap_slowly
    b asked

keys:
    mov r1, #IO
    ldrb r7, [r1, #6]
    add r7, r7, r0, lsl #3
    and r7, r7, #0xFF
1:  orr r0, r7, #0x7300
    bl swap_slowly
    mov r1, r0, lsr #8
    cmp r1, #0x64
    beq 2f
    cmp r1, #0x63
    bne idle
    ldr r1, =VARS + KEY
    bl keep
    b 1b
2:  @ How long it is.
    mov r8, r0
    mov r1, #IO
    ldrb r1, [r1, #6]
    eor r7, r7, r1, lsl #1
    and r7, r7, #0xFF
    orr r0, r7, #0x7300
    bl swap_slowly
    mov r10, r0
    mov r0, r8
    ldr r1, =VARS + LAST
    bl keep
    add r10, r10, #0x34
    ldr r1, =VARS
    mov r0, #0
    str r0, [r1, #DONE]
    str r10, [r1, #DONE + 4]
    ldr r0, =BAR
    str r0, [r1, #DONE + 8]
    ldr r8, [r1, #KEY]
    bl sum_start
    mov r3, #0xC0
    mov r10, r10, lsl #2
    add r10, r10, #0xC0

    @ The rest of it: r3: where, r10: the end, r7: the sum, r8: the key.
load:
    bic r0, r3, #0xFF0000
    bl swap_slowly
    cmp r5, #0
    bne 1f
    stmfd sp!, {r0}
    add r0, r3, #2
    bic r0, r0, #0xFF0000
    bl swap_slowly
    ldmfd sp!, {r1}
    orr r0, r1, r0, lsl #16
    b 2f
1:  mov r0, r9
2:  bl scramble
    add r1, r3, #0x02000000
    str r0, [r1]
    bl sum
    @ The bar: 160 points for all of it.
    ldr r12, =VARS + DONE
    ldmia r12, {r0, r1, r2}
    add r0, r0, #160
1:  cmp r0, r1
    blo 2f
    sub r0, r0, r1
    mvn lr, #0
    add r11, r2, #0x1E0
    strh lr, [r11]
    add r11, r11, #0x1E0
    strh lr, [r11]
    strh lr, [r2], #2
    b 1b
2:  str r0, [r12]
    str r2, [r12, #8]
    add r3, r3, #4
    cmp r3, r10
    blo load

    bic r0, r3, #0xFF0000
    bl swap_slowly
    ldr r0, =VARS
    ldr r0, [r0, #LAST]
    bl sum
1:  mov r0, #0x75
    bl swap_slowly
    cmp r0, #0x65
    beq 1b
    cmp r0, #0x66
    bne idle
    mov r7, r7, lsl #16
    mov r7, r7, lsr #16
    mov r0, r7
    bl swap_slowly
    cmp r0, r7
    bne idle

    @ It is whole. What it is told: how it came, and which console this is.
    mov r1, #0x02000000
    cmp r5, #0
    moveq r0, #3
    movne r0, #2
    strb r0, [r1, #0xC4]
    mov r0, #0
1:  add r0, r0, #1
    mov r6, r6, lsr #1
    cmp r6, #1
    bhi 1b
    strb r0, [r1, #0xC5]
    @ (The cable's port stays as it is: games go on with it.)
    mov r0, #0xDE
    bl ram_reset
    @ As `soft_reset`, but for where it goes.
    ldr r1, =0x03007E00
    mov r2, #0
    mov r0, #0x80
1:  str r2, [r1], #4
    subs r0, r0, #1
    bne 1b
    ldr sp, =0x03007F00
    ldr lr, =0x020000C0
    mov r0, #0
    mov r1, #0
    mov r3, #0
    mov r4, #0
    mov r5, #0
    mov r6, #0
    mov r7, #0
    mov r8, #0
    mov r9, #0
    mov r10, #0
    mov r11, #0
    mov r12, #0
    bx lr

@ Answers r0 to the next transfer; r0: what it brought, 16 bits (r9: all).
@ Once the two are talking: the other may take a second.
swap_slowly:
    mov r11, #60
swap:
    cmp r5, #0
    strheq r0, [r4, #SEND]
    beq 1f
    mov r1, r9, lsl #16     @ (and what came last)
    mov r1, r1, lsr #16
    orr r0, r1, r0, lsl #16
    str r0, [r4, #MULTI0]
    mov r0, #0x5000
    strh r0, [r4, #SIOCNT]
    orr r0, r0, #0x80
    strh r0, [r4, #SIOCNT]
1:  mov r2, #0
    add r1, r4, #0x200
    strb r2, [r1, #1]
    sub r1, r1, #0x100
    ldrh r0, [r1, #2]
    tst r0, #0x80
    bne 2f
    mov r0, #1
    strh r0, [r1, #2]
    subs r11, r11, #1
    bne 1b
    b lost
2:  mov r0, #0x80
    strh r0, [r1, #2]
    cmp r5, #0
    ldrheq r9, [r4, #MULTI0]
    ldrne r9, [r4, #MULTI0]
    mov r0, r9, lsl #16
    mov r0, r0, lsr #16
    bx lr

@ Keeps r0's byte at r1, and after it each console's own: r7 is this one's.
keep:
    strb r0, [r1]
    cmp r5, #0
    bne 1f
    ldrh r0, [r4, #MULTI0 + 2]
    strb r0, [r1, #1]
    ldrh r0, [r4, #MULTI0 + 4]
    strb r0, [r1, #2]
    ldrh r0, [r4, #MULTI0 + 6]
    strb r0, [r1, #3]
    bx lr
1:  strb r7, [r1, #1]
    mov r0, #0xFF
    strb r0, [r1, #2]
    strb r0, [r1, #3]
    bx lr

@ r7: the sum of what was sent before, r0 added. (r1, r2 are used.)
sum_start:
    cmp r5, #0
    ldreq r7, =0xFFF8
    ldrne r7, =0xC387
    bx lr
sum:
    cmp r5, #0
    ldreq r2, =0xA517
    ldrne r2, =0xC37B
    eor r7, r7, r0
    mov r1, #32
1:  movs r7, r7, lsr #1
    eorcs r7, r7, r2
    subs r1, r1, #1
    bne 1b
    bx lr

@ r0 as it is on the wires, or back; r3: where it goes, r8: the key, which
@ changes each time.
scramble:
    ldr r1, =0x6F646573
    mul r2, r1, r8
    add r8, r2, #1
    eor r0, r0, r8
    add r1, r3, #0x02000000
    rsb r1, r1, #0
    eor r0, r0, r1
    cmp r5, #0
    ldreq r1, =0x6465646F
    ldrne r1, =0x43202F2F
    eor r0, r0, r1
    bx lr

@ Seven rows of 128 points at r0, each point four, to r1. r0: what follows.
draw:
    stmfd sp!, {r4, r5}
    mvn r3, #0
    mov r5, #28
1:  ldr r2, [r0], #4
    mov r4, #32
2:  movs r2, r2, lsl #1
    strcs r3, [r1]
    strcs r3, [r1, #480]
    add r1, r1, #4
    subs r4, r4, #1
    bne 2b
    sub r5, r5, #1
    tst r5, #3
    addeq r1, r1, #448
    cmp r5, #0
    bne 1b
    ldmfd sp!, {r4, r5}
    bx lr

waiting_text:
    .word 0x89C73E72, 0x2700F9CF, 0x70071C, 0x8BE00000
    .word 0x8A220823, 0x28808228, 0x808808A2, 0xDA000000
    .word 0x8A220822, 0xA8008228, 0x80880822, 0xAA000000
    .word 0xABE20822, 0x6B80F22F, 0xF80BBE, 0xABC00000
    .word 0xAA220822, 0x2880822A, 0x8808A2, 0x8A000000
    .word 0xDA220822, 0x28808229, 0x8808A2, 0x8A000000
    .word 0x8A270872, 0x278081C8, 0x808807A2, 0x8BE00000
    .word 0x722FBC03, 0xE8BE01C7, 0x3C83E000, 0x0
    .word 0x8A282200, 0x88A00228, 0xA2820000, 0x0
    .word 0x8A282200, 0x88A00208, 0xA2820000, 0x0
    .word 0x8A2F3C00, 0x8FBC020F, 0xBC83C000, 0x0
    .word 0x8A282800, 0x88A00208, 0xA2820000, 0x0
    .word 0x89482400, 0x88A00228, 0xA2820000, 0x0
    .word 0x708FA200, 0x88BE01C8, 0xBCFBE000, 0x0

    .ltorg

@ 25: sends a game to the consoles that wait for one, which the caller has
@ talked to already. r0: the caller's table; r1: 1 for 16 bits to up to three
@ consoles, else 32 bits to one, slowly (0) or fast (2). r0: 0 when they have
@ it.
send_game:
    stmfd sp!, {r3-r11, lr}
    mov r10, r0
    mov r4, #IO
    add r4, r4, #0x100
    cmp r1, #1
    moveq r5, #0
    movne r5, #1
    orrne r6, r1, #0x1000
    orrne r6, r6, #1
    ldreq r6, =0x2003
    ldrb r11, [r10, #0x1E]
    ands r11, r11, #0xE
    beq not_sent
    ldr r0, [r10, #0x20]
    ldr r9, [r10, #0x24]
    sub r9, r9, r0
    add r9, r9, #0xF
    bic r9, r9, #0xF
    cmp r9, #0x100
    blo not_sent
    ldr r1, =0x3FF40
    cmp r9, r1
    bhi not_sent
    mov r0, #0
    strh r0, [r4, #RCNT]
    strh r6, [r4, #SIOCNT]
    @ How long it is; each answers with a byte of its own.
    mov r0, r9, lsr #2
    sub r0, r0, #0x34
    bl send
    ldrb r8, [r10, #0x14]
    mov r3, #1
1:  mov r0, #0xFF
    mov r1, #1
    tst r11, r1, lsl r3
    beq 2f
    bl answer
    mov r1, r0, lsr #8
    cmp r1, #0x73
    bne not_sent
    and r0, r0, #0xFF
2:  mov r1, r3, lsl #3
    orr r8, r8, r0, lsl r1
    add r3, r3, #1
    cmp r3, #4
    bne 1b
    stmfd sp!, {r8}
    ldrb r8, [r10, #0x1C]
    ldrb r0, [r10, #0x19]
    orr r8, r8, r0, lsl #8
    ldrb r0, [r10, #0x1A]
    orr r8, r8, r0, lsl #16
    ldrb r0, [r10, #0x1B]
    orr r8, r8, r0, lsl #24
    bl sum_start
    mov r3, #0xC0
    add r9, r9, #0xC0
1:  ldr r0, [r10, #0x20]
    add r0, r0, r3
    ldr r0, [r0, #-0xC0]
    stmfd sp!, {r0}
    bl sum
    ldmfd sp!, {r0}
    bl scramble
    cmp r5, #0
    bne 2f
    stmfd sp!, {r0}
    bl send
    mov r0, r3
    bl all_answer
    ldmfd sp!, {r0}
    bne cut_short
    mov r0, r0, lsr #16
    bl send
    add r0, r3, #2
    b 3f
2:  bl send
    mov r0, r3
3:  bl all_answer
    bne cut_short
    add r3, r3, #4
    cmp r3, r9
    blo 1b
    @ The sum, once they are ready.
    ldmfd sp!, {r0}
    bl sum
    mov r0, #0x65
    bl send
    mov r3, #0x1000
1:  subs r3, r3, #1
    beq not_sent
    mov r0, #0x65
    bl send
    mov r0, #0x75
    bl all_answer
    bne 1b
    mov r0, #0x66
    bl send
    mov r0, r7, lsl #16
    mov r0, r0, lsr #16
    bl send
    mov r0, r7
    bl all_answer
    bne not_sent
    mov r0, #0
    b 1f
cut_short:
    add sp, sp, #4
not_sent:
    mov r0, #1
1:  ldmfd sp!, {r3-r11, lr}
    bx lr

@ One transfer, and the time for the others to set their next answer.
send:
    cmp r5, #0
    strheq r0, [r4, #SEND]
    strne r0, [r4, #MULTI0]
    orr r0, r6, #0x80
    strh r0, [r4, #SIOCNT]
1:  ldrh r0, [r4, #SIOCNT]
    tst r0, #0x80
    bne 1b
    mov r0, #0x100
1:  subs r0, r0, #1
    bne 1b
    bx lr

@ What console r3 answered.
answer:
    cmp r5, #0
    ldrhne r0, [r4, #MULTI0 + 2]
    add r1, r4, #MULTI0
    add r1, r1, r3, lsl #1
    ldrheq r0, [r1]
    bx lr

@ Whether all (r11) answered r0's 16 bits: equal. (r1, r2, r12 are used.)
all_answer:
    mov r0, r0, lsl #16
    mov r0, r0, lsr #16
    mov r12, #1
1:  mov r1, #1
    tst r11, r1, lsl r12
    beq 2f
    add r1, r4, #MULTI0
    cmp r5, #0
    addeq r1, r1, r12, lsl #1
    addne r1, r1, #2
    ldrh r2, [r1]
    cmp r2, r0
    bxne lr
2:  add r12, r12, #1
    cmp r12, #4
    bne 1b
    bx lr

    .ltorg

@ 04, 05 again, going on after the interrupt as soon as the console does. Only
@ r0 to r3 and r12 are sure to outlast a game's handler: some count in r11.
@ (r12's low byte is the 0 written.)
wait_for_vblank:
    mov r0, #1
    mov r1, #1
wait_for:
    mov r3, #1
    mov r12, #IO
    teq r0, #0
    strb r12, [r12, #0x208]
    ldrh r2, [r12, #-8]
    and r0, r1, r2
    bic r2, r2, r0
    strh r2, [r12, #-8]
    strb r3, [r12, #0x208]
    movne r0, #0
    cmp r0, #0
    bxne lr
1:  strb r12, [r12, #0x301]
    b 2f                @ (The game's handler comes after this one: it has to
2:                      @ find interrupts on, some put back what they find.)
    strb r12, [r12, #0x208]
    ldrh r2, [r12, #-8]
    ands r0, r1, r2
    bic r2, r2, r0
    strh r2, [r12, #-8]
    strb r3, [r12, #0x208]
    beq 1b
    ldmfd sp!, {r2, lr} @ (`start`'s, by a shorter way)
    b waited
