//! The EE's slices, compiled and interpreted: the time a program reads.

use texel_ps2::Ps2;

#[global_allocator]
static HEAP: texel_native_jit::window::Heap = texel_native_jit::window::Heap;

fn i(op: u32, rs: u32, rt: u32, imm: i32) -> u32 {
    op << 26 | rs << 21 | rt << 16 | (imm as u32 & 0xFFFF)
}
fn r(funct: u32, rs: u32, rt: u32, rd: u32, sa: u32) -> u32 {
    rs << 21 | rt << 16 | rd << 11 | sa << 6 | funct
}

/// A loop whose passes take longer than a slice, of blocks that go on in one
/// another, with a read of timer 0 in each pass. A look for a wait cuts the
/// stretch of slices when the EE comes back to where it began, and finds
/// none: what runs after must know (it went on for hundreds of cycles past
/// its slice, the timer behind).
fn program() -> Vec<u8> {
    let [addiu, ori, lui, lw, sw, beq, andi, j] = [9, 13, 15, 35, 43, 4, 12, 2];
    let mut words = vec![
        0x4080_6000, // mtc0 zero, Status: no ERL.
        0x0000_000F, // sync
        i(lui, 0, 24, 0xB000),
        i(ori, 0, 8, 0x80),
        i(sw, 24, 8, 0x10), // T0_MODE: counting, at the bus clock.
        i(lui, 0, 16, 0x8010),
    ];
    let start = words.len() as u32;
    for _ in 0..100 {
        words.extend([
            i(addiu, 9, 9, 1),
            r(0x21, 10, 9, 10, 0),
            i(addiu, 11, 10, 3),
            i(beq, 0, 0, 2),
            r(0x26, 10, 11, 12, 0),
            0, // (Jumped over.)
        ]);
    }
    words.extend([
        // The time, into a table of 4,096.
        i(lw, 24, 2, 0),
        i(sw, 16, 2, 0),
        i(addiu, 16, 16, 4),
        i(andi, 16, 16, 0x3FFC),
        i(lui, 0, 11, 0x8010),
        r(0x25, 16, 11, 16, 0),
        j << 26 | (0x1FC0_0000 + 4 * start) >> 2,
        0,
    ]);
    let mut bios: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    bios.resize(4 << 20, 0);
    bios
}

#[test]
fn time_is_the_interpreters() {
    let bios = program();
    let [mut interpreted, mut compiled] = [false, true].map(|compiled| {
        let mut ps2 = Box::new(Ps2::new(&bios));
        ps2.ee.waits.on = true;
        if compiled {
            texel_native_jit::attach_ps2(&mut ps2).expect("a compiler");
        }
        ps2
    });
    for frame in 0..30 {
        let tables = [&mut interpreted, &mut compiled].map(|ps2| {
            if let Some(jit) = &mut ps2.ee.jit {
                jit.take_ready();
            }
            ps2.run(ps2.bus.frame_cycles());
            if let Some(jit) = &mut ps2.ee.jit {
                jit.end_frame();
            }
            ps2.settle();
            ps2.bus.ram[0x10_0000..0x10_4000].to_vec()
        });
        assert!(tables[0].iter().any(|&b| b != 0), "the program runs");
        assert!(tables[0] == tables[1], "frame {frame}: other times read");
    }
    let jit = compiled.ee.jit.as_ref().expect("attached");
    assert!(jit.stats.runs > 1000, "{:?}", jit.stats);
}
