//! Public test ROMs: those of `roms/roms.zip` (made by `roms/update.py`),
//! and FuzzARM's (<https://github.com/DenSinH/FuzzARM>, GPL: not kept here)
//! when `TEXEL_GBA_FUZZARM` is the folder they are in.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use texel_gba::{Error, HEIGHT, Header, Save, Sensor, System, WIDTH, button, codes, link::Link};

/// Those that fail, as `failing.txt` beside this file has them, with how
/// much of each passes: any other result fails the test.
const FAILING: &str = include_str!("failing.txt");
/// What the tests that only show a picture show when they pass: told by
/// people, kept as a checksum.
const PICTURES: &str = include_str!("pictures.txt");
const VERSIONS: &str = include_str!("roms/versions.txt");

/// By path: the collection's name, then its own.
type Files = BTreeMap<String, Vec<u8>>;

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

/// The suites of `mgba/suite.gba`, as its menu has them, and frames each is
/// given (the last shows pictures: see `suite_picture`).
const SUITES: [(&str, u32); 13] = [
    ("memory", 600),
    ("io-read", 300),
    ("timing", 3000),
    ("timers", 6000),
    ("timer-irq", 1200),
    ("shifter", 300),
    ("carry", 300),
    ("multiply-long", 300),
    ("bios-math", 300),
    ("dma", 900),
    ("sio-read", 300),
    ("sio-timing", 300),
    ("misc-edge", 600),
];
const SUITE_PICTURES: u32 = 7;

fn names(files: &Files) -> Vec<String> {
    let mut out: Vec<String> = files
        .keys()
        .filter(|n| *n != "mgba/suite.gba")
        .filter_map(|n| n.strip_suffix(".gba"))
        .map(str::to_owned)
        .collect();
    out.extend(SUITES.iter().map(|(n, _)| format!("mgba/{n}")));
    out.extend((0..SUITE_PICTURES).map(|n| format!("mgba/video-{n}")));
    out
}

/// FNV-1a.
fn checksum(data: impl Iterator<Item = u8>) -> String {
    let h = data.fold(0xCBF2_9CE4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3)
    });
    format!("{h:016x}")
}

fn picture_checksum(s: &System) -> String {
    checksum(s.raw_frame().iter().flat_map(|v| v.to_le_bytes()))
}

fn save(s: &System, name: &str) {
    let Ok(dir) = std::env::var("TEXEL_GBA_PICTURES") else {
        return;
    };
    let file = Path::new(&dir).join(format!("{}.png", name.replace('/', "_")));
    let mut e = png::Encoder::new(std::fs::File::create(file).unwrap(), WIDTH as u32, HEIGHT as u32);
    e.set_color(png::ColorType::Rgba);
    e.write_header().unwrap().write_image_data(&s.frame()).unwrap();
}

fn press(s: &mut System, buttons: u16) {
    s.set_buttons(buttons);
    (0..3).for_each(|_| s.run_frame());
    s.set_buttons(0);
    (0..3).for_each(|_| s.run_frame());
}

fn suite(s: &mut System, n: usize) {
    (0..90).for_each(|_| s.run_frame());
    (0..n).for_each(|_| press(s, button::DOWN));
    press(s, button::A);
}

/// Text on the background whose map is at `map`, each tile being a letter
/// after `first`.
fn text(s: &System, map: u32, first: u8) -> Vec<String> {
    (0..20)
        .map(|y| {
            (0..30)
                .map(|x| char::from(s.debug_read(map + 64 * y + 2 * x).wrapping_add(first) & 0x7F))
                .collect::<String>()
                .trim()
                .to_owned()
        })
        .collect()
}

/// How a test ends: how much of it passes, or what is wrong.
fn run(name: &str, files: &Files) -> Result<(), String> {
    let (collection, short) = name.split_once('/').unwrap();
    let rom = files.get(&format!("{name}.gba")).unwrap_or(&files["mgba/suite.gba"]);
    // (`TEXEL_GBA_BIOS`: with a console's own, which none of this needs.)
    let bios = std::env::var("TEXEL_GBA_BIOS").ok().map(|f| std::fs::read(f).unwrap());
    let mut s = System::new(rom, bios.as_deref()).map_err(|e| e.to_string())?;
    s.set_corrected(false);
    // (Its logo goes by first.)
    if bios.is_some() {
        let mut left = 400;
        while left > 0 && s.debug_registers()[15] >> 24 != 8 {
            s.run_frame();
            left -= 1;
        }
    }
    let pictured = |s: &System| {
        let got = picture_checksum(s);
        let want = PICTURES.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(' '));
        save(s, name);
        match want {
            Some(want) if want == got => Ok(()),
            _ => Err(format!("shows {got}")),
        }
    };
    if collection == "mgba" {
        if let Some(n) = short.strip_prefix("video-") {
            suite(&mut s, SUITES.len());
            (0..n.parse().unwrap()).for_each(|_| press(&mut s, button::DOWN));
            press(&mut s, button::A);
            // Without the words that tell which of the two it is.
            press(&mut s, button::START);
            (0..30).for_each(|_| s.run_frame());
            let got = s.raw_frame().to_vec();
            save(&s, name);
            press(&mut s, button::RIGHT);
            (0..30).for_each(|_| s.run_frame());
            save(&s, &format!("{name}-wanted"));
            let wrong = got.iter().zip(s.raw_frame()).filter(|(a, b)| a != b).count();
            return if wrong == 0 {
                Ok(())
            } else {
                Err(format!("{wrong} pixels differ"))
            };
        }
        let n = SUITES.iter().position(|(n, _)| *n == short).unwrap();
        suite(&mut s, n);
        (0..SUITES[n].1).for_each(|_| s.run_frame());
        save(&s, name);
        let screen = text(&s, 0x0600_0800, b' ');
        let count = screen[1].split_whitespace().last().unwrap_or_default().to_owned();
        if std::env::var_os("TEXEL_GBA_LOG").is_some() {
            let log = s.battery();
            let log = String::from_utf8_lossy(log.split(|b| *b == 0).next().unwrap()).into_owned();
            println!("== {name} {count}\n{log}");
        }
        return match count.split_once('/') {
            Some((a, b)) if a == b && a != "0" => Ok(()),
            _ => Err(count),
        };
    }
    (0..600).for_each(|_| s.run_frame());
    match collection {
        "jsmolka" | "alyosha" if !short.starts_with("ppu/") || short.contains("start_up") => {
            save(&s, name);
            // The letters it drew, whatever their colours; and the number of
            // the test that failed.
            // (Above, some leave what they wrote there.)
            let letters = &s.raw_frame()[8 * WIDTH..];
            let back = letters[letters.len() - 1];
            let letters = checksum(letters.iter().map(|v| u8::from(*v != back)));
            let digit = |at: u32| u32::from(s.debug_read(0x0300_0000 + at));
            let failed = 100 * digit(0) + 10 * digit(4) + digit(8);
            match (letters.as_str(), failed) {
                (PASSED, _) => Ok(()),
                _ => Err(format!("test {failed}")),
            }
        }
        "nba" if !PICTURES.contains(&format!("{name} ")) => {
            save(&s, name);
            let screen: Vec<String> = (0..32)
                .flat_map(|block| text(&s, 0x0600_0000 + 0x800 * block, 0))
                .collect();
            if screen.iter().any(|l| l.contains("congratulations!")) {
                return Ok(());
            }
            let number = |what: &str| {
                let line = screen.iter().find_map(|l| l.strip_prefix(what));
                line.unwrap_or("?").trim().to_owned()
            };
            Err(format!("{}/{}", number("pass:"), number("total:")))
        }
        _ => pictured(&s),
    }
}

/// "All tests passed", as jsmolka's tests draw it.
const PASSED: &str = "51b4ef5a9ad8a3c5";

#[test]
fn test_roms() {
    let mut files = packed();
    assert_eq!(
        String::from_utf8_lossy(&files["VERSIONS"]),
        VERSIONS,
        "roms.zip is not of versions.txt: run roms/update.py"
    );
    if let Ok(folder) = std::env::var("TEXEL_GBA_FUZZARM") {
        for e in std::fs::read_dir(folder).unwrap().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(".gba") {
                files.insert(format!("fuzzarm/{name}"), std::fs::read(e.path()).unwrap());
            }
        }
    }
    let only = std::env::var("TEXEL_GBA_ONLY").unwrap_or_default();
    let all: Vec<String> = names(&files)
        .into_iter()
        .filter(|t| only.split(',').any(|o| t.contains(o)))
        .collect();
    assert!(!all.is_empty(), "no test ROMs of that name");
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get().min(16)) {
            scope.spawn(|| {
                while let Some(t) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(why) = run(t, &files) {
                        failed.lock().unwrap().push(format!("{t} {why}"));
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
    for line in &failed {
        let new = !known.contains(&line.as_str());
        wrong += usize::from(new);
        println!("{} {line}", if new { "FAILS" } else { "fails (known)" });
    }
    for line in known {
        let name = line.split_once(' ').unwrap().0;
        if all.iter().any(|t| t == name) && !failed.iter().any(|f| f == line) {
            wrong += 1;
            println!("not so any more, still in failing.txt: {line}");
        }
    }
    assert_eq!(wrong, 0, "results other than failing.txt's");
}

/// A cartridge that runs these instructions, with what its game's code and a
/// library's name tell of it.
fn cartridge(code: &[u32], game: &str, library: &str) -> Vec<u8> {
    let mut rom = vec![0; 0x400];
    rom[..4].copy_from_slice(&0xEA00_002Eu32.to_le_bytes());
    for (at, v) in rom[0xC0..].as_chunks_mut::<4>().0.iter_mut().zip(code) {
        *at = v.to_le_bytes();
    }
    rom[0xAC..0xAC + game.len()].copy_from_slice(game.as_bytes());
    rom[0xB2] = 0x96;
    rom[0x300..0x300 + library.len()].copy_from_slice(library.as_bytes());
    rom
}

/// An endless loop.
const LOOP: [u32; 1] = [0xEAFF_FFFE];

/// With a multiplayer transfer in each turn: the buttons go out, and what
/// came is written at 02000000h.
const TALK: [u32; 21] = [
    0xE3A0_0301, // mov r0, #0x04000000
    0xE280_0C01, // add r0, r0, #0x100
    0xE3A0_5402, // mov r5, #0x02000000
    0xE3A0_1000, // mov r1, #0
    0xE1C0_13B4, // strh r1, [r0, #0x34]
    0xE3A0_1A02, // mov r1, #0x2000
    0xE381_1003, // orr r1, r1, #3
    0xE1C0_12B8, // strh r1, [r0, #0x28]
    0xE590_3020, // 2: ldr r3, [r0, #0x20]
    0xE590_4024, // ldr r4, [r0, #0x24]
    0xE585_3000, // str r3, [r5]
    0xE585_4004, // str r4, [r5, #4]
    0xE1D0_13B0, // ldrh r1, [r0, #0x30]
    0xE1C0_12BA, // strh r1, [r0, #0x2A]
    0xE1D0_22B8, // ldrh r2, [r0, #0x28]
    0xE382_2080, // orr r2, r2, #0x80
    0xE1C0_22B8, // strh r2, [r0, #0x28]
    0xE3A0_6901, // mov r6, #0x4000
    0xE256_6001, // 1: subs r6, r6, #1
    0x1AFF_FFFD, // bne 1b
    0xEAFF_FFF2, // b 2b
];

/// A copy at the end of each line, of 12345678h. Waits until one leaves that
/// where nothing is, and then calls the BIOS without end: how many times is
/// at 02000000h, and a wrong answer at 02000004h.
const COPIES: [u32; 27] = [
    0xE3A0_0301, // mov r0, #0x04000000
    0xE3A0_5402, // mov r5, #0x02000000
    0xE59F_7058, // ldr r7, the last word
    0xE585_7100, // str r7, [r5, #0x100]
    0xE285_1C01, // add r1, r5, #0x100
    0xE580_10B0, // str r1, [r0, #0xB0]
    0xE285_1C02, // add r1, r5, #0x200
    0xE580_10B4, // str r1, [r0, #0xB4]
    0xE59F_103C, // ldr r1, the word before
    0xE580_10B8, // str r1, [r0, #0xB8]
    0xE3A0_4201, // mov r4, #0x10000000
    0xE594_3000, // 1: ldr r3, [r4]
    0xE153_0007, // cmp r3, r7
    0xE1A0_0000, // nop (else its steps and the lines' never meet)
    0x1AFF_FFFB, // bne 1b
    0xE286_6001, // 2: add r6, r6, #1
    0xE1A0_0006, // mov r0, r6
    0xE3A0_1007, // mov r1, #7
    0xEF06_0000, // svc 6: r0 / 7, and the rest in r1
    0xE081_1180, // add r1, r1, r0, lsl #3
    0xE041_1000, // sub r1, r1, r0
    0xE151_0006, // cmp r1, r6
    0x1585_6004, // strne r6, [r5, #4]
    0xE585_6000, // str r6, [r5]
    0xEAFF_FFF5, // b 2b
    0xA660_0001, // one word, at each line's end, repeated
    0x1234_5678,
];

/// Interrupts at each line, whose handler is in a memory that the BIOS is
/// then told to clear, with all else. 7 at 02000000h: that came back.
const CLEARED: [u32; 23] = [
    0xE28F_1044, // add r1, pc, #68
    0xE891_005C, // ldm r1, {r2, r3, r4, r6}
    0xE3A0_1403, // mov r1, #50331648
    0xE881_005C, // stm r1, {r2, r3, r4, r6}
    0xE3A0_0301, // mov r0, #67108864
    0xE500_1004, // str r1, [r0, #-4]
    0xE3A0_1010, // mov r1, #16
    0xE1C0_10B4, // strh r1, [r0, #4]
    0xE280_2C02, // add r2, r0, #512
    0xE3A0_1002, // mov r1, #2
    0xE1C2_10B0, // strh r1, [r2]
    0xE3A0_1001, // mov r1, #1
    0xE1C2_10B8, // strh r1, [r2, #8]
    0xE3A0_00FF, // mov r0, #255
    0xEF01_0000, // svc 0x00010000
    0xE3A0_5402, // mov r5, #33554432
    0xE3A0_1007, // mov r1, #7
    0xE5C5_1000, // strb r1, [r5]
    0xEAFF_FFFE, // b 48
    0xE3A0_1002, // mov r1, #2
    0xE280_0C02, // add r0, r0, #512
    0xE1C0_10B2, // strh r1, [r0, #2]
    0xE12F_FF1E, // bx lr
];

fn console(code: &[u32], game: &str, library: &str) -> System {
    System::new(&cartridge(code, game, library), None).unwrap()
}

#[test]
fn headers() {
    for bad in [vec![], vec![0; 0xBF], vec![0xFF; 0x8000]] {
        assert!(matches!(System::new(&bad, None), Err(Error::NotARom)));
    }
    let rom = cartridge(&LOOP, "AXVE", "FLASH1M_V103");
    let h = Header::read(&rom).unwrap();
    assert_eq!(
        (h.code.as_str(), h.save, h.clock, h.sensor),
        ("AXVE", Save::FlashLarge, false, None)
    );
    assert!(matches!(System::new(&rom, Some(&[0; 100])), Err(Error::BadBios)));
    // One that does nothing useful.
    let mut s = System::new(&rom, Some(&[0; 0x4000])).unwrap();
    (0..10).for_each(|_| s.run_frame());
    let h = Header::read(&cartridge(&LOOP, "U3IJ", "SIIRTC_V001")).unwrap();
    assert_eq!((h.save, h.clock, h.sensor), (Save::None, true, Some(Sensor::Light)));
    let s = console(&LOOP, "RZWE", "SRAM_V112");
    assert!(s.has_gyro() && !s.has_tilt() && !s.has_light() && !s.rumble());
    assert!(console(&LOOP, "KYGE", "EEPROM_V124").has_tilt());
}

#[test]
fn batteries() {
    for (library, sizes, largest) in [
        ("", &[][..], 0),
        ("SRAM_V112", &[0x8000, 0x1_0000], 0x1_0000),
        ("EEPROM_V124", &[0x200, 0x2000], 0x2000),
        ("FLASH_V126", &[0x1_0000], 0x1_0000),
        ("FLASH1M_V103", &[0x2_0000], 0x2_0000),
    ] {
        let mut s = console(&LOOP, "TEST", library);
        assert_eq!(s.has_battery(), !sizes.is_empty());
        assert_eq!(s.battery_size(), largest, "{library}");
        for size in [0, 1, 0x200, 0x2000, 0x8000, 0x1_0000, 0x2_0000, 0x4_0000] {
            let mut s = console(&LOOP, "TEST", library);
            let data: Vec<u8> = (0..size).map(|i| (i * 7) as u8).collect();
            assert_eq!(s.is_battery_size(size), sizes.contains(&size), "{library} {size}");
            assert_eq!(s.set_battery(&data).is_ok(), sizes.contains(&size), "{library} {size}");
            if sizes.contains(&size) {
                assert!(!s.battery_written());
                let kept = s.battery();
                assert!(data.starts_with(&kept) && !kept.is_empty());
                s.reset();
                assert_eq!(s.battery(), kept);
            }
        }
        s.reset();
        assert!(!s.take_battery_written());
    }
}

#[test]
fn states() {
    let files = packed();
    let rom = &files["jsmolka/ppu/stripes.gba"];
    let mut s = System::new(rom, None).unwrap();
    (0..20).for_each(|_| s.run_frame());
    let state = s.save_state();
    let after = |s: &mut System| {
        s.take_audio();
        s.set_buttons(button::A);
        (0..5).for_each(|_| s.run_frame());
        s.set_buttons(0);
        (s.state_checksum(), s.frame(), s.take_audio().len())
    };
    let first = after(&mut s);
    assert!(first.2.abs_diff(2 * 5 * 739) < 8, "{} samples", first.2);
    let mut other = System::new(rom, None).unwrap();
    other.load_state(&state).unwrap();
    assert_eq!(other.save_state(), state);
    let second = after(&mut other);
    assert_eq!((first.0, &first.1), (second.0, &second.1));
    s.load_state(&state).unwrap();
    assert_eq!(after(&mut s).0, first.0);

    // Another game's, another version's, and damaged ones.
    let mut small = console(&LOOP, "TEST", "");
    assert_eq!(small.load_state(&state), Err(Error::StateMismatch));
    let before = small.save_state();
    for bad in [&[][..], b"TEXELGBA", b"TEXELGBA\xFF\0\0\0", &state[..state.len() / 2]] {
        assert!(small.load_state(bad).is_err());
    }
    assert_eq!(small.save_state(), before);
    // Whatever one holds, the console runs on.
    let mut random = 1u32;
    let mut next = move || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize
    };
    for round in 0..400 {
        let mut damaged = state.clone();
        for _ in 0..1 + round % 8 {
            // (Most of it is memory: half of the changes are elsewhere.)
            let at = next() % if round % 2 == 0 { 600 } else { damaged.len() };
            let at = if next() % 2 == 0 { at } else { damaged.len() - 1 - at };
            damaged[at] = next() as u8;
        }
        if other.load_state(&damaged).is_ok() {
            (0..2).for_each(|_| other.run_frame());
            other.frame();
            other.take_audio();
            other.save_state();
        }
    }
}

/// What the program left at 02000000h.
fn heard(s: &System) -> [u16; 4] {
    [0, 2, 4, 6].map(|i| u16::from_le_bytes([s.debug_read(0x0200_0000 + i), s.debug_read(0x0200_0001 + i)]))
}

#[test]
fn linked() {
    let mut link = Link::new(console(&TALK, "TEST", ""), console(&TALK, "TEST", ""));
    link.consoles_mut()[0].set_buttons(button::A);
    link.consoles_mut()[1].set_buttons(button::L | button::UP);
    (0..10).for_each(|_| link.run_frame());
    let all = [0x3FF & !button::A, 0x3FF & !(button::L | button::UP), 0xFFFF, 0xFFFF];
    assert_eq!(link.consoles().iter().map(heard).collect::<Vec<_>>(), [all; 2]);

    let state = link.save_state();
    let mut other = Link::new(console(&TALK, "TEST", ""), console(&TALK, "TEST", ""));
    other.load_state(&state).unwrap();
    for l in [&mut link, &mut other] {
        l.consoles_mut()[1].set_buttons(button::B);
        (0..10).for_each(|_| l.run_frame());
    }
    assert_eq!(heard(&link.consoles()[0])[1], 0x3FF & !button::B);
    assert!(link.save_state() == other.save_state());
    for bad in [&[][..], &state[..11], &state[..state.len() / 2]] {
        assert!(other.load_state(bad).is_err());
    }
    assert!(link.save_state() == other.save_state());
    // One is turned off and on.
    link.consoles_mut()[1].reset();
    link.consoles_mut()[1].set_buttons(button::R);
    (0..10).for_each(|_| link.run_frame());
    assert_eq!(heard(&link.consoles()[0])[1], 0x3FF & !button::R);

    // Nobody at the other end.
    let mut alone = console(&TALK, "TEST", "");
    (0..10).for_each(|_| alone.run_frame());
    assert_ne!(heard(&alone), all);
}

#[test]
fn four_linked() {
    let new = || {
        let mut link = Link::new(console(&TALK, "TEST", ""), console(&TALK, "TEST", ""));
        assert!(link.add(console(&TALK, "TEST", "")) && link.add(console(&TALK, "TEST", "")));
        assert!(!link.add(console(&TALK, "TEST", "")));
        link
    };
    let all = |l: &Link| l.consoles().iter().map(heard).collect::<Vec<_>>();
    let mut link = new();
    let held = [button::A, button::B, button::L, button::R];
    for (c, held) in link.consoles_mut().iter_mut().zip(held) {
        c.set_buttons(held);
    }
    (0..10).for_each(|_| link.run_frame());
    assert_eq!(all(&link), [held.map(|b| 0x3FF & !b); 4]);

    let mut other = new();
    other.load_state(&link.save_state()).unwrap();
    for l in [&mut link, &mut other] {
        l.consoles_mut()[3].set_buttons(button::UP);
        (0..10).for_each(|_| l.run_frame());
    }
    assert_eq!(heard(&link.consoles()[0])[3], 0x3FF & !button::UP);
    assert!(link.save_state() == other.save_state());

    // The second goes: those after it move up.
    let mut link = link.remove(1).unwrap_or_else(|_| panic!("three are left"));
    (0..10).for_each(|_| link.run_frame());
    let left = [button::A, button::L, button::UP].map(|b| 0x3FF & !b);
    assert_eq!(all(&link), [[left[0], left[1], left[2], 0xFFFF]; 3]);
    assert!(link.load_state(&other.save_state()).is_err());
    let link = link.remove(2).unwrap_or_else(|_| panic!("two are left"));
    assert!(link.remove(1).is_err());
}

/// Consoles without a cartridge get their program from the one that has one:
/// by the protocol of the console's BIOS, and by its call.
#[test]
fn sent_over_the_cable() {
    let program = include_bytes!("send.bin");
    for (kind, others, told) in [(1, 1, 0x0103), (0, 1, 0x0102), (1, 3, 0x0103), (1, 2, 0x0103)] {
        let mut rom = vec![0; 0x2000];
        rom[..4].copy_from_slice(&0xEA00_002Eu32.to_le_bytes());
        rom[0xB2] = 0x96;
        rom[0xC0..][..program.len()].copy_from_slice(program);
        let end = 0xC0 + program.len();
        rom[end - 4] = kind;
        rom[end - 8] = (2 << others) - 2;
        let new = || {
            let mut link = Link::new(System::new(&rom, None).unwrap(), System::empty(None).unwrap());
            for _ in 1..others {
                assert!(link.add(System::empty(None).unwrap()));
            }
            link
        };
        let mut link = new();
        assert!(!link.consoles()[1].has_battery());
        let word = |l: &Link, k: usize, at: u32| {
            u32::from_le_bytes([0, 1, 2, 3].map(|i| l.consoles()[k].debug_read(0x0200_0000 + at + i)))
        };
        // In the middle of it, another takes over.
        let mut frames = 0;
        while word(&link, 1, 0xD8) == 0 {
            link.run_frame();
            frames += 1;
            assert!(frames < 300, "nothing came ({kind}, {others})");
        }
        let mut other = new();
        other.load_state(&link.save_state()).unwrap();
        (0..60).for_each(|_| other.run_frame());
        assert_eq!(word(&other, 0, 0), 0x100, "{kind}, {others}");
        for k in 1..=others {
            // (Which one it is, in the byte above.)
            let who = (k as u32 - 1) << 8;
            assert_eq!(word(&other, k, 0), told + who, "{kind}, {others}");
            assert_eq!(word(&other, k, 0x10), 0x5A00_0010);
            assert_eq!(word(&other, k, 0x8D4), 0x8D4 * 0x0001_0101);
        }
    }
}

/// A copy in the middle of a call: the BIOS still reads itself.
#[test]
fn copies_in_calls() {
    let mut s = console(&COPIES, "TEST", "");
    let read = |s: &System, at: u32| u32::from_le_bytes([0, 1, 2, 3].map(|i| s.debug_read(at + i)));
    let mut before = 0;
    for _ in 0..10 {
        (0..30).for_each(|_| s.run_frame());
        let calls = read(&s, 0x0200_0000);
        assert!(calls > before + 1000, "{before} calls, then {calls}");
        assert_eq!(read(&s, 0x0200_0004), 0);
        before = calls;
    }
}

/// No interrupt comes once its handler is cleared.
#[test]
fn cleared() {
    let mut s = console(&CLEARED, "TEST", "");
    (0..10).for_each(|_| s.run_frame());
    assert_eq!(s.debug_read(0x0200_0000), 7);
}

#[test]
fn cheats() {
    let mut s = console(&LOOP, "TEST", "");
    s.set_codes(codes::parse("32000010 0012\n72000010 0012 82000020 1234\n72000010 0013 82000030 1234").unwrap());
    // (A condition sees what the codes before it wrote.)
    s.run_frame();
    let read = |s: &System, at| [s.debug_read(at), s.debug_read(at + 1)];
    assert_eq!(read(&s, 0x0200_0010), [0x12, 0]);
    assert_eq!(read(&s, 0x0200_0020), [0x34, 0x12]);
    assert_eq!(read(&s, 0x0200_0030), [0, 0]);
    s.set_codes(codes::parse("42000040 0001 00030003 0004 03007000:AABBCCDD E2000020 0001").unwrap());
    s.run_frame();
    assert_eq!(
        [0x40, 0x44, 0x48, 0x4C].map(|i| s.debug_read(0x0200_0000 + i)),
        [1, 4, 7, 0]
    );
    assert_eq!(read(&s, 0x0300_7000), [0xDD, 0xCC]);
    assert_eq!(read(&s, 0x0200_0020), [0x35, 0x12]);
    let state = s.save_state();
    s.set_codes(Vec::new());
    assert!(s.save_state() == state);
}
