//! The Nintendo 64's compiled code against its interpreters: random
//! programs run by two consoles, one compiling, are to do the same, cycle
//! for cycle.

use texel_n64::{Options, System};
use texel_native_jit::attach_n64;

#[global_allocator]
static HEAP: texel_native_jit::window::Heap = texel_native_jit::window::Heap;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32
    }

    fn below(&mut self, n: u32) -> u32 {
        self.next() % n
    }

    fn of(&mut self, all: &[u32]) -> u32 {
        all[self.below(all.len() as u32) as usize]
    }

    /// A number likely to matter: near an end of its kind, or any.
    fn edge(&mut self) -> u16 {
        let near = self.of(&[0, 0x7FFF, 0x8000, 0xFFFF, 1, 0x4000]) as u16;
        match self.below(4) {
            0 => self.next() as u16,
            1 => near.wrapping_add(self.below(3) as u16),
            2 => self.below(16) as u16,
            _ => near,
        }
    }
}

fn console() -> Box<System> {
    let mut rom = vec![0u8; 0x10_0000];
    rom[..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    Box::new(System::new(&rom, Options::default()).expect("a cartridge"))
}

/// Of the RSP: all that a program changes.
fn rsp_state(s: &System) -> (Vec<u8>, String) {
    let sp = &s.bus.sp;
    let v = &sp.vector;
    let text = format!(
        "{:x?}\n{:x?}\nacc {:x?}\nflags {:x?}\ndiv {:x} {:x} {}\npc {:x} {:x} {} {} now {}",
        sp.gpr, v.r, v.acc, v.flags, v.div_out, v.div_in, v.div_double, sp.pc, sp.next, sp.delay, sp.landed, sp.now
    );
    (sp.mem.0[..0x1000].to_vec(), text)
}

/// One of the RSP's instructions: any but branches and what stops it.
fn rsp_instruction(r: &mut Random) -> u32 {
    let (s, t, d) = (r.below(32), r.below(32), r.below(32));
    // (Few vectors: results are used again.)
    let (vs, vt, vd) = (r.below(6), r.below(6), r.below(6));
    let scalar = s << 21 | t << 16;
    match r.below(20) {
        0..=10 => 0x12 << 26 | 1 << 25 | r.below(16) << 21 | vt << 16 | vs << 11 | vd << 6 | r.below(64),
        11 | 12 => {
            let op = r.of(&[0x32, 0x3A]);
            op << 26 | s << 21 | vt << 16 | r.below(12) << 11 | r.below(16) << 7 | r.below(128)
        }
        13 => 0x12 << 26 | r.of(&[0, 2, 4, 6]) << 21 | t << 16 | vd << 11 | r.below(16) << 7,
        14 | 15 => {
            let op = r.of(&[0x20, 0x21, 0x23, 0x24, 0x25, 0x27, 0x28, 0x29, 0x2B]);
            op << 26 | scalar | r.next() & 0xFFFF
        }
        16 => r.of(&[8, 9, 0xA, 0xB, 0xC, 0xD, 0xE, 0xF]) << 26 | scalar | u32::from(r.edge()),
        _ => {
            let op = r.of(&[
                0, 2, 3, 4, 6, 7, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2A, 0x2B,
            ]);
            scalar | d << 11 | r.below(32) << 6 | op
        }
    }
}

/// A program for the RSP: some blocks, each ending in a branch to any other,
/// or to itself, or going on.
fn rsp_program(r: &mut Random) -> Vec<u32> {
    let length = 4 + r.below(40);
    let blocks = 1 + r.below(5);
    let mut code = Vec::new();
    for b in 0..blocks {
        let start = b * (length + 2);
        code.extend((0..length).map(|_| rsp_instruction(r)));
        let here = start + length;
        let to = r.below(blocks) * (length + 2);
        let (to, last) = if r.below(3) == 0 {
            (start, false)
        } else {
            (to, b + 1 == blocks)
        };
        let offset = to.wrapping_sub(here + 1) & 0xFFFF;
        let (s, t) = (r.below(32), r.below(32));
        code.push(match r.below(4) {
            _ if last => 2 << 26 | to,
            0 => 1 << 26 | s << 21 | r.of(&[0, 1, 0x10, 0x11]) << 16 | offset,
            1 => r.of(&[6, 7]) << 26 | s << 21 | offset,
            _ => r.of(&[4, 5]) << 26 | s << 21 | t << 16 | offset,
        });
        code.push(rsp_instruction(r));
    }
    // (Whatever falls through the last.)
    code.extend([2 << 26, 0]);
    code
}

/// Runs `code` both ways: what differed, or nothing.
fn rsp_run(seed: u64, code: &[u32]) -> Option<String> {
    let mut r = Random(seed ^ 0x5555);
    let mut pair = [console(), console()];
    attach_n64(&mut pair[1]).expect("a compiler");
    let data: Vec<u32> = (0..0x400)
        .map(|_| u32::from(r.edge()) << 16 | u32::from(r.edge()))
        .collect();
    let (gpr, vectors): ([u32; 32], Vec<u16>) = (
        std::array::from_fn(|k| if k == 0 { 0 } else { r.edge() as i16 as u32 }),
        (0..256).map(|_| r.edge()).collect(),
    );
    for s in &mut pair {
        let sp = &mut s.bus.sp;
        data.iter().enumerate().for_each(|(k, v)| sp.set_word(4 * k, *v));
        code.iter()
            .enumerate()
            .for_each(|(k, v)| sp.set_word(0x1000 + 4 * k, *v));
        sp.gpr = gpr;
        vectors
            .iter()
            .enumerate()
            .for_each(|(k, v)| sp.vector.r[k / 8][k % 8] = *v);
        sp.jump(0);
        sp.regs.status = 0;
    }
    let mut now = 0;
    for slice in 0..60 {
        now += u64::from(r.below(900));
        for s in &mut pair {
            s.bus.run_rsp(now);
        }
        let [(mem_a, a), (mem_b, b)] = [rsp_state(&pair[0]), rsp_state(&pair[1])];
        if a != b || mem_a != mem_b {
            let at = mem_a.iter().zip(&mem_b).position(|(x, y)| x != y);
            return Some(format!("slice {slice}, memory {at:x?}\n{a}\n\n{b}"));
        }
        let Some(jit) = &mut pair[1].bus.sp_jit else {
            unreachable!()
        };
        jit.end_field();
        // (What was asked for is to come before the next, however slow the
        // compiler is here.)
        match jit.stats.compiled {
            0 => std::thread::sleep(std::time::Duration::from_millis(50)),
            _ if slice < 20 => std::thread::sleep(std::time::Duration::from_millis(2)),
            _ => {}
        }
    }
    let jit = pair[1].bus.sp_jit.as_ref().expect("the one attached");
    (jit.stats.runs == 0 || jit.stats.failed > 0).then(|| format!("{:?}", jit.stats))
}

fn branches(i: u32) -> bool {
    matches!(i >> 26, 1..=7 | 0x14..=0x17) || i >> 21 == 0x228
}

/// A failing program with all that does not matter taken out (0: nothing).
fn shrunk(mut code: Vec<u32>, fails: impl Fn(&[u32]) -> Option<String>) -> String {
    let mut said = String::new();
    for k in 0..code.len() {
        if branches(code[k]) {
            continue;
        }
        let was = std::mem::replace(&mut code[k], 0);
        match fails(&code) {
            Some(s) => said = s,
            None => code[k] = was,
        }
    }
    let left = code.iter().enumerate().filter(|(_, i)| **i != 0);
    let listing: Vec<String> = left.map(|(k, i)| format!("{:03x} {i:08x}", 4 * k)).collect();
    format!("{} long\n{}\n{said}", code.len(), listing.join("\n"))
}

fn rsp_case(seed: u64) {
    let code = rsp_program(&mut Random(seed));
    if rsp_run(seed, &code).is_some() {
        panic!("seed {seed:#x}: {}", shrunk(code, |c| rsp_run(seed, c)));
    }
}

fn cases(name: &str, n: u64, case: fn(u64)) {
    let of = |name: &str| std::env::var(name).ok().and_then(|v| v.parse().ok());
    let (n, first) = (of("CASES").unwrap_or(n), of("SEED").unwrap_or(1));
    for k in first..first + n {
        case(k.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ name.len() as u64);
    }
}

/// Of the processor.
fn cpu_state(s: &System) -> String {
    let c = &s.cpu;
    format!(
        "{:x?}\nhi {:x} lo {:x}\nfpr {:x?}\nfcsr {:x} pc {:x} {:x} {} {} now {}\ncp0 {:x?}",
        c.gpr, c.hi, c.lo, c.fpr, c.fcsr, c.pc, c.next, c.delay, c.landed, c.now, c.cp0
    )
}

/// Where the processor's programs are, and their data just after.
const CODE: u32 = 0x8010_0000;
const DATA: u32 = 0x8010_2000;
/// Registers that hold addresses: of the data, and of the code.
const BASES: [u32; 4] = [16, 17, 18, 19];

/// One of the processor's instructions: any but branches.
fn cpu_instruction(r: &mut Random) -> u32 {
    let small = |r: &mut Random| 1 + r.below(12);
    let (s, t, d) = (small(r), small(r), if r.below(20) == 0 { 0 } else { small(r) });
    let scalar = s << 21 | t << 16;
    // (Few numbers, so that they are used again; even more often than odd.)
    let f = |r: &mut Random| r.below(8) & if r.below(4) == 0 { 7 } else { 6 };
    match r.below(20) {
        0..=3 => {
            let op = r.of(&[
                0, 2, 3, 4, 6, 7, 0x10, 0x11, 0x12, 0x13, 0x14, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C, 0x1D, 0x1E,
                0x1F, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2A, 0x2B, 0x2C, 0x2D, 0x2E, 0x2F, 0x38, 0x3A,
                0x3B, 0x3C, 0x3E, 0x3F,
            ]);
            scalar | d << 11 | r.below(32) << 6 | op
        }
        4 | 5 => r.of(&[0x21, 0x25, 0x2D]) | r.of(&[0, s, t]) << 21 | r.of(&[0, t]) << 16 | d << 11,
        6..=8 => {
            let op = r.of(&[8, 9, 0xA, 0xB, 0xC, 0xD, 0xE, 0xF, 0x18, 0x19]);
            op << 26 | scalar | u32::from(r.edge())
        }
        9..=12 => {
            let op = r.of(&[
                0x1A, 0x1B, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x2B, 0x2C, 0x2D, 0x2E,
                0x2F, 0x30, 0x31, 0x34, 0x35, 0x37, 0x38, 0x39, 0x3C, 0x3D, 0x3F,
            ]);
            let base = if r.below(40) == 0 { s } else { r.of(&BASES) };
            let offset = match r.below(8) {
                0 => r.below(64),
                _ => r.below(16) * 8 + r.of(&[0, 0, 4]),
            };
            let t = if matches!(op, 0x31 | 0x35 | 0x39 | 0x3D) {
                f(r)
            } else {
                t
            };
            op << 26 | base << 21 | t << 16 | offset
        }
        13..=16 => {
            let kind = r.of(&[0x10, 0x10, 0x11, 0x14, 0x15]);
            let op = match kind {
                0x10 | 0x11 => r.of(&[
                    0, 1, 2, 3, 4, 5, 6, 7, 0, 1, 2, 3, 8, 9, 0xA, 0xB, 0xC, 0xD, 0xE, 0xF, 0x20, 0x21, 0x24, 0x25,
                    0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x3A, 0x3C, 0x3E,
                ]),
                _ => r.of(&[0x20, 0x21]),
            };
            0x11 << 26 | kind << 21 | f(r) << 16 | f(r) << 11 | f(r) << 6 | op
        }
        17 | 18 => {
            let op = r.of(&[0, 1, 2, 4, 5, 6]);
            let to = if matches!(op, 2 | 6) { 31 } else { f(r) };
            // (Seldom another way to round: 13 to 15 hold some.)
            let t = if op == 6 { r.of(&[0, 0, 13, 14, 15]) } else { t };
            0x11 << 26 | op << 21 | t << 16 | to << 11
        }
        // Count.
        _ => 0x10 << 26 | t << 16 | 9 << 11,
    }
}

fn cpu_program(r: &mut Random) -> Vec<u32> {
    let length = 2 + r.below(30);
    let blocks = 1 + r.below(6);
    let mut code = Vec::new();
    for b in 0..blocks {
        let start = b * (length + 2);
        code.extend((0..length).map(|_| cpu_instruction(r)));
        let here = start + length;
        let to = r.below(blocks) * (length + 2);
        let (to, last) = if r.below(3) == 0 {
            (start, false)
        } else {
            (to, b + 1 == blocks)
        };
        let offset = to.wrapping_sub(here + 1) & 0xFFFF;
        let (s, t) = (r.below(13), r.below(13));
        code.push(match r.below(7) {
            _ if last => 2 << 26 | CODE << 4 >> 6 | to,
            0 | 1 => 1 << 26 | s << 21 | r.of(&[0, 1, 2, 3, 0x10, 0x11, 0x12, 0x13]) << 16 | offset,
            2 => r.of(&[6, 7, 0x16, 0x17]) << 26 | s << 21 | offset,
            3 => 0x11 << 26 | 8 << 21 | r.below(4) << 16 | offset,
            _ => r.of(&[4, 5, 0x14, 0x15]) << 26 | s << 21 | t << 16 | offset,
        });
        code.push(cpu_instruction(r));
    }
    code.extend([2 << 26 | CODE << 4 >> 6, 0]);
    code
}

fn cpu_run(seed: u64, code: &[u32]) -> Option<String> {
    let mut r = Random(seed ^ 0x5555);
    let mut pair = [console(), console()];
    attach_n64(&mut pair[1]).expect("a compiler");
    let low = |at: u32| at as usize & 0x7F_FFFF;
    let data: Vec<u32> = (0..0x400)
        .map(|_| u32::from(r.edge()) << 16 | u32::from(r.edge()))
        .collect();
    let floats = [
        0,
        0x3F80_0000,
        0xC000_0000,
        0x7F80_0000,
        1,
        0x7FC0_0000,
        0x3FF0_0000,
        0x4780_0000,
        0x0080_0000,
    ];
    let mut gpr: [u64; 32] = std::array::from_fn(|_| match r.below(4) {
        0 => u64::from(r.next()) << 32 | u64::from(r.next()),
        1 => u64::from(r.of(&floats)),
        _ => r.edge() as i16 as u64,
    });
    gpr[0] = 0;
    for (k, b) in BASES.into_iter().enumerate() {
        let at = if k == 3 && r.below(2) == 0 {
            CODE + 4 * r.below(code.len() as u32)
        } else {
            DATA + 0x100 * k as u32
        };
        gpr[b as usize] = at as i32 as u64;
    }
    (gpr[13], gpr[14], gpr[15]) = (1, 1 << 24, 0xF80 | r.below(4) as u64);
    let fpr: [u64; 32] = std::array::from_fn(|_| match r.below(4) {
        0 => f64::from(r.edge() as i16).to_bits(),
        1 => u64::from(r.of(&floats)) << 32 | u64::from(r.of(&floats)),
        2 => u64::from(f32::from(r.edge() as i16).to_bits()),
        _ => u64::from(r.next()) << 32 | u64::from(r.next()),
    });
    let status = 0x3000_0000 | r.below(2) << 26;
    for s in &mut pair {
        let ram = &mut s.bus.ram;
        // What is raised is skipped: EPC + 4 (k0), ERET.
        for (k, i) in [0x401A_7000, 0x275A_0004, 0x409A_7000, 0x4200_0018]
            .into_iter()
            .enumerate()
        {
            ram.write32(0x180 + 4 * k, i);
        }
        code.iter()
            .enumerate()
            .for_each(|(k, v)| ram.write32(low(CODE) + 4 * k, *v));
        data.iter()
            .enumerate()
            .for_each(|(k, v)| ram.write32(low(DATA) + 4 * k, *v));
        (s.cpu.gpr, s.cpu.fpr) = (gpr, fpr);
        s.cpu.cp0[12] = status.into();
        s.cpu.remode();
        s.cpu.jump(CODE as i32 as u64);
    }
    let mut now = pair[0].cpu.now;
    for slice in 0..60 {
        now += u64::from(r.below(2000));
        let [a, b] = &mut pair;
        (a.cpu.deadline, b.cpu.deadline) = (now, now);
        a.cpu.run(&mut a.bus);
        let Some(jit) = &mut b.jit else { unreachable!() };
        jit.run(&mut b.cpu, &mut b.bus);
        jit.end_field();
        let (x, y) = (cpu_state(a), cpu_state(b));
        let (m, n) = (
            &a.bus.ram.bytes[0x10_0000..0x10_4000],
            &b.bus.ram.bytes[0x10_0000..0x10_4000],
        );
        if x != y || m != n {
            let at = m.iter().zip(n).position(|(x, y)| x != y);
            return Some(format!("slice {slice}, memory {at:x?}\n{x}\n\n{y}"));
        }
        if slice < 20 {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
    let jit = pair[1].jit.as_ref().expect("the one attached");
    (jit.stats.failed > 0).then(|| format!("{:?}", jit.stats))
}

fn cpu_case(seed: u64) {
    let code = cpu_program(&mut Random(seed));
    if cpu_run(seed, &code).is_some() {
        panic!("seed {seed:#x}: {}", shrunk(code, |c| cpu_run(seed, c)));
    }
}

#[test]
fn cpu_as_interpreted() {
    cases("cpu", 200, cpu_case);
}

#[test]
fn rsp_as_interpreted() {
    cases("rsp", 150, rsp_case);
}

/// One program by hand: `CODE` (address and word, in hexadecimal), `LEN`.
#[test]
#[ignore = "for a look at one program"]
fn by_hand() {
    let text = std::env::var("CODE").expect("CODE");
    let mut code = vec![0; std::env::var("LEN").expect("LEN").parse().expect("number")];
    let words: Vec<u32> = text
        .split_whitespace()
        .map(|w| u32::from_str_radix(w, 16).expect("hexadecimal"))
        .collect();
    words
        .as_chunks::<2>()
        .0
        .iter()
        .for_each(|[at, i]| code[*at as usize / 4] = *i);
    let seed = std::env::var("RAW").map_or(0, |s| u64::from_str_radix(&s, 16).expect("hexadecimal"));
    let run = if std::env::var("CPU").is_ok() { cpu_run } else { rsp_run };
    println!("{}", run(seed, &code).unwrap_or_default());
}
