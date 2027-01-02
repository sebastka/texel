//! Random drawings, eight pixels at a time and one at a time.

use super::random::{Random, drawing, setting, start};
use super::*;

#[test]
fn eight_as_one() {
    let of = |name: &str| std::env::var(name).ok().and_then(|v| v.parse().ok());
    let (cases, first) = (of("CASES").unwrap_or(400), of("SEED").unwrap_or(1u64));
    let (mut drawn, mut steps) = (0, 0);
    for case in first..first + cases {
        let mut r = Random::new(case);
        let mut rams = [Ram::new(0x8_0000), Ram::new(0x8_0000)];
        for at in (0..0x8_0000).step_by(4) {
            let v = r.any() as u32;
            rams.iter_mut().for_each(|ram| ram.write32(at, v));
        }
        let mut pair = [Rdp::new(0x8_0000), Rdp::new(0x8_0000)];
        for k in 0..pair[0].hidden.len() {
            let v = r.any() as u8 >> 6;
            pair.iter_mut().for_each(|p| p.hidden[k] = v);
        }
        pair[1].slowly = true;
        let mut list = start();
        list.extend((0..40).map(|_| setting(&mut r)));
        for step in 0..30 {
            for _ in 0..r.below(5) {
                list.push(setting(&mut r));
            }
            list.extend(drawing(&mut r));
            let before = rams[0].bytes.clone();
            for (rdp, ram) in pair.iter_mut().zip(&mut rams) {
                rdp.run(ram, &list);
            }
            let same = rams[0].bytes == rams[1].bytes && pair[0].hidden == pair[1].hidden;
            if !same {
                let at = rams[0].bytes.iter().zip(&rams[1].bytes).position(|(a, b)| a != b);
                let hidden = pair[0].hidden.iter().zip(&pair[1].hidden).position(|(a, b)| a != b);
                panic!(
                    "case {case}, step {step}: memory {at:x?}, hidden {hidden:x?}; last {:x?}\n{:x?}\n{:x?}",
                    &list[list.len().saturating_sub(24)..],
                    pair[0].state,
                    pair[0].tiles
                );
            }
            list.clear();
            steps += 1;
            drawn += usize::from(rams[0].bytes != before);
        }
    }
    assert!(drawn * 4 > steps, "only {drawn} of {steps} drew something");
}
