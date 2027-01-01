//! Public test ROMs: those of `roms/roms.zip` (made by `roms/update.py`),
//! and more when `TEXEL_NES_TESTS` is a folder with the collection
//! <https://github.com/christopherpow/nes-test-roms>, unpacked (most of it
//! has no licence to be kept here).

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use texel_nes::{Error, HEIGHT, Header, Region, System, WIDTH, Zapper, button, codes};

/// Those that fail, as `failing.txt` beside this file has them: one that
/// passes, or another that fails, fails the test.
const FAILING: &str = include_str!("failing.txt");

/// By path in the collection.
type Files = BTreeMap<String, Vec<u8>>;

/// Of the collection, those that tell their result by themselves.
const SUITES: &[&str] = &[
    "apu_mixer",
    "apu_reset",
    "apu_test/rom_singles",
    "blargg_apu_2005.07.30",
    "blargg_nes_cpu_test5",
    "blargg_ppu_tests_2005.09.15b",
    "branch_timing_tests",
    "cpu_dummy_reads",
    "cpu_dummy_writes",
    "cpu_exec_space",
    "cpu_interrupts_v2/rom_singles",
    "cpu_reset",
    "cpu_timing_test6",
    "dmc_dma_during_read4",
    "instr_misc/rom_singles",
    "instr_test-v5/rom_singles",
    "instr_timing/rom_singles",
    "mmc3_test_2/rom_singles",
    "oam_read",
    "oam_stress",
    "pal_apu_tests",
    "ppu_open_bus",
    "ppu_read_buffer",
    "ppu_vbl_nmi/rom_singles",
    "read_joy3",
    "sprdma_and_dmc_dma",
    "sprite_hit_tests_2005.10.05",
    "sprite_overflow_tests",
    "vbl_nmi_timing",
];

fn packed() -> Files {
    let data = include_bytes!("roms/roms.zip");
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
    (0..zip.len())
        .map(|i| {
            let mut file = zip.by_index(i).unwrap();
            let mut data = Vec::new();
            file.read_to_end(&mut data).unwrap();
            (file.name().unwrap().into_owned(), data)
        })
        .collect()
}

fn unpacked(root: &Path, out: &mut Files) {
    for suite in SUITES {
        let dir = root.join(suite);
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = e.path();
            // (Those that want a person: to read errors, or press buttons.)
            let person = ["count_errors", "test_buttons"]
                .iter()
                .any(|n| path.to_string_lossy().contains(n));
            if !person && path.extension().is_some_and(|e| e == "nes") {
                let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                out.insert(name, std::fs::read(&path).unwrap());
            }
        }
    }
}

/// What is written on the first screen, for fonts in ASCII's order.
fn screen(s: &System) -> String {
    let lines: Vec<String> = (0..30)
        .map(|y| {
            let line: String = (0..32)
                .map(|x| {
                    let c = s.debug_picture(0x2000 + 32 * y + x) & 0x7F;
                    if (0x20..0x7F).contains(&c) { char::from(c) } else { ' ' }
                })
                .collect();
            line.trim().to_owned()
        })
        .filter(|l| !l.is_empty())
        .collect();
    lines.join(" / ")
}

/// The picture, in the folder `TEXEL_NES_PICTURES`.
fn save(name: &str, s: &System) {
    let Ok(dir) = std::env::var("TEXEL_NES_PICTURES") else {
        return;
    };
    let file = Path::new(&dir).join(format!("{}.png", name.replace(['/', ' '], "_")));
    let mut e = png::Encoder::new(std::fs::File::create(file).unwrap(), WIDTH as u32, HEIGHT as u32);
    e.set_color(png::ColorType::Rgba);
    e.write_header().unwrap().write_image_data(&s.frame()).unwrap();
}

fn run(name: &str, rom: &[u8]) -> Result<(), String> {
    let mut rom = rom.to_vec();
    if name.contains("6-MMC3_alt") {
        // (Of the chip's other revision, which its old header cannot say.)
        (rom[7], rom[8], rom[10]) = (rom[7] | 8, 0x40, 7);
    }
    let region = name.contains("pal_").then_some(Region::Pal);
    let mut s = System::new(&rom, region).map_err(|e| e.to_string())?;
    let mut reset_in = None;
    let mut before = 0;
    let mut tells = false;
    for f in 0..60 * 45 {
        s.run_frame();
        // Most leave their result in the cartridge's RAM.
        let told = (0x6001..0x6004).map(|at| s.debug_read(at)).eq([0xDE, 0xB0, 0x61]);
        tells |= told;
        if told && f > 5 {
            let code = s.debug_read(0x6000);
            let same = std::mem::replace(&mut before, code) == code;
            match code {
                0x80 => {}
                0x81 if same => {}
                0x81 => reset_in = Some(f + 10),
                0 => return Ok(()),
                code => {
                    save(name, &s);
                    let text: String = (0x6004..0x7000)
                        .map(|at| s.debug_read(at))
                        .take_while(|c| *c != 0)
                        .map(|c| if c == b'\n' { '/' } else { char::from(c) })
                        .collect();
                    return Err(format!("{code}: {}", text.trim()));
                }
            }
        }
        if reset_in == Some(f) {
            reset_in = None;
            s.press_reset();
        }
        if !tells && f % 30 == 0 {
            let text = screen(&s).to_uppercase();
            // (Holy Mapperel's: only digits are where ASCII has them.)
            if name.starts_with("holy-mapperel/") {
                if text.contains(" / : 0000 / : / ") {
                    return Ok(());
                }
                if text.contains(" / : / ") {
                    break;
                }
                continue;
            }
            // (The next two have several right answers.)
            let sums = ["159A7A8F", "5E3DF9C4", "85CFD627", "F018C287", "440EF923", "E52F41A5"];
            if sums.iter().any(|s| text.contains(s)) {
                return Ok(());
            }
            let done = text.contains("ALL TESTS COMPLETE") && !text.contains("ERROR");
            if done || text.contains("PASS") && !text.contains("FAIL") || text.ends_with("$01") {
                return Ok(());
            }
            if text.contains("FAIL") || text.contains("ERROR") || f > 60 && text.contains('$') && text.len() < 40 {
                break;
            }
        }
    }
    save(name, &s);
    Err(screen(&s))
}

#[test]
fn test_roms() {
    let mut files = packed();
    assert_eq!(
        files.remove("VERSION").unwrap(),
        include_str!("roms/version.txt").trim().as_bytes(),
        "roms.zip is not of version.txt's release: run roms/update.py"
    );
    files.retain(|name, _| name.ends_with(".nes"));
    if let Ok(root) = std::env::var("TEXEL_NES_TESTS") {
        unpacked(Path::new(&root), &mut files);
    }
    let only = std::env::var("TEXEL_NES_ONLY").unwrap_or_default();
    let all: Vec<(&String, &Vec<u8>)> = files
        .iter()
        .filter(|(name, _)| only.split(',').any(|o| name.contains(o)))
        .collect();
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get().min(14)) {
            scope.spawn(|| {
                while let Some((name, rom)) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(why) = run(name, rom) {
                        failed.lock().unwrap().push(((*name).clone(), why));
                    }
                }
            });
        }
    });
    let mut failed = failed.into_inner().unwrap();
    failed.sort();
    println!("{} of {} pass", all.len() - failed.len(), all.len());
    let known: Vec<&str> = FAILING
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    let mut wrong = 0;
    for (name, why) in &failed {
        let new = !known.contains(&name.as_str());
        wrong += usize::from(new);
        println!("{} {name}: {why}", if new { "FAILS" } else { "fails (known)" });
    }
    for (name, _) in &all {
        if known.contains(&name.as_str()) && !failed.iter().any(|f| f.0 == **name) {
            wrong += 1;
            println!("PASSES now, still in failing.txt: {name}");
        }
    }
    assert_eq!(wrong, 0, "results other than failing.txt's");
}

/// An NES 2.0 file: a program of `prg` banks of 16 KB, patterns of `chr`
/// banks of 8 KB (none: RAM), and what fills them.
fn made(mapper: u16, sub: u8, [prg, chr]: [u8; 2], mut fill: impl FnMut(usize) -> u8) -> Vec<u8> {
    let mut rom = b"NES\x1A".to_vec();
    rom.extend([prg, chr, (mapper << 4) as u8 | 2, mapper as u8 & 0xF0 | 8]);
    rom.extend([
        sub << 4 | (mapper >> 8) as u8,
        0,
        0x70,
        if chr == 0 { 7 } else { 0 },
        0,
        0,
        0,
        0,
    ]);
    rom.extend((0..usize::from(prg) * 0x4000 + usize::from(chr) * 0x2000).map(&mut fill));
    rom
}

/// A program that counts at $10 and in the battery's RAM, puts the value at
/// $9000 at $11, and the first controller's A at $12.
fn small() -> Vec<u8> {
    const CODE: [u8; 32] = [
        0xE6, 0x10, 0xA5, 0x10, 0x8D, 0x00, 0x60, 0xAD, 0x00, 0x90, 0x85, 0x11, 0xA9, 0x01, 0x8D, 0x16, 0x40, 0xA9,
        0x00, 0x8D, 0x16, 0x40, 0xAD, 0x16, 0x40, 0x29, 0x01, 0x85, 0x12, 0x4C, 0x00, 0x80,
    ];
    made(0, 0, [2, 1], |i| match i {
        0..32 => CODE[i],
        0x1000 => 0x42,
        0x7FFD => 0x80,
        _ => 0,
    })
}

#[test]
fn states_and_battery() {
    let rom = small();
    let mut a = System::new(&rom, None).unwrap();
    (0..5).for_each(|_| a.run_frame());
    assert!(a.battery_written());
    assert_eq!(a.battery_size(), 0x2000);
    _ = a.take_audio();
    let state = a.save_state();
    let mut b = System::new(&rom, None).unwrap();
    b.load_state(&state).unwrap();
    assert_eq!(a.state_checksum(), b.state_checksum());
    for _ in 0..30 {
        a.run_frame();
        b.run_frame();
    }
    assert_eq!(a.save_state(), b.save_state());
    assert_eq!(a.frame(), b.frame());
    // (Not the same samples: the sound goes on from what was heard before.)
    assert!(!a.take_audio().is_empty() && !b.take_audio().is_empty());

    let kept = a.battery();
    assert!(!a.battery_written());
    let mut c = System::new(&rom, None).unwrap();
    c.set_battery(&kept).unwrap();
    assert_eq!(c.battery(), kept);
    assert!(c.set_battery(&kept[..100]).is_err());
    a.reset();
    assert_eq!(a.battery(), kept);

    let mut other = rom.clone();
    *other.last_mut().unwrap() = 1;
    let mut other = System::new(&other, None).unwrap();
    assert_eq!(other.load_state(&state), Err(Error::StateMismatch));
    let mut pal = System::new(&rom, Some(Region::Pal)).unwrap();
    assert_eq!(pal.load_state(&state), Err(Error::StateMismatch));
    for len in [0, 3, 8, 12, 500, state.len() - 1] {
        assert!(matches!(b.load_state(&state[..len]), Err(Error::BadState(_))));
    }
}

#[test]
fn buttons_and_codes() {
    let mut s = System::new(&small(), None).unwrap();
    s.run_frame();
    assert_eq!((s.debug_read(0x11), s.debug_read(0x12)), (0x42, 0));
    s.set_buttons(0, button::A);
    s.set_zapper(Some(Zapper::default()));
    s.run_frame();
    assert_eq!(s.debug_read(0x12), 1);
    let state = s.save_state();
    let of = |at, value, old| vec![codes::Code::Rom { at, value, old }];
    s.set_codes(of(0x9000, 7, Some(0x42)));
    s.run_frame();
    assert_eq!(s.debug_read(0x11), 7);
    // They are not of the state, and stay after one.
    s.load_state(&state).unwrap();
    assert_eq!(s.debug_read(0x11), 0x42);
    s.run_frame();
    assert_eq!(s.debug_read(0x11), 7);
    s.set_codes(of(0x9000, 7, Some(0x43)));
    s.run_frame();
    assert_eq!(s.debug_read(0x11), 0x42);
    s.set_codes(codes::parse("0300:55+00030166").unwrap());
    s.run_frame();
    assert_eq!((s.debug_read(0x300), s.debug_read(0x301)), (0x55, 0x66));
}

#[test]
fn headers() {
    let rom = made(0x2E, 3, [2, 1], |_| 0);
    let h = Header::read(&rom).unwrap();
    assert_eq!((h.mapper, h.submapper, h.saved, h.chr_rom), (0x2E, 3, 0x2000, 0x2000));
    assert!(matches!(System::new(&rom, None), Err(Error::Board(0x2E))));
    assert!(System::new(&[], None).is_err());
    assert!(System::new(&rom[..16], None).is_err());
    assert!(System::new(&[0xFF; 0x8000], None).is_err());
}

/// Every board, with programs and patterns of noise and damaged states:
/// nothing may panic.
#[test]
fn noise() {
    let mut boards = 0;
    for mapper in 0..600 {
        let mut seed = 0x1234_5678 + u32::from(mapper);
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 11) as u8
        };
        for sub in 0..if matches!(mapper, 1 | 4 | 16 | 30 | 176 | 268 | 446) {
            10
        } else {
            2
        } {
            let sizes = [[2, 1], [32, 0], [16, 32], [3, 0]][usize::from(next() & 3)];
            // Every so often a write to a register, and no opcode that stops.
            let mut before = 0;
            let rom = made(mapper, sub, sizes, |i| {
                let v = next();
                let from = std::mem::replace(&mut before, v);
                match i % 8 {
                    0 => 0x8D,
                    2 => [0x80, 0xA0, 0xC0, 0xE0, 0x50, 0x40, 0x20, 0x90][usize::from(from & 7)] | v & 0x1F,
                    4 if v & 0x1F == 0x12 => 0xEA,
                    _ => v,
                }
            });
            let Ok(mut s) = System::new(&rom, None) else { continue };
            boards += 1;
            for start in [0x8000, 0xC000] {
                s.press_reset();
                s.debug_jump(start);
                (0..3).for_each(|_| s.run_frame());
                _ = s.take_audio();
            }
            let state = s.save_state();
            s.load_state(&state).unwrap_or_else(|e| panic!("mapper {mapper}: {e}"));
            assert!(s.save_state() == state, "mapper {mapper}: another state once loaded");
            for _ in 0..12 {
                let mut bad = state.clone();
                let at = (usize::from(next()) << 16 | usize::from(next()) << 8 | usize::from(next())) % bad.len();
                // (Most of it is memory: the registers are at both ends.)
                let at = if next() & 1 == 0 { at % 600 } else { at };
                bad[at.max(12)] = next();
                let end = bad.len() - 1 - usize::from(next());
                bad[end] = next();
                // (Whether it was taken or not, the game goes on.)
                _ = s.load_state(&bad);
                s.run_frame();
                _ = (s.take_audio(), s.frame());
            }
            let battery = s.battery();
            s.set_battery(&battery).unwrap();
            s.reset();
        }
    }
    assert!(boards > 200, "{boards} boards");
}
