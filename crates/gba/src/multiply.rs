//! The carry after a multiplication. Manuals say that it means nothing, but
//! it is always the same: a bit of the multiplier's second row of results,
//! which has to be worked out as the chip does.
//!
//! Each cycle takes 8 bits of the multiplier as four digits of -2 to 2
//! (Booth's recoding), and adds four multiples of the other number with
//! adders that keep their carries apart. The work stops when what is left of
//! the multiplier is all sign. The two rows are then turned into place and
//! added, and the last bit turned out of the carries is the flag.

/// 33 bits: what an adder has of each row.
const ROW: u64 = 0x1_FFFF_FFFF;

/// The two rows when they are ready to be added: sums, and carries.
fn rows(a: u32, by: u32, more: u64, signed: bool) -> (u64, u64, u32) {
    let wide = |v: u32| if signed { i64::from(v as i32) } else { i64::from(v) };
    let (a, mut by) = (wide(a), wide(by));
    // The lowest bit of the multiplier goes first, with what is added. (The 1
    // that its negation lacks comes with the last addition.)
    let first = if by & 1 != 0 { !a as u64 } else { 0 };
    let (mut done_sums, mut done_carries) = (u128::from(more & 1), u128::from(first & 1));
    let (mut sums, mut carries) = (more >> 1 & ROW, first >> 1 & ROW);
    let mut above = more >> 34;
    let (mut place, mut cycles) = (1, 0);
    loop {
        for i in 0..4 {
            let digit = by >> (2 * i) & 7;
            let (multiple, negative) = match digit {
                0 | 7 => (0, 0),
                1 | 2 => (a, 0),
                3 => (2 * a, 0),
                4 => (!(2 * a), 1),
                _ => (!a, 1),
            };
            let multiple = multiple as u64;
            let x = multiple & ROW;
            let sum = sums ^ x ^ carries;
            let carry = (sums & x | x & carries | sums & carries) << 1 | negative;
            done_sums |= u128::from(sum & 3) << place;
            done_carries |= u128::from(carry & 3) << place;
            // The signs, without extending them.
            let signs = (above & 1) + (!carries >> 32 & 1) + (!multiple >> 33 & 1);
            sums = (sum >> 2 | signs << 31) & ROW;
            carries = (carry >> 2 | (!above >> 1 & 1) << 32) & ROW;
            above >>= 2;
            place += 2;
        }
        by >>= 8;
        cycles += 1;
        if by == 0 || signed && by == -1 || cycles == 4 {
            break;
        }
    }
    done_sums |= u128::from(sums) << place;
    done_carries |= u128::from(carries) << place;
    (done_sums as u64, done_carries as u64, cycles)
}

/// The carry after `a * by + more` of 32 bits.
pub fn carry(a: u32, by: u32, more: u32) -> u32 {
    (rows(a, by, u64::from(more), true).1 >> 31) as u32 & 1
}

/// The carry after one of 64 bits.
pub fn carry_long(a: u32, by: u32, more: u64, signed: bool) -> u32 {
    let (_, carries, cycles) = rows(a, by, more, signed);
    (carries >> if cycles == 4 { 63 } else { 31 }) as u32 & 1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rows are those of the product: added, they give it.
    #[test]
    fn rows_add_up() {
        let mut seed = 1u64;
        let mut next = || {
            seed = seed
                .wrapping_mul(0x5851_F42D_4C95_7F2D)
                .wrapping_add(0x1405_7B7E_F767_814F);
            (seed >> 32) as u32 >> (seed >> 27 & 31)
        };
        for _ in 0..10_000 {
            let (a, by) = (next(), next());
            let more = u64::from(next()) << 32 | u64::from(next());
            for signed in [false, true] {
                let product = if signed {
                    i64::from(a as i32).wrapping_mul(i64::from(by as i32)) as u64
                } else {
                    u64::from(a) * u64::from(by)
                };
                let (sums, carries, cycles) = rows(a, by, more, signed);
                let sum = sums.wrapping_add(carries).wrapping_add(u64::from(by & 1));
                let width = if cycles == 4 { u64::MAX } else { u64::from(u32::MAX) };
                assert_eq!(sum & width, product.wrapping_add(more) & width, "{a:x} * {by:x}");
            }
        }
    }
}
