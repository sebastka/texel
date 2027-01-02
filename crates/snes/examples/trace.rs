//! Follows a game: `trace ROM FRAMES STEPS [ADDRESS...]` runs it so many
//! frames, prints where the processor is for so many instructions (a loop's
//! once), and the memory there (16 bytes from each address, in hex; `a`
//! before it: the sound processor's).

use std::collections::HashMap;

use texel_snes::{Header, Region, System};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [rom, frames, steps, at @ ..] = args.as_slice() else {
        eprintln!("trace ROM FRAMES STEPS [ADDRESS...]");
        return;
    };
    let rom_data = std::fs::read(rom).expect("the file is read");
    let header = Header::read(&rom_data).expect("a game");
    let region = Region::from_name(rom).unwrap_or(header.region);
    let mut s = System::new(&rom_data, Some(region), None).expect("it starts");
    (0..frames.parse().unwrap_or(0)).for_each(|_| s.run_frame());
    let mut seen = HashMap::<u32, u32>::new();
    for _ in 0..steps.parse().unwrap_or(0) {
        let times = seen.entry(s.debug_pc().0).or_default();
        *times += 1;
        if *times < 3 {
            println!("{}", s.debug_line());
        }
        s.run_step();
    }
    println!("{}", s.debug_line());
    for a in at {
        let (sound, a) = a.strip_prefix('a').map_or((false, a.as_str()), |a| (true, a));
        let a = u32::from_str_radix(a, 16).unwrap_or(0);
        let read = |k| {
            if sound {
                s.debug_sound(a as u16 + k as u16)
            } else {
                s.debug_read(a + k)
            }
        };
        let bytes: Vec<String> = (0..16).map(|k| format!("{:02X}", read(k))).collect();
        println!("{a:06X}: {}", bytes.join(" "));
    }
}
