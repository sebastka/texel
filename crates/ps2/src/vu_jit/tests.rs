//! The compiler's output is valid WebAssembly, for every instruction, and
//! records the instructions it compiled. (That compiled programs run as the
//! interpreter does is checked in WebAssembly itself, on a game:
//! frontend/scripts/check-ps2-vu.mjs.)

use super::compile;

const NOP: u32 = 0x2FF;
const LNOP: u32 = 0x8000_033C;
const E: u32 = 1 << 30;

/// Micro memory holding (upper, lower) pairs from 0.
fn micro(prog: &[(u32, u32)]) -> Vec<u8> {
    let mut m = vec![0u8; 16 * 1024];
    for (k, (u, l)) in prog.iter().enumerate() {
        m[k * 8..k * 8 + 4].copy_from_slice(&l.to_le_bytes());
        m[k * 8 + 4..k * 8 + 8].copy_from_slice(&u.to_le_bytes());
    }
    m
}

fn compiled(prog: &[(u32, u32)]) -> super::Compiled {
    let c = compile(&micro(prog), 0, &[], 1024, [7, 8], true, false, 0).expect("a program");
    let mut v = wasmparser::Validator::new();
    if let Err(e) = v.validate_all(&c.module) {
        panic!("invalid module: {e}");
    }
    c
}

/// An upper instruction: funct with fd 3, fs 1, ft 2, all lanes.
fn up(funct: u32) -> u32 {
    (0xF << 21) | (2 << 16) | (1 << 11) | (3 << 6) | funct
}

/// A special-table upper instruction (op 0x00..0x7F).
fn up_special(op: u32) -> u32 {
    (0xF << 21) | (2 << 16) | (1 << 11) | ((op >> 2) << 6) | 0x3C | (op & 3)
}

/// A special-table lower instruction.
fn low_special(op: u32, it: u32, is: u32) -> u32 {
    (0x40 << 25) | (0xF << 21) | (it << 16) | (is << 11) | ((op >> 2) << 6) | 0x3C | (op & 3)
}

#[test]
fn every_upper_instruction() {
    let mut prog = Vec::new();
    for funct in 0..0x30 {
        prog.push((up(funct), LNOP));
    }
    for op in 0..0x30 {
        prog.push((up_special(op), LNOP));
    }
    // Partial masks, ACC, and VF0 as the destination.
    prog.push(((0x5 << 21) | (2 << 16) | (1 << 11) | 0x28, LNOP));
    prog.push(((0x8 << 21) | (2 << 16) | (1 << 11) | 0x2A, LNOP));
    // The I bit: the lower word is I.
    prog.push((up(0x1E) | (1 << 31), 0x3F80_0000));
    prog.push((NOP | E, LNOP));
    prog.push((NOP, LNOP));
    let c = compiled(&prog);
    assert_eq!(c.words.len(), prog.len());
}

#[test]
fn every_lower_instruction() {
    let i = |op: u32, it: u32, is: u32, imm: u32| (op << 25) | (0xF << 21) | (it << 16) | (is << 11) | (imm & 0x7FF);
    let mut prog = vec![
        (NOP, i(0x00, 2, 1, 4)),
        (NOP, i(0x01, 2, 1, 0x7FF)),
        (NOP, i(0x04, 2, 1, 4)),
        (NOP, i(0x05, 2, 1, 4)),
        (NOP, i(0x08, 2, 1, 5)),
        (NOP, i(0x09, 2, 1, 5)),
    ];
    for op in [0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x1A, 0x1B, 0x1C] {
        prog.push((NOP, i(op, 2, 1, 0x123)));
    }
    for funct in 0x30..=0x35 {
        prog.push((NOP, (0x40 << 25) | (2 << 16) | (1 << 11) | (3 << 6) | funct));
    }
    for op in [
        0x30, 0x31, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x3B, 0x3C, 0x3D, 0x3E, 0x3F, 0x40, 0x41, 0x42, 0x43,
        0x64, 0x68, 0x69, 0x6C, 0x70, 0x78, 0x7C, 0x7E,
    ] {
        prog.push((NOP, low_special(op, 2, 1)));
        // VF0 and VI0 as destinations.
        prog.push((NOP, low_special(op, 0, 0)));
    }
    prog.push((NOP | E, LNOP));
    prog.push((NOP, LNOP));
    let c = compiled(&prog);
    assert_eq!(c.words.len(), prog.len());
}

/// XGKICK's packet goes after the next instruction: a call after it in
/// its block, or, the XGKICK a block's last (a delay slot), one if pending
/// after each block's first instruction.
#[test]
fn xgkick_sends_after_the_next_instruction() {
    let xgkick = |is: u32| (0x40 << 25) | (is << 11) | (0x1B << 6) | 0x3C;
    let ibne = |it: u32, is: u32, off: i32| (0x29 << 25) | (it << 16) | (is << 11) | (off as u32 & 0x7FF);
    let prog = [
        (NOP, xgkick(1)),
        (NOP, LNOP),
        // 2: a loop whose delay slot kicks.
        (NOP, ibne(1, 0, -1)),
        (NOP, xgkick(1)),
        (NOP | E, LNOP),
        (NOP, LNOP),
    ];
    let c = compiled(&prog);
    let mut pcs: Vec<u32> = c.words.iter().map(|&(pc, _)| pc).collect();
    pcs.sort_unstable();
    pcs.dedup();
    assert_eq!(pcs, (0..6).collect::<Vec<_>>());
}

/// VU0's loops that change nothing (`vu::spins`), closed by a conditional
/// branch, a branch to itself and a jump through a register: the module is
/// valid, and all of it compiled.
#[test]
fn vu0_loops_that_wait() {
    let ibeq = |it: u32, is: u32, off: i32| (0x28 << 25) | (it << 16) | (is << 11) | (off as u32 & 0x7FF);
    let b = |off: i32| (0x20 << 25) | (off as u32 & 0x7FF);
    let jr = |is: u32| (0x24 << 25) | (is << 11);
    let prog = [
        // 0: until VI1 is not 0.
        (NOP, LNOP),
        (NOP, ibeq(0, 1, -2)),
        (NOP, LNOP),
        // 3: past 6 unless VI2 is 0; there, itself.
        (NOP, ibeq(0, 2, 3)),
        (NOP, LNOP),
        (NOP, jr(3)),
        (NOP, LNOP),
        (NOP, b(-1)),
        (NOP, LNOP),
    ];
    let c = compile(&micro(&prog)[..4096], 0, &[], 256, [7, 8], true, false, 0).expect("a program");
    let mut v = wasmparser::Validator::new();
    if let Err(e) = v.validate_all(&c.module) {
        panic!("invalid module: {e}");
    }
    let mut pcs: Vec<u32> = c.words.iter().map(|&(pc, _)| pc).collect();
    pcs.sort_unstable();
    pcs.dedup();
    assert_eq!(pcs, (0..9).collect::<Vec<_>>());
}

#[test]
fn loops_branches_and_subroutines() {
    let iaddiu = |it: u32, is: u32, imm: u32| (0x08 << 25) | (it << 16) | (is << 11) | imm;
    let isubiu = |it: u32, is: u32, imm: u32| (0x09 << 25) | (it << 16) | (is << 11) | imm;
    let ibne = |it: u32, is: u32, off: i32| (0x29 << 25) | (it << 16) | (is << 11) | (off as u32 & 0x7FF);
    let bal = |it: u32, off: i32| (0x21 << 25) | (it << 16) | (off as u32 & 0x7FF);
    let jr = |is: u32| (0x24 << 25) | (is << 11);
    let prog = [
        (NOP, iaddiu(1, 0, 3)),
        // 1: loop
        (NOP, isubiu(1, 1, 1)),
        (NOP, ibne(1, 0, -2)),
        (NOP, LNOP),
        // 4: call 8, returning to 6
        (NOP, bal(15, 3)),
        (NOP, LNOP),
        (NOP | E, LNOP),
        (NOP, LNOP),
        // 8: the subroutine
        (NOP, iaddiu(2, 2, 1)),
        (NOP, jr(15)),
        (NOP, LNOP),
    ];
    let c = compiled(&prog);
    // Every instruction compiled, some in two blocks.
    let mut pcs: Vec<u32> = c.words.iter().map(|&(pc, _)| pc).collect();
    pcs.sort_unstable();
    pcs.dedup();
    assert_eq!(pcs, (0..11).collect::<Vec<_>>());
}

#[test]
fn rare_cases_stop_for_the_interpreter() {
    let b = |off: i32| (0x20 << 25) | (off as u32 & 0x7FF);
    let ibne = (0x29 << 25) | (1 << 16) | 2;
    // A branch in a delay slot, an E bit on a conditional branch: not
    // compiled. On another, it is.
    let c = compiled(&[(NOP, LNOP), (NOP, b(2)), (NOP, b(2)), (NOP, LNOP)]);
    assert_eq!(c.words.len(), 1);
    let c = compiled(&[(NOP | E, ibne), (NOP, LNOP)]);
    assert!(c.words.is_empty());
    let c = compiled(&[(NOP | E, b(2)), (NOP, LNOP)]);
    assert_eq!(c.words.len(), 2);
}

#[test]
fn entries_found_at_run_time_start_blocks() {
    let iaddiu = |it: u32, is: u32, imm: u32| (0x08 << 25) | (it << 16) | (is << 11) | imm;
    let jr = |is: u32| (0x24 << 25) | (is << 11);
    // vi1 = 3; JR vi1 (to 3, just after its delay slot); then on to the end.
    let prog = [
        (NOP, iaddiu(1, 0, 3)),
        (NOP, jr(1)),
        (NOP, LNOP),
        (NOP, iaddiu(2, 2, 1)),
        (NOP | E, LNOP),
        (NOP, LNOP),
    ];
    let without = compile(&micro(&prog), 0, &[], 1024, [7, 8], false, false, 0).expect("a program");
    assert!(!without.starts.contains(&3));
    let with = compile(&micro(&prog), 0, &[3], 1024, [7, 8], false, false, 0).expect("a program");
    assert!(with.starts.contains(&3));
    let mut v = wasmparser::Validator::new();
    v.validate_all(&with.module).expect("valid");
    assert_eq!(with.words.len(), prog.len());
}

/// A game that changes part of its microcode in the middle of a frame, and
/// back at the next one's start: once each version was compiled with the
/// jumps it takes, nothing is compiled any more.
#[test]
fn versions_with_the_jumps_they_take() {
    use super::{Program, Ran, VuBackend, VuJit};
    use crate::{gif::Gif, gs::Gs, vu::Vu};

    /// Its programs all stop at the PC in VI1.
    struct Stops(u32);
    impl VuBackend for Stops {
        fn install(&mut self, _: &[u8]) -> Option<u32> {
            self.0 += 1;
            Some(self.0)
        }
        fn release(&mut self, _: u32) {}
        fn call(&mut self, _: u32, vu: &mut Vu, _: &mut Gif, _: &mut Gs) -> u32 {
            vu.pc = u32::from(vu.vi[1]);
            1
        }
        fn helper_index(&self) -> u32 {
            7
        }
        fn quotient_index(&self) -> u32 {
            8
        }
    }

    // JR VI1, and code at 10 and at 100: what changes.
    let mut prog = vec![(NOP | E, LNOP); 128];
    prog[0] = (NOP, 0x24 << 25 | 1 << 11);
    let first = micro(&prog);
    prog[100] = (up(0x28) | E, LNOP);
    let second = micro(&prog);

    let (mut vu, mut gif, mut gs) = (Vu::new(1), Gif::default(), Gs::default());
    let mut jit = VuJit::new(Box::new(Stops(0)));
    let mut compiled = Vec::new();
    for _ in 0..6 {
        for (code, jumps) in [(&first, [10, 20]), (&second, [10, 100])] {
            vu.micro.copy_from_slice(code);
            vu.micro_gen += 1;
            for _ in 0..4 {
                for to in jumps {
                    vu.pc = 0;
                    vu.vi[1] = to;
                    if !jit.find(0, &vu) {
                        assert!(jit.compile(0, &vu, Vec::new()));
                    }
                    let has = |p: &Program| p.starts.contains(&u32::from(to));
                    if !has(&jit.starts[0].programs[0]) {
                        assert_eq!(jit.call(0, &mut vu, &mut gif, &mut gs), Ran::Stopped);
                        let p = &jit.starts[0].programs[0];
                        assert!(has(p) && p.is_in(&vu.micro));
                    }
                }
            }
        }
        compiled.push(jit.stats.compiled);
    }
    assert_eq!(compiled[1..], [compiled[1]; 5], "{compiled:?}");
}

/// A program compiled with sticky flags set runs only with them set; one
/// that works out flags set already gives way to a version that does not.
#[test]
fn versions_by_sticky_flags() {
    use super::{VuBackend, VuJit, WASTED};
    use crate::gif::Gif;
    use crate::gs::Gs;
    use crate::vu::Vu;

    struct Ends(u32);
    impl VuBackend for Ends {
        fn install(&mut self, _: &[u8]) -> Option<u32> {
            self.0 += 1;
            Some(self.0)
        }
        fn release(&mut self, _: u32) {}
        fn call(&mut self, _: u32, _: &mut Vu, _: &mut Gif, _: &mut Gs) -> u32 {
            0
        }
        fn helper_index(&self) -> u32 {
            7
        }
        fn quotient_index(&self) -> u32 {
            8
        }
    }
    let (mut gif, mut gs) = (Gif::default(), Gs::default());
    let start = |lower: u32| {
        let mut vu = Vu::new(1);
        let prog = [(up(0x28), lower), (NOP | E, LNOP), (NOP, LNOP)];
        let code = micro(&prog);
        vu.micro[..code.len()].copy_from_slice(&code);
        (vu, VuJit::new(Box::new(Ends(0))))
    };

    let (mut vu, mut jit) = start(LNOP);
    vu.status = 0x3C0;
    assert!(jit.compile(0, &vu, Vec::new()));
    assert!(jit.find(0, &vu));
    // Cleared: it does not run, another does.
    vu.status = 0;
    assert!(!jit.find(0, &vu));
    assert!(jit.compile(0, &vu, Vec::new()));
    // Set again: that one still may, then the first goes first again.
    vu.status = 0x3C0;
    for _ in 0..WASTED {
        assert!(jit.find(0, &vu));
        jit.call(0, &mut vu, &mut gif, &mut gs);
    }
    assert_eq!(jit.starts[0].programs[0].sticky, 0xF);
    assert_eq!(jit.stats.compiled, 2);

    // FSSET 0 may clear them: one version, for none set.
    let (mut vu, mut jit) = start(0x15 << 25);
    vu.status = 0x3C0;
    assert!(jit.compile(0, &vu, Vec::new()));
    for _ in 0..2 * WASTED {
        assert!(jit.find(0, &vu));
        jit.call(0, &mut vu, &mut gif, &mut gs);
    }
    assert_eq!((jit.starts[0].programs[0].sticky, jit.stats.compiled), (0, 1));
}
