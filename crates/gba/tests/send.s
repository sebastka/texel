@ Sends a program to a console without a cartridge, as games do before they call
@ the BIOS for the rest (roms.rs, `sent_over_the_cable`). Its last word is the
@ kind of transfer. What the BIOS said is then at 02000000h, and there on the
@ other console what the program was told. send.bin is made from it:
@
@     arm-none-eabi-as -o send.o send.s
@     arm-none-eabi-objcopy -O binary send.o send.bin

    .syntax unified
    .cpu arm7tdmi
    .arm
    mov r4, #0x04000000
    add r4, r4, #0x100
    ldr r6, kind
    mov r0, #0
    strh r0, [r4, #0x34]
    cmp r6, #1
    ldreq r5, =0x2003
    ldrne r5, =0x1001
    strh r5, [r4, #0x28]
1:  ldr r0, =0x6200
    bl swap
    ldr r1, =0x7202
    cmp r0, r1
    bne 1b
    ldr r0, =0x6102
    bl swap
    adr r7, program
    mov r8, #0x60
1:  ldrh r0, [r7], #2
    bl swap
    subs r8, r8, #1
    bne 1b
    ldr r0, =0x6200
    bl swap
    ldr r0, =0x6202
    bl swap
1:  ldr r0, =0x6381
    bl swap
    mov r1, r0, lsr #8
    cmp r1, #0x73
    bne 1b
    and r8, r0, #0xFF
    @ The BIOS's table.
    mov r9, #0x03000000
    strb r8, [r9, #0x19]
    mov r0, #0xFF
    strb r0, [r9, #0x1A]
    strb r0, [r9, #0x1B]
    mov r0, #0x81
    strb r0, [r9, #0x1C]
    mov r0, #2
    strb r0, [r9, #0x1E]
    add r0, r8, #0x0F
    and r0, r0, #0xFF
    strb r0, [r9, #0x14]
    orr r0, r0, #0x6400
    bl swap
    str r7, [r9, #0x20]
    ldr r0, =end
    add r0, r0, #0x08000000
    add r0, r0, #0xC0
    str r0, [r9, #0x24]
    mov r0, r9
    mov r1, r6
    swi 0x250000
    add r0, r0, #0x100
    mov r1, #0x02000000
    str r0, [r1]
1:  b 1b

@ One transfer; r0: what the other answered.
swap:
    cmp r6, #1
    strheq r0, [r4, #0x2A]
    strne r0, [r4, #0x20]
    orr r0, r5, #0x80
    strh r0, [r4, #0x28]
1:  ldrh r0, [r4, #0x28]
    tst r0, #0x80
    bne 1b
    mov r0, #0x400
1:  subs r0, r0, #1
    bne 1b
    ldrh r0, [r4, #0x22]
    bx lr
    .ltorg

    .align 2
program:
    .rept 0x30
    .word 0x5A000000 + (. - program)
    .endr
    b 1f
    .word 0
1:  ldr r0, [pc, #-0xC]
    mov r1, #0x02000000
    str r0, [r1]
1:  b 1b
    .rept 0x200
    .word (. - program) * 0x00010101
    .endr
end:
kind:
    .word 1
