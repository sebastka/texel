//! Instruction tests: small programs placed in the BIOS.

use super::*;

/// Runs `program` from the reset vector, `steps` instructions.
fn run(program: &[u32], steps: usize, setup: impl FnOnce(&mut Ee, &mut Bus)) -> (Ee, Bus) {
    let rom: Vec<u8> = program.iter().flat_map(|w| w.to_le_bytes()).collect();
    let mut bus = Bus::new(&rom);
    let mut ee = Ee::new();
    setup(&mut ee, &mut bus);
    for _ in 0..steps {
        ee.step(&mut bus);
    }
    (ee, bus)
}

fn r(op: u32, rs: u32, rt: u32, rd: u32, sa: u32, funct: u32) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | (rd << 11) | (sa << 6) | funct
}

fn imm(op: u32, rs: u32, rt: u32, imm: u16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | u32::from(imm)
}

#[test]
fn arithmetic_sign_extends() {
    // LUI r1, 0x8000; ADDIU r2, r1, -1; DADDU r3, r1, r1
    let (ee, _) = run(
        &[imm(0x0F, 0, 1, 0x8000), imm(0x09, 1, 2, 0xFFFF), r(0, 1, 1, 3, 0, 0x2D)],
        3,
        |_, _| {},
    );
    assert_eq!(ee.gpr[1] as u64, 0xFFFF_FFFF_8000_0000);
    assert_eq!(ee.gpr[2] as u64, 0x7FFF_FFFF);
    assert_eq!(ee.gpr[3] as u64, 0xFFFF_FFFF_0000_0000);
}

#[test]
fn branch_delay_slot_and_likely() {
    // BEQ r0, r0, +2; ORI r1, r0, 1 (delay slot); ORI r2, r0, 2 (skipped);
    // BNEL r0, r0, +1; ORI r3, r0, 3 (nullified); ORI r4, r0, 4
    let (ee, _) = run(
        &[
            imm(0x04, 0, 0, 2),
            imm(0x0D, 0, 1, 1),
            imm(0x0D, 0, 2, 2),
            imm(0x15, 0, 0, 1),
            imm(0x0D, 0, 3, 3),
            imm(0x0D, 0, 4, 4),
        ],
        4,
        |_, _| {},
    );
    assert_eq!(ee.gpr[1], 1);
    assert_eq!(ee.gpr[2], 0);
    assert_eq!(ee.gpr[3], 0);
    assert_eq!(ee.gpr[4], 4);
}

#[test]
fn mult_writes_rd_and_div_by_zero() {
    // MULT r3, r1, r2; DIV r1, r0
    let (ee, _) = run(&[r(0, 1, 2, 3, 0, 0x18), r(0, 1, 0, 0, 0, 0x1A)], 2, |ee, _| {
        ee.gpr[1] = 0x1_0000;
        ee.gpr[2] = (-0x1_0000i64) as u64 as u128;
    });
    assert_eq!(ee.gpr[3] as u64, 0);
    assert_eq!(ee.lo as u64, u64::MAX);
    assert_eq!(ee.hi as u64, 0x1_0000);
}

#[test]
fn unaligned_loads_and_stores() {
    // LWL r1, 3(r0)... from the bus at 0x1000: LWR r1, 0x1001; LWL r1, 0x1004
    let (ee, bus) = run(
        &[
            imm(0x26, 4, 1, 0x1001),
            imm(0x22, 4, 1, 0x1004),
            imm(0x2E, 4, 2, 0x2002),
            imm(0x2A, 4, 2, 0x2005),
        ],
        4,
        |ee, bus| {
            bus.write64(0x1000, 0x8877_6655_4433_2211);
            ee.gpr[2] = 0xAABB_CCDD;
        },
    );
    // Bytes 0x1001..=0x1004.
    assert_eq!(ee.gpr[1] as u32, 0x5544_3322);
    let mut b = Bus::new(&[]);
    let _ = &mut b;
    let mut bus = bus;
    // SWR at 0x2002 then SWL at 0x2005: 0xAABBCCDD at 0x2002..=0x2005.
    assert_eq!(bus.read32(0x2000) >> 16, 0xCCDD);
    assert_eq!(bus.read32(0x2004) & 0xFFFF, 0xAABB);
}

#[test]
fn quadword_loads_and_mmi() {
    // LQ r1, 0x100; LQ r2, 0x110; PEXTLW r3, r1, r2; PCPYUD r4, r1, r2; POR r5, r1, r2
    let (ee, _) = run(
        &[
            imm(0x1E, 0, 1, 0x100),
            imm(0x1E, 0, 2, 0x110),
            r(0x1C, 1, 2, 3, 0x12, 0x08),
            r(0x1C, 1, 2, 4, 0x0E, 0x29),
            r(0x1C, 1, 2, 5, 0x12, 0x29),
        ],
        5,
        |_, bus| {
            bus.write128(0x100, 0x4444_4444_3333_3333_2222_2222_1111_1111);
            bus.write128(0x110, 0x8888_8888_7777_7777_6666_6666_5555_5555);
        },
    );
    assert_eq!(ee.gpr[3], 0x2222_2222_6666_6666_1111_1111_5555_5555);
    assert_eq!(ee.gpr[4], 0x8888_8888_7777_7777_4444_4444_3333_3333);
    assert_eq!(
        ee.gpr[5],
        0xCCCC_CCCC_7777_7777_6666_6666_5555_5555 | 0x4444_4444_3333_3333_2222_2222_1111_1111
    );
}

#[test]
fn syscall_and_eret() {
    // SYSCALL at the reset vector, with BEV: to 0xBFC00380; EPC is the SYSCALL.
    let (mut ee, mut bus) = run(&[r(0, 0, 0, 0, 0, 0x0C)], 1, |_, _| {});
    assert_eq!(ee.pc, 0xBFC0_0380);
    assert_eq!(ee.cop0.regs[cop0::EPC], RESET_VECTOR);
    assert_eq!((ee.cop0.regs[cop0::CAUSE] >> 2) & 31, 8);
    // ERET: ERL is still set from reset, so back to ErrorEPC; clear it first.
    ee.cop0.regs[cop0::STATUS] &= !cop0::STATUS_ERL;
    ee.cop0.regs[cop0::EPC] = 0xBFC0_0004;
    ee.execute(r(0x10, 0x10, 0, 0, 0, 0x18), &mut bus);
    assert_eq!(ee.pc, 0xBFC0_0004);
    assert!(!ee.cop0.exl());
}

#[test]
fn interrupts_need_ie_and_eie() {
    let (mut ee, mut bus) = run(&[0; 4], 1, |_, _| {});
    (bus.intc.stat, bus.intc.mask) = (1, 1);
    ee.cop0.regs[cop0::STATUS] = cop0::STATUS_IE | (1 << 10);
    ee.check_interrupts(&mut bus);
    assert_eq!(ee.pc, RESET_VECTOR + 4);
    ee.cop0.regs[cop0::STATUS] |= cop0::STATUS_EIE;
    ee.check_interrupts(&mut bus);
    assert_eq!(ee.pc, 0x8000_0200);
    assert_eq!(ee.cop0.regs[cop0::EPC], RESET_VECTOR + 4);
}

#[test]
fn fpu_saturates() {
    // MTC1 r1, f0; MUL.S f1, f0, f0; CVT.W.S f2, f1
    let (ee, _) = run(
        &[
            r(0x11, 0x04, 1, 0, 0, 0),
            r(0x11, 0x10, 0, 0, 1, 0x02),
            r(0x11, 0x10, 0, 1, 2, 0x24),
        ],
        3,
        |ee, _| ee.gpr[1] = u128::from(f32::MAX.to_bits()),
    );
    // ±max is 0x7FFFFFFF (the largest exponent is an ordinary one).
    assert_eq!(ee.fpu.fpr[1], 0x7FFF_FFFF);
    assert_eq!(ee.fpu.fpr[2], i32::MAX as u32);
}

/// The FPU's adder keeps one guard bit below the larger addend's last and
/// drops the rest, then rounds toward zero: one unit more than the exact
/// sum's when signs differ and bits go (D181).
#[test]
fn fpu_adds_keep_one_guard_bit() {
    // f1 + f2, f1 - f4 (ADD.S f3, SUB.S f5); ACC = f1, then ACC + f2 × f6
    // (ADDA.S f1, f0; MADD.S f7, f2, f6).
    let (ee, _) = run(
        &[
            r(0x11, 0x10, 2, 1, 3, 0x00),
            r(0x11, 0x10, 4, 1, 5, 0x01),
            r(0x11, 0x10, 0, 1, 0, 0x18),
            r(0x11, 0x10, 6, 2, 7, 0x1C),
        ],
        4,
        |ee, _| {
            // 1.0; -1.5 × 2^-24 (a bit below the guard bit); 2^-30 (all
            // of it below); 1.0.
            ee.fpu.fpr[1] = 0x3F80_0000;
            ee.fpu.fpr[2] = 0xB3C0_0000;
            ee.fpu.fpr[4] = 0x3080_0000;
            ee.fpu.fpr[6] = 0x3F80_0000;
        },
    );
    // 1 - 2^-24, not 1 - 1.5 × 2^-24 rounded down (0x3F7FFFFE).
    assert_eq!(ee.fpu.fpr[3], 0x3F7F_FFFF);
    // 1.0, not 0x3F7FFFFF.
    assert_eq!(ee.fpu.fpr[5], 0x3F80_0000);
    assert_eq!(ee.fpu.fpr[7], 0x3F7F_FFFF);
}

#[test]
fn tlb_refill_and_modified_exceptions() {
    // SW r1, 0(r2); with r2 = 0x40000000, which nothing maps.
    let (ee, _) = run(&[imm(0x2B, 2, 1, 0)], 1, |ee, _| {
        ee.cop0.regs[cop0::STATUS] = 0;
        ee.gpr[2] = 0x4000_0000;
    });
    // To the refill vector, as a store.
    assert_eq!(ee.pc, 0x8000_0000);
    assert_eq!((ee.cop0.regs[cop0::CAUSE] >> 2) & 31, 3);
    assert_eq!(ee.cop0.regs[cop0::BAD_VADDR], 0x4000_0000);
    assert_eq!(ee.cop0.regs[cop0::EPC], RESET_VECTOR);

    // A read-only page: the Modified exception, to the common vector.
    let (ee, bus) = run(&[imm(0x2B, 2, 1, 0)], 1, |ee, _| {
        let c = &mut ee.cop0;
        c.regs[cop0::STATUS] = 0;
        c.regs[cop0::INDEX] = 0;
        c.regs[cop0::ENTRY_HI] = 0x4000_0000;
        c.regs[cop0::ENTRY_LO0] = (0x10 << 6) | 0b011;
        c.regs[cop0::ENTRY_LO1] = 0b011;
        c.tlbwi();
        ee.gpr[2] = 0x4000_0000;
        ee.gpr[1] = 0x1234;
    });
    assert_eq!(ee.pc, 0x8000_0180);
    assert_eq!((ee.cop0.regs[cop0::CAUSE] >> 2) & 31, 1);
    let mut bus = bus;
    assert_eq!(bus.read32(0x1_0000), 0);
}

#[test]
fn multiply_accumulate_mmi() {
    // MMI2 (op 0x1C, funct 0x09): PMADDW (sa 0x00), PHMADH (sa 0x11),
    // PDIVBW (sa 0x1D).
    let mmi2 = |rs, rt, rd, sa| r(0x1C, rs, rt, rd, sa, 0x09);
    let (ee, _) = run(
        &[mmi2(1, 2, 3, 0x00), mmi2(1, 2, 4, 0x11), mmi2(5, 6, 0, 0x1D)],
        3,
        |ee, _| {
            // Words 0 and 2: 3 × -4 and 100000 × 100000, plus HI:LO (10 and 0).
            ee.gpr[1] = (100_000u128 << 64) | 3;
            ee.gpr[2] = (100_000u128 << 64) | (-4i32 as u32 as u128);
            ee.lo = 10;
            ee.gpr[5] =
                u128::from_le_bytes(std::array::from_fn(|k| [7u8, 0, 0, 0][k % 4])) | (u128::from(u32::MAX) << 96);
            ee.gpr[6] = 2;
        },
    );
    // PMADDW: 10 + 3 × -4 = -2; 10^10 in the upper doubleword.
    assert_eq!(ee.gpr[3] as u64, -2i64 as u64);
    assert_eq!((ee.gpr[3] >> 64) as u64, 10_000_000_000);
    // PHMADH, words 0: rs's halves (3, 0) by rt's (-4, -1), summed.
    assert_eq!(ee.gpr[4] as u32, -12i32 as u32);
    // PDIVBW: 7 / 2 in each word (but the last: -1 / 2), quotients in LO,
    // remainders in HI.
    assert_eq!(ee.lo as u32, 3);
    assert_eq!(ee.hi as u32, 1);
    assert_eq!((ee.lo >> 96) as u32, 0);
    assert_eq!((ee.hi >> 96) as u32, -1i32 as u32);
}

/// DI's write lands an instruction late: the next instruction still reads
/// EIE set (and writing that back keeps interrupts enabled, as the kernel
/// does when it starts a program).
#[test]
fn di_lands_an_instruction_late() {
    let di = 0x4200_0039;
    // MFC0 r1, Status (rd 12); then a NOP.
    let mfc0 = (0x10 << 26) | (1 << 16) | (12 << 11);
    let (ee, _) = run(&[di, mfc0, 0], 2, |ee, _| {
        ee.cop0.regs[cop0::STATUS] = cop0::STATUS_EIE;
    });
    assert_ne!(ee.gpr[1] as u32 & cop0::STATUS_EIE, 0);
    assert_eq!(ee.cop0.regs[cop0::STATUS] & cop0::STATUS_EIE, 0);
    // In user mode without EDI, DI does nothing.
    let (ee, _) = run(&[di, 0, 0], 2, |ee, _| {
        ee.cop0.regs[cop0::STATUS] = cop0::STATUS_EIE | 2 << 3;
    });
    assert_ne!(ee.cop0.regs[cop0::STATUS] & cop0::STATUS_EIE, 0);
}

#[test]
fn instructions_take_pcsx2s_cycles() {
    // ADDU r1, r0, r0; LW r2, 0(r0); SW r2, 0(r0); DIV r2, r1; DIV1 r2, r1;
    // LQ r3, 0(r0); MULT r2, r1; PADDW r3, r2, r1; PMULTW r3, r2, r1;
    // PDIVW r2, r1; MUL.S f3, f2, f1; SQRT.S f3, f1; RSQRT.S f3, f2, f1;
    // ADD.S f3, f2, f1; MFHI1 r4
    let program = [
        r(0, 0, 0, 1, 0, 0x21),
        imm(0x23, 0, 2, 0),
        imm(0x2B, 0, 2, 0),
        r(0, 2, 1, 0, 0, 0x1A),
        r(0x1C, 2, 1, 0, 0, 0x1A),
        imm(0x1E, 0, 3, 0),
        r(0, 2, 1, 0, 0, 0x18),
        r(0x1C, 2, 1, 3, 0, 0x08),
        r(0x1C, 2, 1, 3, 0x0C, 0x09),
        r(0x1C, 2, 1, 0, 0x0D, 0x09),
        r(0x11, 0x10, 1, 2, 3, 0x02),
        r(0x11, 0x10, 1, 0, 3, 0x04),
        r(0x11, 0x10, 1, 2, 3, 0x16),
        r(0x11, 0x10, 1, 2, 3, 0x00),
        r(0x1C, 0, 0, 4, 0, 0x10),
    ];
    let mut cycles = Vec::new();
    for n in 1..=program.len() {
        let (ee, _) = run(&program, n, |_, _| {});
        cycles.push(ee.cycles);
    }
    assert_eq!(cycles, [1, 3, 5, 19, 33, 35, 37, 39, 42, 64, 68, 74, 82, 83, 84]);
}

/// The EE waits for what is left of a VU0 program only: what it did since
/// starting it, VU0 ran beside.
#[test]
fn waits_for_the_rest_of_a_vu0_program() {
    // VCALLMS 0; n NOPs; QMFC2.I r1, vf1
    for (nops, stall) in [(0, 20), (5, 15), (19, 1), (20, 0), (30, 0)] {
        let mut program = vec![0x4A00_0038];
        program.resize(1 + nops, 0);
        program.push(0x4821_0801);
        let (ee, bus) = run(&program, program.len(), |_, bus| {
            // 21 instructions, the E bit on the 20th.
            for k in 0..21 {
                let e = if k == 19 { 1u32 << 30 } else { 0 };
                bus.vu0.micro[8 * k + 4..8 * k + 8].copy_from_slice(&(e | 0x2FF).to_le_bytes());
                bus.vu0.micro[8 * k..8 * k + 4].copy_from_slice(&0x8000_033Cu32.to_le_bytes());
            }
        });
        assert_eq!(ee.cycles, 2 + nops as u64 + stall, "{nops} NOPs");
        assert_eq!(bus.vu0.apart, 0);
    }
}

/// A VU0 program waiting for a VI register goes on as the EE writes it,
/// with the data of then: the EE loads the next without waiting (Rayman M's
/// skinning).
#[test]
fn a_woken_vu0_program_takes_the_data_it_was_woken_for() {
    // VCALLMS 0; CTC2 r8, vi6; LQC2 vf2, 0x20(r0)
    let program = [0x4A00_0038, 0x48C8_3000, 0xD802_0020];
    let (_, bus) = run(&program, program.len(), |ee, bus| {
        ee.gpr[8] = 1;
        bus.vu0.vf[2] = [1, 2, 3, 4].map(|x| f32::to_bits(x as f32));
        // IBEQ vi6, vi0, itself; NOP; ADDx vf1, vf2, vf0x; NOP[E]; NOP
        let micro: [(u32, u32); 5] = [
            (0x0000_02FF, 0x5006_07FF),
            (0x2FF, 0x8000_033C),
            (0x01E0_1040, 0x8000_033C),
            (0x4000_02FF, 0x8000_033C),
            (0x2FF, 0x8000_033C),
        ];
        for (k, (upper, lower)) in micro.into_iter().enumerate() {
            bus.vu0.micro[8 * k..8 * k + 4].copy_from_slice(&lower.to_le_bytes());
            bus.vu0.micro[8 * k + 4..8 * k + 8].copy_from_slice(&upper.to_le_bytes());
        }
    });
    assert_eq!(bus.vu0.vf[1], [1, 2, 3, 4].map(|x| f32::to_bits(x as f32)));
    assert_eq!(bus.vu0.vf[2], [0; 4]);
}

/// The loads `ipu_load` does give what the bus reads, and change nothing
/// else; it leaves the others.
#[test]
fn ipu_registers_loaded_from_compiled_code() {
    let mut bus = Bus::new(&[]);
    let mut ee = Ee::new();
    ee.gpr[4] = u128::from(0xB000_2000_u32 as i32 as i64 as u64);
    let load = |op: u32, at: u32| op << 26 | 4 << 21 | 5 << 16 | at;
    let mut quick = [0; 4];
    // FIFO: empty, then 1 to 3 quadwords, the bit pointer near the end of
    // the first (BCLR), then FDEC's data.
    for step in 0..6 {
        match step {
            1 => bus.write32(0x1000_2000, 100),
            2..=4 => bus.write128(0x1000_7010, 0x8123_4567_89AB_CDEF_1122_3344_5566_7788 << step),
            5 => bus.write32(0x1000_2000, 4 << 28 | 3),
            _ => {}
        }
        for (k, (op, at)) in [(0x37, 0), (0x23, 0x10), (0x23, 0x20), (0x37, 0x30)]
            .into_iter()
            .enumerate()
        {
            ee.gpr[5] = 0x55 << 64 | 7;
            let i = load(op, at);
            let before = (ee.cycles, ee.pc, ee.next_pc);
            if ee.ipu_load(i, &mut bus) {
                quick[k] += 1;
                let got = ee.gpr[5];
                assert_eq!(before, (ee.cycles, ee.pc, ee.next_pc));
                ee.gpr[5] = 0x55 << 64 | 7;
                ee.execute(i, &mut bus);
                assert_eq!(got, ee.gpr[5], "step {step}, {at:X}");
            }
        }
    }
    assert_eq!(quick, [6, 6, 6, 3]);
    // Other widths, registers, addresses and instructions.
    ee.gpr[4] = u128::from(0xB000_2000_u32 as i32 as i64 as u64);
    for i in [
        load(0x23, 0x30),
        load(0x37, 0x10),
        load(0x24, 0x10),
        load(0x2B, 0x10),
        load(0x23, 0x1010),
    ] {
        assert!(!ee.ipu_load(i, &mut bus));
    }
}

/// The GS's CSR, looked at for its FIFO only (LD or LW, then ANDI over the
/// same register): its SIGNAL and FINISH read as 0 in between, masked
/// interrupts allowing, and the result is the same.
#[test]
fn csr_read_for_the_fifo_only() {
    let csr = |load: u32, next: u32, imr: u64| {
        let program = [imm(0x0F, 0, 3, 0x1200), imm(0x0D, 3, 3, 0x1000), load, next];
        let (mut ee, mut bus) = run(&program, 2, |_, bus| {
            bus.gs.write_reg(0x60, 1 | 1 << 32);
            bus.gs.write_reg(0x61, 0);
            bus.gs.write64(0x1010, imr);
        });
        ee.step(&mut bus);
        let loaded = ee.gpr[2] as u64;
        ee.step(&mut bus);
        (loaded & 3, ee.gpr[2] as u64)
    };
    let (ld, lw) = (imm(0x37, 3, 2, 0), imm(0x23, 3, 2, 0));
    let fifo = imm(0x0C, 2, 2, 0xC000);
    for load in [ld, lw] {
        assert_eq!(csr(load, fifo, 0xFF00), (0, 0x4000));
        // Their interrupts not masked; bits of theirs kept; another register.
        assert_eq!(csr(load, fifo, 0xFE00), (3, 0x4000));
        assert_eq!(csr(load, imm(0x0C, 2, 2, 0xC002), 0xFF00), (3, 0x4002));
        assert_eq!(csr(load, imm(0x0C, 2, 4, 0xC000), 0xFF00).0, 3);
    }
}
