//! The EE's compiled FPU instructions against the interpreter's.

use texel_native_jit::Native;
use texel_ps2::Ps2;
use texel_ps2::ee::jit::{Backend, Places, Source, batch, compile, helpers};

#[global_allocator]
static HEAP: texel_native_jit::window::Heap = texel_native_jit::window::Heap;

const VA: u32 = 0x0010_0000;

/// What the operands are made of: each exponent's edges, mantissas full,
/// empty, and with their low bits or the middle ones zero.
fn float(r: u64) -> u32 {
    let exponent = match r % 8 {
        0 => 0,
        1 => 255,
        2 => (r >> 8 & 31) as u32,
        3 => 224 + (r >> 8 & 31) as u32,
        4 => (r >> 8 & 255) as u32,
        _ => 110 + (r >> 8 & 31) as u32,
    };
    let mantissa = (r >> 32) as u32
        & match r >> 16 & 7 {
            0 => 0,
            1 => 0x7F_0000,
            2 => 0x7F_8001,
            3 => 0x7F_0001,
            4 => 1,
            _ => 0x7F_FFFF,
        };
    let mantissa = if r >> 19 & 15 == 0 {
        !mantissa & 0x7F_FFFF
    } else {
        mantissa
    };
    ((r >> 63) as u32) << 31 | exponent << 23 | mantissa
}

#[test]
fn compiled_as_interpreted() {
    let mut ps2 = Box::new(Ps2::new(&vec![0; 4 << 20]));
    let mut native = Native::new().expect("a compiler");
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };
    for exact in [false, true] {
        ps2.ee.exact_fpu = exact;
        let places = Places {
            direct: 0,
            codes: 0,
            lines: 0,
            slots: None,
            exact: false,
            divider: false,
            exact_fpu: exact,
            alone: native.alone_index(),
        };
        // ADD, SUB, MUL, DIV, SQRT, ABS, MOV, NEG, RSQRT; ADDA, SUBA, MULA;
        // MADD, MSUB, MADDA, MSUBA; CVT.W; MAX, MIN; C.F, C.EQ, C.LT, C.LE.
        for funct in (0x00..=0x07)
            .chain([0x16])
            .chain(0x18..=0x1A)
            .chain(0x1C..=0x1F)
            .chain([0x24, 0x28, 0x29, 0x30, 0x32, 0x34, 0x36])
        {
            // f3 = f1, f2.
            let instr = 0x11 << 26 | 0x10 << 21 | 2 << 16 | 1 << 11 | 3 << 6 | funct;
            let src = Source {
                va: VA,
                words: vec![instr],
                idle: Vec::new(),
            };
            let block = compile(&src, native.exec_index(), places).expect("a block");
            let func = native.compile_now(&batch(&[&block]), 1).expect("a function")[0];
            for k in 0..150_000 {
                let (s, mut t, acc, flags) = (float(next()), float(next()), float(next()), next() as u32);
                // Sums that cancel, nearly or not.
                if k % 4 == 0 {
                    t = (s ^ 0x8000_0000).wrapping_add((next() % 5) as u32).wrapping_sub(2);
                }
                let fpu = &mut ps2.ee.fpu;
                (fpu.fpr[1], fpu.fpr[2], fpu.fpr[3], fpu.acc, fpu.fcr31) = (s, t, 0x1234_5678, acc, flags);
                helpers::alone(&mut ps2.ee, instr);
                let fpu = &mut ps2.ee.fpu;
                let expected = (fpu.fpr[3], fpu.acc, fpu.fcr31);
                (fpu.fpr[3], fpu.acc, fpu.fcr31) = (0x1234_5678, acc, flags);
                native.call(func, &mut ps2.ee, &mut ps2.bus, 100, 0);
                let fpu = &ps2.ee.fpu;
                assert_eq!(
                    (fpu.fpr[3], fpu.acc, fpu.fcr31),
                    expected,
                    "{funct:#x} {s:#010x} {t:#010x}, ACC {acc:#010x}, exact {exact}"
                );
            }
        }
    }
}
