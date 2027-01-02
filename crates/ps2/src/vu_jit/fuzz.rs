//! Random VU1 microprograms and states, to check the compiler against the
//! interpreter (frontend/scripts/check-ps2-vu-fuzz.mjs runs them both in
//! WebAssembly): `case` makes the same VU from the same seed, `diff` tells
//! two apart, pipeline state (cycles, pending writes, flag timing)
//! included.
//!
//! Programs are straight runs of random instruction pairs with forward
//! branches (sometimes a short loop, sometimes a jump through a register),
//! ending with an E bit (on a random pair or a NOP, and more E bits past
//! it, where a branch may land); every instruction but XGKICK.

use super::super::vu::{PendingQ, Vu};

/// A small xorshift generator: the same numbers from the same seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u32) -> u32 {
        (self.next() >> 32) as u32 % n.max(1)
    }

    fn chance(&mut self, percent: u32) -> bool {
        self.below(100) < percent
    }

    /// A float as the VU sees them: mostly ordinary values, some zeros,
    /// denormals, the largest exponent, raw bits, and some whose squares are
    /// at the edges of the range.
    fn float(&mut self) -> u32 {
        match self.below(12) {
            0 => 0,
            1 => 0x8000_0000,
            2 => self.below(0x80_0000) | (self.below(2) << 31),
            3 => 0x7F80_0000 | self.below(0x80_0000) | (self.below(2) << 31),
            4 => (self.next() >> 32) as u32,
            // Squares about the smallest and the largest number.
            5 => (62 + self.below(4)) << 23 | self.below(0x80_0000) | (self.below(2) << 31),
            6 => (189 + self.below(4)) << 23 | self.below(0x80_0000) | (self.below(2) << 31),
            _ => {
                let v = (self.below(20_000) as f32 - 10_000.0) / (1 + self.below(100)) as f32;
                v.to_bits()
            }
        }
    }
}

/// Registers the programs use: few, so that instructions depend on each
/// other.
const VFS: u32 = 8;
const VIS: u32 = 6;

const LNOP: u32 = 0x8000_033C;
const NOP: u32 = 0x2FF;
const E_BIT: u32 = 1 << 30;

fn upper(r: &mut Rng) -> u32 {
    let mask = match r.below(4) {
        0 => 0xF,
        1 => 0xE,
        _ => r.below(16),
    };
    let (ft, fs, fd) = (r.below(VFS), r.below(VFS), r.below(VFS));
    let fields = (mask << 21) | (ft << 16) | (fs << 11);
    match r.below(10) {
        0..=5 => fields | (fd << 6) | r.below(0x30),
        6..=8 => {
            let op = loop {
                let op = r.below(0x30);
                if op != 0x2B {
                    break op;
                }
            };
            fields | ((op >> 2) << 6) | 0x3C | (op & 3)
        }
        _ => NOP,
    }
}

fn special2(op: u32, mask: u32, ft: u32, fs: u32) -> u32 {
    (0x40 << 25) | (mask << 21) | (ft << 16) | (fs << 11) | ((op >> 2) << 6) | 0x3C | (op & 3)
}

/// A lower instruction; `room`: instruction pairs a forward branch may skip.
fn lower(r: &mut Rng, room: u32) -> u32 {
    let mask = if r.chance(50) { 0xF } else { r.below(16) };
    let (it, is) = (r.below(VIS), r.below(VIS));
    let (ft, fs) = (r.below(VFS), r.below(VFS));
    let imm11 = r.below(32);
    let lower_op = |op: u32| op << 25;
    match r.below(40) {
        0..=3 => LNOP,
        4 => lower_op(0x00) | (mask << 21) | (ft << 16) | (is << 11) | imm11,
        5 => lower_op(0x01) | (mask << 21) | (it << 16) | (fs << 11) | imm11,
        6 => lower_op(0x04) | (mask << 21) | (it << 16) | (is << 11) | imm11,
        7 => lower_op(0x05) | (mask << 21) | (it << 16) | (is << 11) | imm11,
        8 => lower_op(0x08 + r.below(2)) | (it << 16) | (is << 11) | r.below(64),
        9 => lower_op(0x10 + r.below(4)) | r.below(0x100_0000),
        10 => lower_op(0x14 + r.below(4)) | (it << 16) | r.below(0x800) | (r.below(2) << 21),
        11 => lower_op([0x18, 0x1A, 0x1B][r.below(3) as usize]) | (it << 16) | (is << 11),
        12 => lower_op(0x1C) | (it << 16),
        13 => lower_op(0x20) | (1 + r.below(room.max(1))),
        14 => lower_op(0x21) | (it << 16) | (1 + r.below(room.max(1))),
        15..=16 => {
            let op = [0x28, 0x29, 0x2C, 0x2D, 0x2E, 0x2F][r.below(6) as usize];
            lower_op(op) | (it << 16) | (is << 11) | (1 + r.below(room.max(1)))
        }
        17..=18 => {
            let funct = [0x30, 0x31, 0x34, 0x35, 0x32][r.below(5) as usize];
            lower_op(0x40) | (it << 16) | (is << 11) | (r.below(VIS) << 6) | funct
        }
        19..=27 => {
            // MOVE ... ISWR, and DIV, SQRT, RSQRT, WAITQ more often.
            let op = 0x30 + r.below(16);
            let (fsf, ftf) = (r.below(4), r.below(4));
            let mask = if (0x38..=0x3A).contains(&op) {
                fsf | (ftf << 2)
            } else {
                mask
            };
            let (ft, fs) = if matches!(op, 0x34..=0x37 | 0x3C..=0x3F) {
                (if op == 0x3D || op == 0x34 || op == 0x36 { ft } else { it }, is)
            } else {
                (ft, fs)
            };
            special2(op, mask, ft, fs)
        }
        28..=29 => special2(0x38 + r.below(4), r.below(16), ft, fs),
        30 => special2(0x40 + r.below(4), mask, ft, fs),
        31 => special2([0x64, 0x68, 0x69][r.below(3) as usize], mask, it, fs),
        _ => {
            // The EFU (0x70..0x7F), WAITP among them.
            let op = 0x70 + r.below(15);
            special2(op, r.below(16), ft, fs)
        }
    }
}

/// A lower instruction that does not branch (for delay slots).
fn lower_straight(r: &mut Rng) -> u32 {
    loop {
        let l = lower(r, 1);
        if !(0x20..0x30).contains(&(l >> 25)) {
            break l;
        }
    }
}

/// Whether case `seed` runs twice in a row (the second run starting from
/// the pipeline as the first left it).
pub fn twice(seed: u64) -> bool {
    seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 61 == 0
}

/// A VU1 with a random state and a random program at 0.
pub fn case(seed: u64) -> Vu {
    case_without(seed, &[])
}

/// `case`, its instruction pairs at `nops` made NOPs (to find the few that
/// matter in a case that differs).
pub fn case_without(seed: u64, nops: &[u32]) -> Vu {
    let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    for _ in 0..4 {
        r.next();
    }
    let mut vu = Vu::new(1);
    // Half the cases add as the console does (by the seed: the random
    // state the same either way).
    vu.exact_adds = seed & 1 == 0;
    vu.exact_divider = seed & 2 == 0;
    for vf in &mut vu.vf[1..] {
        *vf = std::array::from_fn(|_| r.float());
    }
    for vi in &mut vu.vi[1..] {
        *vi = if r.chance(80) {
            r.below(48) as u16
        } else {
            r.next() as u16
        };
    }
    // The loops' counter: a few rounds at most.
    vu.vi[6] = r.below(4) as u16;
    vu.acc = std::array::from_fn(|_| r.float());
    vu.q = r.float();
    vu.p = r.float();
    vu.i = r.float();
    vu.r = 0x3F80_0000 | r.below(0x80_0000);
    vu.mac = r.below(0x1_0000);
    vu.status = r.below(0x1000);
    vu.clip = r.below(0x100_0000);
    vu.top = r.below(1024) as u16;
    vu.itop = r.below(1024) as u16;
    if r.chance(50) {
        vu.pending_q = PendingQ {
            value: r.float(),
            left: 1 + r.below(13),
        };
    }
    // The pipeline as a previous program may have left it: results ready
    // up to three cycles on.
    vu.cycle = if r.chance(10) {
        u32::MAX - r.below(64)
    } else {
        (r.next() >> 32) as u32
    };
    for k in 1..32 {
        if r.chance(30) {
            vu.vf_ready[k] = vu.cycle.wrapping_add(r.below(4));
            vu.vf_mask[k] = 1 + r.below(15);
        } else {
            vu.vf_ready[k] = vu.cycle.wrapping_sub(r.below(1000));
            vu.vf_mask[k] = r.below(16);
        }
    }
    for b in vu.data.iter_mut().take(64 * 16) {
        *b = r.next() as u8;
    }
    for q in 0..64 {
        for k in 0..4 {
            let v = r.float();
            vu.write_lane(q, k, v);
        }
    }
    // The program: random pairs, an E bit, the pair after it; then more
    // E bits where forward branches may land.
    let len = 4 + r.below(60);
    let mut words = Vec::new();
    for k in 0..len {
        let room = len + 12 - k - 2;
        let (mut u, mut l) = (upper(&mut r), lower(&mut r, room.min(8)));
        if r.chance(5) {
            u |= 1 << 31;
            l = r.float();
        }
        words.push((u, l));
    }
    // Sometimes a loop: VI6 (which the random instructions leave alone)
    // counts down from a few, IBGTZ back while it is above 0 (the branch
    // reads it as before the decrement, so one more round).
    if len >= 6 && r.chance(40) {
        let a = 1 + r.below(len - 4);
        let b = (a + 2 + r.below(8)).min(len - 2);
        let back = (a as i32 - (b as i32 + 1)) as u32 & 0x7FF;
        words[a as usize - 1] = (
            words[a as usize - 1].0 & !(1 << 31),
            (0x08 << 25) | (6 << 16) | (1 + r.below(3)),
        );
        words[b as usize - 1] = (
            words[b as usize - 1].0 & !(1 << 31),
            (0x09 << 25) | (6 << 16) | (6 << 11) | 1,
        );
        words[b as usize] = (words[b as usize].0 & !(1 << 31), (0x2D << 25) | (6 << 11) | back);
        words[b as usize + 1] = (words[b as usize + 1].0 & !(1 << 31), LNOP);
    }
    // Sometimes a jump through VI7 (which the random instructions leave
    // alone), set two pairs before: JR, or JALR linking a random register,
    // forward to a pair of the program or an E bit past it.
    if len >= 8 && r.chance(30) {
        let q = 3 + r.below(len - 6);
        let busy = |k: u32| (0x20..0x30).contains(&(words[k as usize].1 >> 25)) || words[k as usize].0 & (1 << 31) != 0;
        if !busy(q - 2) && !busy(q) && !busy(q + 1) {
            let target = q + 2 + r.below(len + 12 - (q + 2));
            words[q as usize - 2].1 = (0x08 << 25) | (7 << 16) | target;
            // The same before it, should a branch skip the IADDIU.
            vu.vi[7] = target as u16;
            words[q as usize].1 = if r.chance(50) {
                (0x24 << 25) | (7 << 11)
            } else {
                (0x25 << 25) | ((1 + r.below(VIS - 1)) << 16) | (7 << 11)
            };
            words[q as usize + 1].1 = lower_straight(&mut r);
        }
    }
    // Sometimes an integer load two or three pairs before a branch that
    // reads it and what the pair just before it sets (`vu::branch_stalls`).
    if len >= 8 && r.chance(30) {
        let q = r.below(len - 6) as usize;
        let gap = r.below(2) as usize;
        let taken = |w: &(u32, u32)| {
            let (op, it) = (w.1 >> 25, (w.1 >> 16) & 15);
            (0x20..0x30).contains(&op) || w.0 & (1 << 31) != 0 || matches!(op, 0x08 | 0x09) && it >= 6
        };
        if !words[q..q + 4 + gap].iter().any(taken) {
            let (loaded, set) = (1 + r.below(2), 3 + r.below(2));
            let lane = 8 >> r.below(4);
            words[q].1 = (0x04 << 25) | (lane << 21) | (loaded << 16) | r.below(64);
            words[q + 1 + gap].1 = (0x08 << 25) | (set << 16) | r.below(4);
            words[q + 2 + gap].1 = ((0x28 + r.below(2)) << 25) | (set << 16) | (loaded << 11) | (1 + r.below(4));
        }
    }
    if r.chance(50) {
        // The E bit on a random pair, the pair after it random too.
        let u = upper(&mut r) & !(1 << 31);
        // Or on a B or BAL: the program ends at its target.
        let l = if r.chance(25) {
            ((0x20 + r.below(2)) << 25) | (r.below(VIS) << 16) | r.below(0x800)
        } else {
            lower_straight(&mut r)
        };
        words.push((u | E_BIT, l));
        let u = upper(&mut r) & !(1 << 31);
        let l = lower_straight(&mut r);
        words.push((u, l));
    } else {
        words.push((NOP | E_BIT, LNOP));
        words.push((NOP, LNOP));
    }
    for _ in 0..12 {
        words.push((NOP | E_BIT, LNOP));
    }
    for &k in nops {
        if let Some(w) = words.get_mut(k as usize) {
            *w = (NOP | (w.0 & E_BIT), LNOP);
        }
    }
    for (k, (u, l)) in words.iter().enumerate() {
        vu.micro[k * 8..k * 8 + 4].copy_from_slice(&l.to_le_bytes());
        vu.micro[k * 8 + 4..k * 8 + 8].copy_from_slice(&u.to_le_bytes());
    }
    vu
}

/// The program `case` made (upper, lower), for reports.
pub fn program(vu: &Vu) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for k in 0..vu.micro.len() / 8 {
        let w = |at: usize| u32::from_le_bytes(vu.micro[at..at + 4].try_into().unwrap_or_default());
        let (l, u) = (w(k * 8), w(k * 8 + 4));
        if u == 0 && l == 0 {
            break;
        }
        out.push((u, l));
    }
    out
}

/// What differs between two VUs (the first few), or None.
pub fn diff(a: &Vu, b: &Vu) -> Option<String> {
    let mut out = Vec::new();
    macro_rules! field {
        ($($f:ident).+) => {
            if a.$($f).+ != b.$($f).+ {
                out.push(format!("{}: {:X?} / {:X?}", stringify!($($f).+), a.$($f).+, b.$($f).+));
            }
        };
    }
    for k in 0..32 {
        if a.vf[k] != b.vf[k] {
            out.push(format!("vf{k}: {:08X?} / {:08X?}", a.vf[k], b.vf[k]));
        }
    }
    field!(vi);
    field!(acc);
    field!(q);
    field!(p);
    field!(i);
    field!(r);
    field!(mac);
    field!(status);
    field!(clip);
    field!(flag_history);
    field!(flag_ready);
    field!(pc);
    // Q's pending value only means something while one is pending.
    let pending = |v: &Vu| Option::<(u32, u32)>::from(v.pending_q);
    if pending(a) != pending(b) {
        out.push(format!("pending_q: {:X?} / {:X?}", pending(a), pending(b)));
    }
    field!(pending_p);
    field!(cycle);
    field!(steps);
    field!(runaways);
    field!(paused);
    for k in 1..32 {
        if a.vf_ready[k] != b.vf_ready[k] || a.vf_mask[k] != b.vf_mask[k] {
            out.push(format!(
                "vf{k} ready: {:X} {:X} / {:X} {:X}",
                a.vf_ready[k], a.vf_mask[k], b.vf_ready[k], b.vf_mask[k]
            ));
        }
    }
    if a.data != b.data {
        let q = (0..a.data.len() / 16).find(|&q| a.data[q * 16..q * 16 + 16] != b.data[q * 16..q * 16 + 16]);
        out.push(format!("data, from quadword {q:?}"));
    }
    if out.is_empty() {
        return None;
    }
    out.truncate(8);
    Some(out.join("; "))
}
