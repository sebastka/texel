//! The R3000's compiled code against its interpreter, as the PlayStation's
//! CPU and as the PlayStation 2's IOP: random programs, whose machines must
//! stay the same, times included (they read a timer).

use texel_native_jit::{attach_ps1, attach_ps2};
use texel_ps1::System;
use texel_ps2::Ps2;

#[global_allocator]
static HEAP: texel_native_jit::window::Heap = texel_native_jit::window::Heap;

fn i(op: u32, rs: u32, rt: u32, imm: u32) -> u32 {
    op << 26 | rs << 21 | rt << 16 | (imm & 0xFFFF)
}
fn r(funct: u32, rs: u32, rt: u32, rd: u32, sa: u32) -> u32 {
    rs << 21 | rt << 16 | rd << 11 | sa << 6 | funct
}
const LUI: u32 = 0x0F;
const ORI: u32 = 0x0D;
const ADDIU: u32 = 0x09;
const SW: u32 = 0x2B;
const LW: u32 = 0x23;

/// Where the program runs, and what its accesses are based on: RAM, the
/// scratchpad and timer 0.
const CODE: u32 = 0x8001_0000;
const BASES: [(u32, u32); 3] = [(1, 0x8010_0000), (2, 0x1F80_0000), (3, 0x1F80_1100)];

/// How many programs run: fewer where the compiler is not optimised, and
/// takes most of the time.
const PROGRAMS: u64 = if cfg!(debug_assertions) { 4 } else { 16 };

struct Random(u64);

impl Random {
    fn below(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as u32 % n
    }

    /// One of the registers the program computes with.
    fn reg(&mut self) -> u32 {
        [0, 8, 9, 10, 11, 12, 13, 14, 15, 24][self.below(10) as usize]
    }

    /// Any instruction but a jump.
    fn plain(&mut self) -> u32 {
        let (s, t, d) = (self.reg(), self.reg(), self.reg());
        match self.below(16) {
            0..=3 => {
                const F: [u32; 14] = [
                    0x00, 0x02, 0x03, 0x04, 0x06, 0x07, 0x21, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2A, 0x2B,
                ];
                r(F[self.below(14) as usize], s, t, d, self.below(32))
            }
            4 | 5 => i(9 + self.below(7), s, t, self.below(0x1_0000)),
            // What may overflow.
            6 => match self.below(3) {
                0 => i(0x08, s, t, self.below(0x1_0000)),
                1 => r(0x20, s, t, d, 0),
                _ => r(0x22, s, t, d, 0),
            },
            7 | 8 => r(0x18 + self.below(4), s, t, 0, 0),
            9 | 10 => r(0x10 + self.below(4), s, 0, d, 0),
            // Loads and stores, at times misaligned; the timer's only read.
            k => {
                let (base, _) = BASES[[0, 0, 1, 2][self.below(4) as usize]];
                if base == 3 {
                    return i(LW, 3, t, 0);
                }
                let op = if k < 14 {
                    [0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26][self.below(7) as usize]
                } else {
                    [0x28, 0x29, 0x2B][self.below(3) as usize]
                };
                let align = if self.below(40) == 0 { 0 } else { 3 };
                i(op, base, t, self.below(0x100) & !align)
            }
        }
    }

    /// A program that goes round for ever.
    fn program(&mut self) -> Vec<u32> {
        let mut words = Vec::new();
        for (reg, value) in BASES {
            words.extend([i(LUI, 0, reg, value >> 16), i(ORI, reg, reg, value)]);
        }
        for reg in [8, 9, 10, 11, 12, 13, 14, 15, 24] {
            let high = [0, 0, 0x7FFF, 0x8000, 0xFFFF, self.below(0x1_0000)][self.below(6) as usize];
            words.extend([i(LUI, 0, reg, high), i(ORI, reg, reg, self.below(0x1_0000))]);
        }
        let round = words.len() as u32;
        for _ in 0..60 {
            // At times a loop, counted down in a register of its own.
            let start = (self.below(4) == 0).then(|| {
                words.push(i(ADDIU, 0, 25, 1 + self.below(20)));
                words.len() as u32
            });
            for _ in 0..1 + self.below(8) {
                words.push(self.plain());
            }
            if let Some(start) = start {
                words.push(i(ADDIU, 25, 25, 0xFFFF));
                let back = start.wrapping_sub(words.len() as u32 + 1);
                words.extend([i(0x07, 25, 0, back), self.plain()]);
            } else {
                // Over the next few instructions, or not.
                let (s, t) = (self.reg(), self.reg());
                let over = 1 + self.below(3);
                let branch = match self.below(4) {
                    0 => i(0x04, s, t, over),
                    1 => i(0x05, s, t, over),
                    2 => i(0x01, s, self.below(2), over),
                    _ => i(6 + self.below(2), s, 0, over),
                };
                words.extend([branch, self.plain()]);
                for _ in 1..over {
                    words.push(self.plain());
                }
            }
        }
        words.extend([2 << 26 | ((CODE + 4 * round) & 0x0FFF_FFFF) >> 2, 0]);
        words
    }
}

/// A BIOS of `size` bytes that puts the program into RAM and runs it.
fn bios(program: &[u32], size: usize) -> Vec<u8> {
    let mut rom = vec![0u32; size / 4];
    let start = 0x200 / 4;
    rom[..6].copy_from_slice(&[
        0x4008_7800, // mfc0 t0, PRId
        0,
        i(0x0B, 8, 9, 0x100),  // sltiu t1, t0, 0x100
        i(0x04, 9, 0, 0xFFFF), // The PlayStation 2's EE: waits here.
        0,
        2 << 26 | (0xFC0_0000 + 4 * start as u32) >> 2,
    ]);
    // A name the PlayStation takes.
    rom[0x78 / 4] = u32::from_le_bytes(*b"Open");
    rom[0x7C / 4] = u32::from_le_bytes(*b"BIOS");
    // Exceptions: on to the next instruction.
    rom[0x180 / 4..][..5].copy_from_slice(&[
        0x401A_7000, // mfc0 k0, EPC
        0,
        i(ADDIU, 26, 26, 4),
        r(0x08, 26, 0, 0, 0),
        0x4200_0010, // rfe
    ]);
    let from = 0xBFC0_1000u32;
    let main = [
        // The instruction cache on.
        i(LUI, 0, 8, 0xFFFE),
        i(LUI, 0, 9, 1),
        i(ORI, 9, 9, 0xE988),
        i(SW, 8, 9, 0x130),
        i(LUI, 0, 8, from >> 16),
        i(ORI, 8, 8, from),
        i(LUI, 0, 9, CODE >> 16),
        i(ADDIU, 0, 10, program.len() as u32),
        i(LW, 8, 11, 0),
        i(ADDIU, 8, 8, 4),
        i(SW, 9, 11, 0),
        i(ADDIU, 10, 10, 0xFFFF),
        i(0x07, 10, 0, 0xFFFB),
        i(ADDIU, 9, 9, 4),
        i(LUI, 0, 8, CODE >> 16),
        r(0x08, 8, 0, 0, 0),
        0,
    ];
    rom[start..][..main.len()].copy_from_slice(&main);
    rom[0x1000 / 4..][..program.len()].copy_from_slice(program);
    rom.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// Whether a program has run long enough after `frames`, `run` of its
/// instructions in blocks: these come from other threads, late when the
/// compiler itself is not optimised.
fn enough(frames: u32, run: u64) -> bool {
    if run == 0 {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    frames >= 8 && run > 100_000 || frames >= 400
}

#[test]
fn as_interpreted_on_the_playstation() {
    let (mut run, mut native) = (0, 0);
    for seed in 1..=PROGRAMS {
        let rom = bios(&Random(seed * 0x9E37_79B9).program(), 512 << 10);
        let mut machines = [false, true].map(|compiled| {
            let mut ps1 = Box::new(System::new(&rom).expect("a BIOS"));
            if compiled {
                attach_ps1(&mut ps1).expect("a compiler");
            }
            ps1
        });
        for frame in 1.. {
            let [a, b] = machines.each_mut().map(|ps1| {
                ps1.run_frame();
                ps1.state_checksum()
            });
            assert!(a == b, "program {seed} differs in frame {frame}");
            if enough(frame, machines[1].compiler_stats().expect("attached").in_blocks) {
                break;
            }
        }
        let stats = machines[1].compiler_stats().expect("attached");
        run += stats.in_blocks;
        native += stats.native;
    }
    assert!(
        run > 60_000 * PROGRAMS && native > 1000,
        "{run} in blocks, {native} compiled"
    );
}

#[test]
fn as_interpreted_on_the_iop() {
    let mut run = 0;
    for seed in 1..=PROGRAMS {
        let rom = bios(&Random(seed * 0x9E37_79B9).program(), 4 << 20);
        let mut machines = [false, true].map(|compiled| {
            let mut ps2 = Box::new(Ps2::new(&rom));
            attach_ps2(&mut ps2).expect("a compiler");
            if !compiled {
                ps2.iop_jit = None;
            }
            ps2
        });
        for frame in 1.. {
            let [a, b] = machines.each_mut().map(|ps2| {
                ps2.run(ps2.bus.frame_cycles());
                ps2.settle();
                if let Some(jit) = &mut ps2.iop_jit {
                    jit.end_frame();
                }
                // (Diagnostics: where the interpreter last was.)
                ps2.bus.iop.pc = 0;
                ps2.save_state()
            });
            assert!(a == b, "program {seed} differs in frame {frame}");
            if enough(frame, machines[1].iop_jit.as_ref().expect("attached").stats.in_blocks) {
                break;
            }
        }
        run += machines[1].iop_jit.as_ref().expect("attached").stats.in_blocks;
    }
    assert!(run > 60_000 * PROGRAMS, "{run} in blocks");
}
