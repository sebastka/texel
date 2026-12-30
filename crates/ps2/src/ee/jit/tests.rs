//! The compiler's output is valid WebAssembly, and its blocks end where
//! they should. (That compiled blocks run as the interpreter does is checked
//! in WebAssembly itself: frontend/scripts/check-ps2-compiler.mjs.)

use super::SEGMENT;
use super::compile::{Places, Source, compile, idle_candidate};
use crate::bus::Bus;
use crate::ee::Ee;

const VA: u32 = 0x0010_0000;

const PLACES: Places = Places {
    direct: 0x10_0000,
    codes: 0x97_0000,
    lines: 0x98_0000,
    slots: Some(0x90_0000),
    exact: false,
    divider: false,
    exact_fpu: false,
    alone: 8,
};

fn r(rs: u32, rt: u32, rd: u32, sa: u32, funct: u32) -> u32 {
    (rs << 21) | (rt << 16) | (rd << 11) | (sa << 6) | funct
}

fn i(op: u32, rs: u32, rt: u32, imm: u16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | u32::from(imm)
}

/// A branch from word `from` to word `to` of the block.
fn rel(from: usize, to: usize) -> u16 {
    (to as i32 - from as i32 - 1) as i16 as u16
}

fn compiled(words: Vec<u32>) -> super::Compiled {
    compiled_with(words, Vec::new())
}

fn compiled_with(words: Vec<u32>, idle: Vec<u32>) -> super::Compiled {
    let c = compile(&Source { va: VA, words, idle }, 7, PLACES).expect("a block");
    let mut v = wasmparser::Validator::new();
    if let Err(e) = v.validate_all(&super::batch(&[&c])) {
        panic!("invalid module: {e}");
    }
    c
}

#[test]
fn integer_instructions() {
    let mut words = Vec::new();
    for funct in [
        0x00, 0x02, 0x03, 0x04, 0x06, 0x07, 0x0A, 0x0B, 0x0F, 0x10, 0x11, 0x12, 0x13, 0x14, 0x16, 0x17, 0x20, 0x21,
        0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2A, 0x2B, 0x2C, 0x2D, 0x2E, 0x2F, 0x38, 0x3A, 0x3B, 0x3C, 0x3E, 0x3F,
    ] {
        words.push(r(4, 5, 6, 7, funct));
    }
    for op in [0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x18, 0x19, 0x2F, 0x33] {
        words.push(i(op, 4, 5, 0x8001));
    }
    // Writes to r0 compile to nothing.
    words.push(r(4, 5, 0, 0, 0x21));
    let n = words.len() as u32;
    let c = compiled(words);
    // It starts with the instructions up to its first check left.
    assert_eq!((c.words, c.native, c.first), (n, n, SEGMENT as u32));
}

#[test]
fn loads_stores_and_the_interpreter() {
    let words = vec![
        i(0x20, 29, 8, 4),
        i(0x21, 29, 8, 4),
        i(0x23, 29, 8, 4),
        i(0x24, 29, 8, 4),
        i(0x25, 29, 8, 4),
        i(0x27, 29, 8, 4),
        i(0x37, 29, 8, 8),
        i(0x1E, 29, 8, 16),
        i(0x28, 29, 8, 4),
        i(0x29, 29, 8, 4),
        i(0x2B, 29, 8, 4),
        i(0x3F, 29, 8, 8),
        i(0x1F, 29, 8, 16),
        // A load to r0: the interpreter's.
        i(0x23, 29, 0, 4),
        // MFC0 from Count: the interpreter's; PMADDH.
        (0x10 << 26) | (4 << 16) | (9 << 11),
        (0x1C << 26) | r(4, 5, 6, 0x10, 0x09),
    ];
    let c = compiled(words);
    // The loads and stores compile (with the interpreter for slow paths).
    assert_eq!((c.words, c.native), (16, 14));
}

#[test]
fn products_and_unaligned_doublewords() {
    let mmi = |funct: u32| (0x1C << 26) | r(4, 5, 6, 0, funct);
    let words = vec![
        // MULT, MULTU, and the second pipeline's; MFHI1 to MTLO1.
        r(4, 5, 6, 0, 0x18),
        r(4, 5, 0, 0, 0x19),
        mmi(0x18),
        mmi(0x19),
        mmi(0x10),
        mmi(0x11),
        mmi(0x12),
        mmi(0x13),
        // MFSA, MTSA.
        r(0, 0, 6, 0, 0x28),
        r(4, 0, 0, 0, 0x29),
        // LDL, LDR, SDL, SDR.
        i(0x1A, 29, 8, 7),
        i(0x1B, 29, 8, 0),
        i(0x2C, 29, 8, 7),
        i(0x2D, 29, 8, 0),
        // LWL, LWR, SWL, SWR.
        i(0x22, 29, 8, 3),
        i(0x26, 29, 8, 0),
        i(0x2A, 29, 8, 3),
        i(0x2E, 29, 8, 0),
        // MFC0 of Status; of Count: the interpreter's. Neither ends it.
        (0x10 << 26) | r(0, 8, 12, 0, 0),
        (0x10 << 26) | r(0, 8, 9, 0, 0),
        i(0x09, 8, 8, 1),
    ];
    let c = compiled(words);
    assert_eq!((c.words, c.native), (21, 20));
}

#[test]
fn fpu_and_vu0_moves() {
    let cop = |op: u32, rs: u32, rt: u32, rd: u32| (op << 26) | (rs << 21) | (rt << 16) | (rd << 11);
    let words = vec![
        // LWC1, SWC1, LQC2, SQC2.
        i(0x31, 29, 3, 4),
        i(0x39, 29, 3, 4),
        i(0x36, 29, 3, 16),
        i(0x3E, 29, 3, 16),
        // MFC1, MTC1, QMFC2, QMTC2.
        cop(0x11, 0x00, 8, 3),
        cop(0x11, 0x04, 8, 3),
        cop(0x12, 0x01, 8, 3),
        cop(0x12, 0x05, 8, 3),
        // To r0 and VF0: nothing, or the interpreter's for LQC2.
        cop(0x12, 0x01, 0, 3),
        cop(0x12, 0x05, 8, 0),
        i(0x36, 29, 0, 16),
        // CFC2 and CTC2 of VI3; of FBRST, and VCALLMS: the interpreter's.
        cop(0x12, 0x02, 8, 3),
        cop(0x12, 0x06, 8, 3),
        cop(0x12, 0x06, 8, 28),
        cop(0x12, 0x10, 0, 0) | 0x38,
    ];
    let c = compiled(words);
    assert_eq!((c.words, c.native), (15, 12));
}

#[test]
fn vu0_macro_instructions() {
    // COP2 with the CO bit: fd 3, fs 1, ft 2, all lanes.
    let base = (0x12 << 26) | (0x1F << 21) | (2 << 16) | (1 << 11);
    let vop = |funct: u32| base | (3 << 6) | funct;
    let special = |op: u32| base | ((op >> 2) << 6) | 0x3C | (op & 3);
    let mut words: Vec<u32> = (0..0x30).map(vop).collect();
    let uppers: Vec<u32> = (0..0x30).filter(|&op| op != 0x2B && op != 0x2F).collect();
    words.extend(uppers.iter().map(|&op| special(op)));
    // Its NOP, the integer ones, moves, divisions, WAITQ, random numbers.
    words.extend([0x30, 0x31, 0x32, 0x34, 0x35].map(vop));
    words.extend(
        [
            0x2F, 0x30, 0x31, 0x38, 0x39, 0x3A, 0x3B, 0x3C, 0x3D, 0x40, 0x41, 0x42, 0x43,
        ]
        .map(special),
    );
    // LQI, SQI, ILWR: the interpreter's.
    words.extend([0x34, 0x35, 0x3E].map(special));
    // In blocks of at most `MAX_LEN`.
    let (mut total, mut native) = (0, 0);
    for chunk in words.chunks(32) {
        let c = compiled(chunk.to_vec());
        assert_eq!(c.words, chunk.len() as u32);
        (total, native) = (total + c.words, native + c.native);
    }
    assert_eq!((total, native), (words.len() as u32, words.len() as u32 - 3));
}

#[test]
fn mmi_instructions() {
    let mmi = |funct: u32, sa: u32| (0x1C << 26) | r(4, 5, 6, sa, funct);
    let mut words = Vec::new();
    for sa in [
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18,
        0x19, 0x1A, 0x1B,
    ] {
        words.push(mmi(0x08, sa));
    }
    // ..., QFSRV.
    for sa in [
        0x02, 0x03, 0x06, 0x07, 0x0A, 0x12, 0x14, 0x15, 0x16, 0x18, 0x19, 0x1A, 0x1B,
    ] {
        words.push(mmi(0x28, sa));
    }
    // MTSAB, MTSAH.
    words.extend([0x18, 0x19].map(|rt| i(0x01, 4, rt, 0x1234)));
    for sa in [0x0E, 0x12, 0x13] {
        words.push(mmi(0x09, sa));
        words.push(mmi(0x29, sa));
    }
    // PINTH, PEXEH, PREVH, PEXEW, PROT3W; PINTEH, PEXCH, PCPYH, PEXCW.
    for sa in [0x0A, 0x1A, 0x1B, 0x1E, 0x1F] {
        words.push(mmi(0x09, sa));
    }
    for sa in [0x0A, 0x1A, 0x1B, 0x1E] {
        words.push(mmi(0x29, sa));
    }
    for funct in [0x34, 0x36, 0x37, 0x3C, 0x3E, 0x3F] {
        words.push(mmi(funct, 7));
    }
    // PMADDH, PMSUBH, PMULTH; PMFHL.LW, UW, LH, SH.
    words.extend([0x10, 0x14, 0x1C].map(|sa| mmi(0x09, sa)));
    words.extend([0, 1, 3, 4].map(|sa| mmi(0x30, sa)));
    let n = words.len() as u32;
    // PADDSW, PMFHL.SLW: the interpreter's.
    words.extend([mmi(0x08, 0x10), mmi(0x30, 2)]);
    let (mut total, mut native) = (0, 0);
    for chunk in words.chunks(32) {
        let c = compiled(chunk.to_vec());
        (total, native) = (total + c.words, native + c.native);
    }
    assert_eq!((total, native), (n + 2, n));
}

#[test]
fn fpu_instructions() {
    let single = |funct: u32| (0x11 << 26) | (0x10 << 21) | (2 << 16) | (1 << 11) | (3 << 6) | funct;
    let mut words: Vec<u32> = [
        0x00, 0x01, 0x02, 0x05, 0x06, 0x07, 0x18, 0x19, 0x1A, 0x1C, 0x1D, 0x1E, 0x1F, 0x24, 0x30, 0x32, 0x34, 0x36,
    ]
    .map(single)
    .to_vec();
    // CVT.S.W.
    words.push((0x11 << 26) | (0x14 << 21) | (1 << 11) | (3 << 6) | 0x20);
    // DIV, SQRT, RSQRT, MAX, MIN.
    words.extend([0x03, 0x04, 0x16, 0x28, 0x29].map(single));
    // CFC1, CTC1 of FCR31; of FCR0: the interpreter's.
    let n = words.len() as u32 + 2;
    for (rs, rd) in [(2, 31), (6, 31), (2, 0)] {
        words.push((0x11 << 26) | (rs << 21) | (2 << 16) | (rd << 11));
    }
    let c = compiled(words);
    assert_eq!((c.words, c.native), (n + 1, n));
}

/// With the console's units (`Places::exact_fpu`), DIV, SQRT and RSQRT are
/// the interpreter's, and MUL, MULA and the MADD family compiled with the
/// interpreter's for the products the multiplier may cut.
#[test]
fn fpu_exact_units() {
    let single = |funct: u32| (0x11 << 26) | (0x10 << 21) | (2 << 16) | (1 << 11) | (3 << 6) | funct;
    let words: Vec<u32> = [0x00, 0x02, 0x03, 0x04, 0x16, 0x1A, 0x1C].map(single).to_vec();
    let compile = |exact_fpu| {
        let places = Places {
            direct: 0x10_0000,
            codes: 0x97_0000,
            lines: 0x98_0000,
            slots: Some(0x90_0000),
            exact: false,
            divider: false,
            exact_fpu,
            alone: 8,
        };
        let c = compile(
            &Source {
                va: VA,
                words: words.clone(),
                idle: Vec::new(),
            },
            7,
            places,
        )
        .expect("a block");
        wasmparser::Validator::new()
            .validate_all(&super::batch(&[&c]))
            .expect("a valid module");
        c
    };
    let (plain, exact) = (compile(false), compile(true));
    assert_eq!((plain.words, plain.native), (7, 7));
    // ADD, MUL, MULA, MADD: compiled; DIV, SQRT, RSQRT: interpreted.
    assert_eq!((exact.words, exact.native), (7, 4));
}

#[test]
fn every_branch() {
    let nop = 0;
    let branches = [
        (0x02 << 26) | ((VA >> 2) & 0x03FF_FFFF),
        (0x03 << 26) | ((VA >> 2) & 0x03FF_FFFF),
        r(31, 0, 0, 0, 0x08),
        r(4, 0, 31, 0, 0x09),
    ];
    for b in branches {
        // A jump ends the block, after its delay slot.
        let c = compiled(vec![r(4, 5, 6, 0, 0x21), b, r(4, 5, 7, 0, 0x21), nop, nop]);
        assert_eq!((c.words, c.first), (3, 3));
    }
    for op in [0x04, 0x05, 0x06, 0x07, 0x14, 0x15, 0x16, 0x17] {
        let words = vec![i(op, 4, 5, rel(0, 3)), nop, nop, nop];
        // Conditional: the block goes on past it.
        let c = compiled(words);
        // A branch first: it runs with its delay slot.
        assert_eq!((c.words, c.first), (4, 2));
    }
    // BC1F, BC1T, BC1FL, BC1TL.
    for rt in 0..4 {
        let c = compiled(vec![i(0x11, 8, rt, rel(0, 3)), nop, nop]);
        assert_eq!((c.words, c.first), (3, 2));
    }
    for rt in [0x00, 0x01, 0x02, 0x03, 0x10, 0x11, 0x12, 0x13] {
        let c = compiled(vec![i(0x01, 4, rt, rel(0, 3)), nop, nop]);
        assert_eq!((c.words, c.first), (3, 2));
    }
}

#[test]
fn segments_and_stops() {
    let nop = 0;
    let words = vec![
        nop,
        i(0x05, 4, 0, rel(1, 6)),
        nop,
        nop,
        nop,
        i(0x04, 4, 5, rel(5, 0)),
        nop,
        // SYSCALL: the interpreter must look again after it.
        r(0, 0, 0, 0, 0x0C),
        nop,
    ];
    let c = compiled(words);
    assert_eq!((c.words, c.first), (8, 3));
    // A segment is cut at `SEGMENT`, but not between a branch and its slot.
    for (before, first) in [(SEGMENT - 2, SEGMENT), (SEGMENT - 1, SEGMENT + 1), (SEGMENT, SEGMENT)] {
        let mut words = vec![nop; before];
        words.extend([i(0x04, 4, 5, 4), nop, nop]);
        assert_eq!(compiled(words).first as usize, first);
    }
    // A branch whose delay slot is another branch: not compiled.
    let c = compiled(vec![nop, i(0x04, 4, 5, 4), i(0x04, 4, 5, 4), nop]);
    assert_eq!(c.words, 1);
}

/// MTC0 to EPC, ErrorEPC and Status are compiled, the block going on after
/// them; to other registers, they end it. None goes in a delay slot.
#[test]
fn moves_to_cop0() {
    let nop = 0;
    let mtc0 = |rt: u32, rd: u32| (0x10 << 26) | (4 << 21) | (rt << 16) | (rd << 11);
    let c = compiled(vec![mtc0(4, 14), mtc0(4, 30), mtc0(4, 12), nop, mtc0(4, 11), nop]);
    assert_eq!((c.words, c.native), (5, 4));
    // MFC0 from Cause: compiled too (the interpreter's when Count may reach
    // Compare).
    let c = compiled(vec![(0x10 << 26) | (4 << 16) | (13 << 11), nop]);
    assert_eq!((c.words, c.native), (2, 2));
    // Status in a delay slot: the branch is left out.
    let c = compiled(vec![nop, i(0x04, 4, 5, 4), mtc0(4, 12), nop]);
    assert_eq!(c.words, 1);
}

#[test]
fn idle_loops_stay_with_the_interpreter() {
    let beq_back = i(0x04, 0, 0, rel(2, 0));
    assert_eq!(idle_candidate(beq_back, VA + 8), Some(VA));
    let c = compiled_with(vec![0, 0, beq_back, 0], vec![VA + 8]);
    assert_eq!(c.words, 2);
    // Not an idle loop: compiled.
    let c = compiled(vec![0, 0, beq_back, 0]);
    assert_eq!(c.words, 4);
}

/// The MMI shuffles compiled (`mmi_op`) do what the interpreter does, on
/// random registers.
#[test]
fn mmi_shuffles_are_the_interpreters() {
    use super::compile::{MmiOp, mmi_op};
    use crate::bus::Bus;
    use crate::ee::Ee;
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut rand = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        u128::from(seed) << 64 | u128::from(seed.rotate_left(17))
    };
    let mut bus = Bus::new(&[]);
    let mut shuffles = 0;
    for funct in [0x08, 0x09, 0x28, 0x29] {
        for sa in 0..32 {
            let Some(MmiOp::Shuffle(map)) = mmi_op(funct, sa) else {
                continue;
            };
            shuffles += 1;
            for _ in 0..20 {
                let mut ee = Ee::new();
                let (s, t) = (rand(), rand());
                ee.gpr[5] = s;
                ee.gpr[6] = t;
                ee.execute((0x1C << 26) | r(5, 6, 4, sa, funct), &mut bus);
                let both: Vec<u8> = t.to_le_bytes().into_iter().chain(s.to_le_bytes()).collect();
                let want = u128::from_le_bytes(map.map(|k| both[k as usize]));
                assert_eq!(ee.gpr[4], want, "funct {funct:#x} sa {sa:#x}: {:#034x} {:#034x}", s, t);
            }
        }
    }
    assert_eq!(shuffles, 20);
}

/// DIV, DIVU, DIV1 and DIVU1 are compiled (their results checked against
/// the interpreter's by the compiler's fuzz).
#[test]
fn divides() {
    let words = vec![
        r(4, 5, 0, 0, 0x1A),
        r(4, 5, 0, 0, 0x1B),
        (0x1C << 26) | r(4, 5, 0, 0, 0x1A),
        (0x1C << 26) | r(4, 5, 0, 0, 0x1B),
    ];
    let c = compiled(words);
    assert_eq!((c.words, c.native), (4, 4));
}

#[test]
fn jumps_within_the_block() {
    // strcasecmp's loop (a game's hottest): back to word 1, forward over
    // the lower-casing twice.
    let words = vec![
        0x2408_005A,
        0x9087_0000,
        0x28E2_0041,
        0x1440_0004,
        0x2484_0001,
        0x24E3_0020,
        0x0107_102A,
        0x0062_380A,
        0x90A6_0000,
        0x28C2_0041,
        0x1440_0004,
        0x24A5_0001,
        0x24C3_0020,
        0x0106_102A,
        0x0062_300A,
        0x10E0_0003,
        0x0000_0000,
        0x50E6_FFF0,
        0x9087_0000,
        0x03E0_0008,
        0x00E6_1023,
    ];
    let src = Source {
        va: 0x0043_2850,
        words: words.clone(),
        idle: Vec::new(),
    };
    let (end, jumps) = super::compile::walk(&src);
    assert_eq!(end, 21);
    // And the branch to the return (word 19), past the loop's end.
    assert_eq!(jumps, vec![(3, 8), (10, 15), (15, 19), (17, 2)]);
    let (scopes, kept) = super::compile::scopes(jumps.clone());
    assert_eq!(kept, jumps);
    assert_eq!(scopes.len(), 4);
    let c = compile(
        &src,
        7,
        Places {
            direct: 0x10_0000,
            codes: 0x97_0000,
            lines: 0x98_0000,
            slots: Some(0x90_0000),
            exact: false,
            divider: false,
            exact_fpu: false,
            alone: 8,
        },
    )
    .expect("a block");
    wasmparser::Validator::new()
        .validate_all(&super::batch(&[&c]))
        .expect("valid");
    assert_eq!(c.words, 21);
}

#[test]
fn jumps_nest_whatever_their_order() {
    // Branches anywhere in a block of adds: their scopes nest (or the
    // jumps leave), and the module is valid.
    let mut x = 0x1234_5678_9ABC_DEF1u64;
    let mut rnd = |n: u32| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % u64::from(n)) as u32
    };
    for _ in 0..3000 {
        let n = 4 + rnd(40) as usize;
        let mut words = vec![r(4, 5, 6, 0, 0x21); n];
        for k in 0..n - 1 {
            if rnd(3) == 0 && words[k] == r(4, 5, 6, 0, 0x21) {
                let to = rnd(n as u32 + 2) as usize;
                let op = [0x04, 0x05, 0x14, 0x15, 0x02][rnd(5) as usize];
                words[k] = if op == 0x02 {
                    (0x02 << 26) | (((VA + 4 * to as u32) >> 2) & 0x03FF_FFFF)
                } else {
                    i(op, 4, 5, rel(k, to))
                };
                words[k + 1] = r(4, 5, 7, 0, 0x21);
            }
        }
        let src = Source {
            va: VA,
            words: words.clone(),
            idle: Vec::new(),
        };
        let (end, jumps) = super::compile::walk(&src);
        let (scopes, kept) = super::compile::scopes(jumps.clone());
        assert!(kept.iter().all(|j| jumps.contains(j)));
        for a in &scopes {
            assert!(a.start < a.end && a.end <= end);
            for b in &scopes {
                assert!(!(a.start < b.start && b.start < a.end && a.end < b.end), "{scopes:?}");
            }
        }
        for &(p, t) in &kept {
            if t <= p {
                assert!(scopes.iter().any(|s| s.back && s.start == t && s.end >= p + 2));
            } else {
                assert!(scopes.iter().any(|s| !s.back && s.end == t && s.start <= p));
            }
        }
        let c = compiled(words);
        assert_eq!(c.words as usize, end);
    }
}

/// Blocks compiled in one function make a valid module, whichever way they
/// go to one another: forwards, backwards, to themselves, by a register, by
/// falling through, from within a loop of their own; with the FPU's locals or
/// without.
#[test]
fn groups_are_valid() {
    let at = |k: u32| VA + 0x200 * k;
    let j = |op: u32, to: u32| (op << 26) | (to >> 2 & 0x03FF_FFFF);
    let bne = |from: u32, to: u32| i(5, 4, 5, ((to as i32 - from as i32 - 4) >> 2) as u16);
    for fpu in [0, i(0x31, 4, 3, 16)] {
        let blocks = [
            // To the next, or by a call to the last.
            vec![bne(at(0), at(1)), 0, j(3, at(4)), fpu],
            // A loop of its own, then to itself, then back.
            vec![
                i(9, 4, 4, 1),
                bne(at(1) + 4, at(1) + 4),
                0,
                bne(at(1) + 12, at(1)),
                0,
                j(2, at(0)),
                0,
            ],
            // Falls through, into nothing compiled.
            vec![i(9, 4, 4, 1); 80],
            // By a register.
            vec![r(31, 0, 0, 0, 0x08), i(0x23, 4, 6, 8)],
            vec![i(4, 0, 0, rel(0, 0)), 0],
        ];
        for n in 1..=blocks.len() {
            let sources: Vec<Source> = (0..n)
                .map(|k| Source {
                    va: at(k as u32),
                    words: blocks[k].clone(),
                    idle: Vec::new(),
                })
                .collect();
            let c = super::group(&sources, 3, 7, PLACES).expect("a group");
            assert_eq!(c.words as usize, sources.iter().map(super::length).sum::<usize>());
            if let Err(e) = wasmparser::Validator::new().validate_all(&super::batch(&[&c])) {
                panic!("invalid module of {n}: {e}");
            }
        }
        let to = super::successors(&Source {
            va: at(0),
            words: blocks[0].clone(),
            idle: Vec::new(),
        });
        assert_eq!(to, [at(1), at(4), at(0) + 16]);
    }
}

/// A backend that only counts: handles from 100 for modules compiled in the
/// background (once `arrived`), from 200 for those compiled at once.
#[derive(Default)]
struct Counting {
    sent: Vec<(u32, usize)>,
    arrived: bool,
    released: Vec<u32>,
}

impl super::Backend for std::rc::Rc<std::cell::RefCell<Counting>> {
    fn submit(&mut self, _module: &[u8], count: usize) -> u32 {
        self.borrow_mut().sent.push((7, count));
        7
    }

    fn ready(&mut self) -> Vec<(u32, Option<Vec<u32>>)> {
        let mut b = self.borrow_mut();
        if !b.arrived {
            return Vec::new();
        }
        let sent = std::mem::take(&mut b.sent);
        sent.into_iter()
            .map(|(n, count)| (n, Some((100..100 + count as u32).collect())))
            .collect()
    }

    fn compile_now(&mut self, _module: &[u8], count: usize) -> Option<Vec<u32>> {
        Some((200..200 + count as u32).collect())
    }

    fn call(&mut self, _: u32, _: &mut Ee, _: &mut Bus, left: u32, _: u32) -> u32 {
        left
    }

    fn release(&mut self, func: u32) {
        self.borrow_mut().released.push(func);
    }

    fn exec_index(&self) -> u32 {
        0
    }

    fn alone_index(&self) -> u32 {
        0
    }

    fn tail_calls(&self) -> bool {
        true
    }

    fn groups(&self) -> bool {
        true
    }
}

/// A block that ran too often without its module gets it at once, with its
/// batch's others, whether the browser has it already or not; what the
/// browser gives back later is dropped.
#[test]
fn a_module_compiled_at_once_replaces_the_one_awaited() {
    for sent in [false, true] {
        let backend = std::rc::Rc::new(std::cell::RefCell::new(Counting::default()));
        let mut jit = super::Jit::new(Box::new(backend.clone()));
        for k in 0..2u32 {
            let va = 0x8010_0000 + 0x100 * k;
            jit.blocks.insert(va, super::Entry::Queued(u64::from(k)));
            jit.queue.push(super::Pending {
                va,
                pa: va & 0x1FFF_FFFF,
                len: 1,
                ticket: u64::from(k),
                compiled: compiled(vec![0x03E0_0008, 0]),
            });
        }
        if sent {
            jit.flush();
        }
        jit.compile_now(1);
        let funcs = |jit: &super::Jit| {
            [0x8010_0000u32, 0x8010_0100].map(|va| match jit.blocks[&va] {
                super::Entry::Compiled { func, .. } => func,
                _ => 0,
            })
        };
        assert_eq!(funcs(&jit), [200, 201]);
        assert_eq!(jit.stats.urgent, 1);
        backend.borrow_mut().arrived = true;
        jit.flush();
        assert_eq!(funcs(&jit), [200, 201], "sent {sent}");
        let released = backend.borrow().released.clone();
        assert_eq!(released, if sent { vec![100, 101] } else { vec![] });
    }
}

/// A group whose module is ready is used once it has had time to be
/// optimised; when the code of one of its blocks is written, it is dropped, and
/// its other blocks run apart; dropped before its module is ready, what the
/// browser gives back is not used.
#[test]
fn a_group_goes_with_its_code() {
    for late in [false, true] {
        let backend = std::rc::Rc::new(std::cell::RefCell::new(Counting::default()));
        let mut jit = super::Jit::new(Box::new(backend.clone()));
        let mut ee = Ee::new();
        let mut bus = Bus::new(&[]);
        // Two blocks, jumping to each other, in kseg0.
        let vas = [0x8010_0000u32, 0x8010_0100];
        for (k, va) in vas.into_iter().enumerate() {
            bus.write32(va & 0x1FFF_FFFF, (2 << 26) | (vas[1 - k] >> 2 & 0x03FF_FFFF));
            jit.blocks.insert(
                va,
                super::Entry::Compiled {
                    pa: va & 0x1FFF_FFFF,
                    len: 2,
                    func: 10 + k as u32,
                    group: 0,
                },
            );
            let line = (va & 0x1FFF_FFFF) / crate::bus::CODE_LINE as u32;
            jit.lines.entry(line).or_default().push(va);
            bus.watch_code(line);
        }
        ee.compile_group(&mut jit, &mut bus, vas[0]);
        let group = |jit: &super::Jit, k: usize| match jit.blocks.get(&vas[k]) {
            Some(super::Entry::Compiled { group, .. }) => Some(*group),
            _ => None,
        };
        assert_eq!(group(&jit, 0), Some(1 << super::GROUP_BIT));
        assert_eq!(group(&jit, 1), Some(1 << super::GROUP_BIT | 1 << super::MEMBER_BIT));
        jit.end_frame();
        assert_eq!(backend.borrow().sent.len(), 1, "sent at the end of the frame");
        if !late {
            backend.borrow_mut().arrived = true;
            for _ in 1..super::WARMING {
                jit.end_frame();
                assert!(!jit.groups[&1].used);
            }
            jit.end_frame();
            assert!(jit.groups[&1].used);
        }
        bus.write32(vas[1] & 0x1FFF_FFFF, 0);
        assert!(bus.code_written());
        jit.invalidate(&mut ee.cop0, &mut bus);
        assert_eq!((group(&jit, 0), group(&jit, 1)), (Some(0), None), "late {late}");
        assert!(jit.groups.is_empty());
        if late {
            backend.borrow_mut().arrived = true;
            jit.end_frame();
        }
        assert_eq!(backend.borrow().released, [11, 100]);
    }
}
