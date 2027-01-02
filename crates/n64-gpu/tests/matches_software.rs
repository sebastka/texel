//! The card draws what the software RDP draws: random drawings by both, with
//! the processor reading and writing around them, and pictures shown. CASES
//! and SEED choose which; EACH=1 compares all memory after each drawing.
//! Without a graphics card the tests pass and say so.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use texel_n64::Region;
use texel_n64::away::{Away, Drawer, Link};
use texel_n64::map::Map;
use texel_n64::ram::Ram;
use texel_n64::rdp::Rdp;
use texel_n64::rdp::random::{Random, drawing, setting, start};
use texel_n64::vi::{CONTROL, H_VIDEO, ORIGIN, V_VIDEO, Vi, WIDTH, X_SCALE, Y_SCALE};
use texel_n64_gpu::GpuDrawer;

const SIZE: usize = 0x8_0000;

/// Both, which must say the same.
struct Both {
    software: Drawer,
    card: GpuDrawer,
    answer: Option<Vec<u32>>,
}

/// Drawings in all, and those the card left to the software.
static DRAWN: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

impl Drop for Both {
    fn drop(&mut self) {
        let [_, all, software, _] = self.card.counts;
        DRAWN[0].fetch_add(all, Relaxed);
        DRAWN[1].fetch_add(software, Relaxed);
    }
}

impl Link for Both {
    fn send(&mut self, message: Vec<u32>, _pictures: u32) {
        let expected = self.software.take(&message).expect("a message");
        let taken = pollster::block_on(self.card.take(&message)).expect("a message");
        assert!(!self.card.is_lost(), "{}", self.card.refused().unwrap_or_default());
        for picture in taken.pictures {
            let picture = pollster::block_on(picture);
            let soft = self.software.picture();
            assert_eq!((picture.width, picture.height), (soft.width, soft.height));
            let differs = picture.pixels.iter().zip(&soft.pixels).position(|(a, b)| a != b);
            assert_eq!(differs, None, "pictures");
        }
        assert!(!self.card.is_lost(), "{}", self.card.refused().unwrap_or_default());
        if of("EACH").is_some() {
            // (Goes on, with the software's.)
            let all: Vec<_> = (0..expected.len())
                .filter(|k| taken.answer[*k] != expected[*k])
                .collect();
            if let Some(k) = all.first() {
                let what = (all.len(), expected.len(), *k, taken.answer[*k], expected[*k]);
                println!("differs: {what:x?}");
            }
            self.answer = Some(expected);
            return;
        }
        let differs = taken.answer.iter().zip(&expected).position(|(a, b)| a != b);
        assert_eq!(
            differs,
            None,
            "answers: {:x?}",
            differs.map(|k| (taken.answer[k], expected[k]))
        );
        assert_eq!(taken.answer.len(), expected.len());
        self.answer = Some(taken.answer);
    }

    fn answer(&mut self) -> Option<Vec<u32>> {
        self.answer.take()
    }
}

fn of(name: &str) -> Option<u64> {
    std::env::var(name).ok().and_then(|v| v.parse().ok())
}

#[test]
fn random_drawings() {
    let (cases, first) = (of("CASES").unwrap_or(40), of("SEED").unwrap_or(1));
    let each = of("EACH").is_some();
    for case in first..first + cases {
        let card = match GpuDrawer::new_blocking() {
            Ok(card) => card,
            Err(e) => return eprintln!("skipped: {e}"),
        };
        let mut r = Random::new(case);
        let mut ram = Ram::new(SIZE);
        (0..SIZE).step_by(4).for_each(|at| ram.write32(at, r.any() as u32));
        let (mut rdp, mut map) = (Rdp::new(SIZE), Map::new(SIZE));
        rdp.hidden.iter_mut().for_each(|v| *v = r.any() as u8 >> 6);
        let link = Both {
            software: Drawer::default(),
            card,
            answer: None,
        };
        let mut away = Away::new(Box::new(link), Region::Ntsc);
        away.send_all(&ram, &mut map, &rdp);
        let mut list = start();
        list.extend((0..40).map(|_| setting(&mut r)));
        for step in 0..60 {
            list.extend((0..r.below(5)).map(|_| setting(&mut r)).collect::<Vec<_>>());
            list.extend(drawing(&mut r));
            away.draw(&list, &ram, &mut map);
            if each {
                away.bring_all(&mut ram, &mut map, &mut rdp);
                println!("case {case}, step {step}: {list:x?} {:x?} {:x?}", rdp.state, rdp.tiles);
                away.send_all(&ram, &mut map, &rdp);
            }
            list.clear();
            for _ in 0..r.below(8) * r.below(8) {
                let at = ((0x1_0000 + r.below(0x5_0000)) & !3) as usize;
                if r.below(8) != 0 {
                    ram.write8(at, r.any() as u8);
                    away.after_write(at as u32, 1, &ram, &mut map);
                } else {
                    away.before_read(at as u32, 4, &mut ram, &mut map);
                }
            }
            if r.below(10) == 0 && !each {
                let mut vi = Vi::new(Region::Ntsc);
                vi.regs[CONTROL] = (r.any() as u32 & 0x1_0318) | (2 + r.below(2) as u32);
                vi.regs[ORIGIN] = 0x1_0000 + 0x80 * r.below(8) as u32;
                vi.regs[WIDTH] = 64;
                (vi.regs[H_VIDEO], vi.regs[V_VIDEO]) = (0x6C_02EC, 0x25_01FF);
                (vi.regs[X_SCALE], vi.regs[Y_SCALE]) = (0x200, 0x400);
                away.show(&vi, &ram, &mut map);
            }
        }
        away.bring_all(&mut ram, &mut map, &mut rdp);
    }
    let [all, software] = [&DRAWN[0], &DRAWN[1]].map(|n| n.load(Relaxed));
    println!("{all} drawings, {software} in software");
    assert!(software * 4 < all, "{software} of {all} in software");
}
