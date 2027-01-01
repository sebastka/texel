//! Public test ROMs, from <https://github.com/c-sp/game-boy-test-roms>:
//! those of `roms/roms.zip` (made by `roms/update.py`), and more when
//! `TEXEL_GB_TESTS` is the folder of the whole collection, unpacked
//! (Blargg's and the MBC3 tester, which have no licence to be kept here).

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use texel_gb::{CLOCK, Chip, FRAME, HEIGHT, Header, Model, System, WIDTH, button};

/// Those that fail, as `failing.txt` beside this file has them: one that
/// passes, or another that fails, fails the test.
const FAILING: &str = include_str!("failing.txt");
const VERSION: &str = include_str!("roms/version.txt");

/// By path in the collection.
type Files = BTreeMap<String, Vec<u8>>;

struct Test {
    name: String,
    rom: String,
    model: Model,
    /// The picture at the end; otherwise the registers tell.
    picture: Option<String>,
    /// Seconds, or until LD B,B.
    seconds: Option<u32>,
    press: Vec<u8>,
}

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

/// The unpacked collection's files, but the suites that are not run.
fn unpacked(root: &Path, dir: &Path, out: &mut Files) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let path = e.path();
        let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        if !SUITES.contains(&name.split('/').next().unwrap()) {
            continue;
        }
        if path.is_dir() {
            unpacked(root, &path, out);
        } else {
            out.insert(name, std::fs::read(&path).unwrap());
        }
    }
}

const SUITES: [&str; 10] = [
    "age-test-roms",
    "blargg",
    "cgb-acid-hell",
    "cgb-acid2",
    "dmg-acid2",
    "mbc3-tester",
    "mealybug-tearoom-tests",
    "mooneye-test-suite",
    "rtc3test",
    "same-suite",
];

fn seconds(name: &str) -> Option<u32> {
    Some(match name {
        "cgb_sound" | "dmg_sound" => 40,
        "cpu_instrs" => 56,
        "halt_bug" | "interrupt_time" => 3,
        "instr_timing" => 2,
        "mem_timing" => 5,
        "oam_bug" => 22,
        "mbc3-tester" => 2,
        _ => return None,
    })
}

fn tests(files: &Files) -> Vec<Test> {
    let mut out = Vec::new();
    for rom in files.keys() {
        let Some(short) = rom.strip_suffix(".gb").or(rom.strip_suffix(".gbc")) else {
            continue;
        };
        let stem = short.rsplit('/').next().unwrap();
        // (Tools, one console's own, and two without a result to compare.)
        if ["/utils/", "/madness/", "win_without_bg", "/mbc/mbc3_rtc"]
            .iter()
            .any(|n| short.contains(n))
        {
            continue;
        }
        // (The parts of Blargg's come without pictures of their own.)
        let blargg = short.starts_with("blargg/");
        let mut pictures = 0;
        for (model, tags) in [
            (
                Model::Dmg,
                &["-dmg", "-dmg-cgb", "_dmg_blob", "-dmgC", "-dmgC-cgbBCE", "-dmgC-cgbBC"][..],
            ),
            (
                Model::Cgb,
                &[
                    "-cgb",
                    "-dmg-cgb",
                    "_cgb_c",
                    "",
                    "-cgbBCE",
                    "-ncmBCE",
                    "-dmgC-cgbBCE",
                    "-ncmBC",
                ][..],
            ),
        ] {
            let parts: &[(&str, &[u8])] = if stem == "rtc3test" {
                &[
                    ("-basic-tests", &[button::A]),
                    ("-range-tests", &[button::DOWN, button::A]),
                    ("-sub-second-writes", &[button::DOWN, button::DOWN, button::A]),
                ]
            } else {
                &[("", &[])]
            };
            for (part, press) in parts {
                let picture = tags
                    .iter()
                    .map(|t| format!("{short}{part}{t}.png"))
                    .find(|p| files.contains_key(p));
                let Some(picture) = picture else { continue };
                pictures += 1;
                out.push(Test {
                    name: format!("{short}{part} {model:?}"),
                    rom: rom.clone(),
                    model,
                    picture: Some(picture),
                    seconds: if press.is_empty() { seconds(stem) } else { Some(30) },
                    press: press.to_vec(),
                });
            }
        }
        if blargg || pictures > 0 {
            continue;
        }
        // Which consoles it is for, from its name.
        let tag = stem.rsplit_once('-').map_or("", |t| t.1);
        let models: &[Model] = if short.starts_with("age-test-roms/") {
            match (stem.contains("dmgC"), stem.contains("cgb") || stem.contains("ncm")) {
                (true, true) => &[Model::Dmg, Model::Cgb],
                (true, false) => &[Model::Dmg],
                _ => &[Model::Cgb],
            }
        } else if short.contains("/sgb/") {
            &[Model::Sgb]
        } else if short.starts_with("same-suite/") || short.contains("/misc/") {
            &[Model::Cgb]
        } else {
            match tag {
                "dmg0" | "mgb" | "sgb2" | "A" | "cgb0" => continue,
                "sgb" | "S" => &[Model::Sgb],
                "GS" | "dmgABC" | "dmgABCmgb" => &[Model::Dmg],
                "C" | "cgb" | "cgbABCDE" => &[Model::Cgb],
                _ => &[Model::Dmg, Model::Cgb],
            }
        };
        if matches!(tag, "A" | "cgb0") {
            continue;
        }
        for &model in models {
            out.push(Test {
                name: format!("{short} {model:?}"),
                rom: rom.clone(),
                model,
                picture: None,
                seconds: None,
                press: Vec::new(),
            });
        }
    }
    out
}

fn picture(file: &[u8]) -> Vec<[u8; 3]> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(file));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().unwrap();
    let mut data = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut data).unwrap();
    assert_eq!((info.width as usize, info.height as usize), (WIDTH, HEIGHT));
    let n = info.color_type.samples();
    data[..info.buffer_size()]
        .chunks(n)
        .map(|p| if n < 3 { [p[0]; 3] } else { [p[0], p[1], p[2]] })
        .collect()
}

fn frame(s: &System) -> Vec<[u8; 3]> {
    s.frame()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| [p[0], p[1], p[2]])
        .collect()
}

/// Pictures side by side, in the folder `TEXEL_GB_PICTURES`.
fn save(t: &Test, pictures: &[&[[u8; 3]]]) {
    let Ok(dir) = std::env::var("TEXEL_GB_PICTURES") else {
        return;
    };
    let file = Path::new(&dir).join(format!("{}.png", t.name.replace(['/', ' '], "_")));
    let width = (pictures.len() * WIDTH) as u32;
    let mut e = png::Encoder::new(std::fs::File::create(file).unwrap(), width, HEIGHT as u32);
    e.set_color(png::ColorType::Rgb);
    let data: Vec<u8> = (0..HEIGHT)
        .flat_map(|y| {
            pictures
                .iter()
                .flat_map(move |p| p[y * WIDTH..(y + 1) * WIDTH].as_flattened())
        })
        .copied()
        .collect();
    e.write_header().unwrap().write_image_data(&data).unwrap();
}

fn run(t: &Test, files: &Files) -> Result<(), String> {
    let mut s = System::new(&files[&t.rom], t.model, None).map_err(|e| e.to_string())?;
    s.set_shades([texel_gb::GREYS; 3]);
    s.set_corrected(false);
    let limit = t.seconds.unwrap_or(20) * (CLOCK / FRAME);
    let mut frames = 0;
    let mut ended = false;
    while frames < limit {
        for (k, b) in t.press.iter().enumerate() {
            let at = 60 + 20 * k as u32;
            if frames == at {
                s.set_buttons(*b);
            } else if frames == at + 10 {
                s.set_buttons(0);
            }
        }
        if t.seconds.is_none() && s.debug_read(s.debug_pc()) == 0x40 {
            ended = true;
            if t.picture.is_none() {
                break;
            }
            // (The picture as it is then, once whole.)
            s.run_frame();
            s.run_frame();
            break;
        }
        frames += u32::from(s.run_step());
    }
    let Some(path) = &t.picture else {
        return if !ended {
            Err("never ends".to_owned())
        } else if s.debug_registers() == [3, 5, 8, 13, 21, 34] {
            Ok(())
        } else {
            for _ in 0..10 {
                s.run_frame();
            }
            save(t, &[&frame(&s)]);
            Err(format!("registers {:02X?}", s.debug_registers()))
        };
    };
    let (want, got) = (picture(&files[path]), frame(&s));
    let wrong = want.iter().zip(&got).filter(|(a, b)| a != b).count();
    if wrong == 0 {
        return Ok(());
    }
    save(t, &[&got, &want]);
    Err(format!("{wrong} pixels differ"))
}

#[test]
fn test_roms() {
    let mut files = packed();
    assert_eq!(
        String::from_utf8_lossy(&files["VERSION"]),
        VERSION.trim(),
        "roms.zip is not of version.txt's release: run roms/update.py"
    );
    if let Ok(root) = std::env::var("TEXEL_GB_TESTS") {
        unpacked(Path::new(&root), Path::new(&root), &mut files);
    }
    let only = std::env::var("TEXEL_GB_ONLY").unwrap_or_default();
    let all: Vec<Test> = tests(&files)
        .into_iter()
        .filter(|t| only.split(',').any(|o| t.name.contains(o)))
        .collect();
    assert!(!all.is_empty(), "no test ROMs of that name");
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get().min(16)) {
            scope.spawn(|| {
                while let Some(t) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(why) = run(t, &files) {
                        failed.lock().unwrap().push((t.name.clone(), why));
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
    for t in &all {
        if known.contains(&t.name.as_str()) && !failed.iter().any(|f| f.0 == t.name) {
            wrong += 1;
            println!("PASSES now, still in failing.txt: {}", t.name);
        }
    }
    assert_eq!(wrong, 0, "results other than failing.txt's");
}

/// The smallest cartridge: loops at 0x150.
fn small() -> Vec<u8> {
    let mut rom = vec![0; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0, 0xC3, 0x50, 0x01]);
    rom[0x150..0x152].copy_from_slice(&[0x18, 0xFE]);
    rom[0x147] = 0x10;
    rom[0x149] = 3;
    rom
}

#[test]
fn states_and_battery() {
    let rom = small();
    let mut s = System::new(&rom, Model::Dmg, None).unwrap();
    for _ in 0..60 {
        s.run_frame();
    }
    let samples = s.take_audio().len() / 2;
    assert!((43_500..44_800).contains(&samples), "{samples} samples in a second");
    let state = s.save_state();
    let sum = s.state_checksum();
    s.run_frame();
    assert_ne!(s.state_checksum(), sum);
    s.load_state(&state).unwrap();
    assert_eq!(s.state_checksum(), sum);
    assert!(s.load_state(&state[..100]).is_err());
    let mut other = System::new(&rom, Model::Cgb, None).unwrap();
    other.load_state(&state).unwrap();
    assert_eq!((other.model(), other.state_checksum()), (Model::Dmg, sum));
    let mut rom = rom;
    rom[0x200] = 1;
    let mut other = System::new(&rom, Model::Dmg, None).unwrap();
    assert_eq!(other.load_state(&state), Err(texel_gb::Error::StateMismatch));

    let kept = s.battery(1000);
    assert_eq!(kept.len(), 0x8000 + 48);
    // Three days, two hours and five seconds later.
    s.set_battery(&kept, 1000 + 3 * 86_400 + 7205).unwrap();
    let later = s.battery(0);
    let reg = |k: usize| later[0x8000 + 4 * k];
    assert_eq!((reg(0) % 60, reg(1), reg(2), reg(3)), (6, 0, 2, 3));
    assert!(s.set_battery(&kept[..100], 0).is_err());

    let sizes = |s: &System| -> Vec<usize> { (0..0x3_0000).filter(|&n| s.is_battery_size(n)).collect() };
    assert_eq!(sizes(&s), [0x8000, 0x8000 + 44, 0x8000 + 48]);
    let plain = |rom: &[u8]| System::new(rom, Model::Dmg, None).unwrap();
    let mut rom = small();
    (rom[0x147], rom[0x149]) = (0x03, 2);
    assert_eq!(sizes(&plain(&rom)), [0x2000, 0x4000, 0x8000, 0x1_0000, 0x2_0000]);
    // Without a battery.
    rom[0x147] = 0x02;
    assert_eq!(sizes(&plain(&rom)), [0; 0]);

    // The clock held, let go, moved.
    let second = |s: &mut System| s.battery(0)[0x8000];
    s.set_battery(&kept, 1000).unwrap();
    let run = |s: &mut System| (0..60).for_each(|_| s.run_frame());
    let at = second(&mut s);
    s.hold_clock(true);
    run(&mut s);
    assert_eq!(second(&mut s), at);
    s.hold_clock(false);
    run(&mut s);
    s.skip_clock(5);
    assert_eq!(second(&mut s), at + 6);
}

#[test]
fn headers() {
    let mut rom = small();
    let h = Header::read(&rom).unwrap();
    assert!(h.battery && h.clock && !h.cgb);
    // Headers that are not believed.
    let mut large = vec![0; 0x20000];
    large[..0x8000].copy_from_slice(&rom);
    large[0x147] = 0;
    assert_eq!(Header::read(&large).unwrap().chip, Chip::Mbc1);
    large[0x147] = 3;
    large[0x134..0x140].copy_from_slice(b"POKEMON2GOLD");
    assert_eq!(Header::read(&large).unwrap().chip, Chip::Mbc3);
    rom[0x147] = 0x22;
    assert_eq!(Header::read(&rom).unwrap().chip, Chip::Mbc7);
    rom[0x147] = 0x15;
    assert_eq!(Header::read(&rom), Err(texel_gb::Error::Chip("MBC4")));
    assert_eq!(Header::read(&rom[..100]), Err(texel_gb::Error::NotARom));
}

/// Speech by the volume alone, of a channel that is on and silent.
#[test]
fn volume_is_heard() {
    // NR52, NR51, then NR12 (the converter: on, or not); then the volume up
    // and down, some 500 times a second.
    let code = |converter: u8| -> Vec<u8> {
        let mut code = vec![
            0x3E, 0x80, 0xE0, 0x26, 0x3E, 0xFF, 0xE0, 0x25, 0x3E, converter, 0xE0, 0x12,
        ];
        // wait: DEC B; JR NZ, wait; XOR 0x77; LDH (NR50), A; JR wait
        code.extend([0xAF, 0x05, 0x20, 0xFD, 0xEE, 0x77, 0xE0, 0x24, 0x18, 0xF7]);
        code
    };
    let loudest = |converter: u8, state: bool| {
        let mut rom = small();
        let code = code(converter);
        rom[0x150..0x150 + code.len()].copy_from_slice(&code);
        let mut s = System::new(&rom, Model::Dmg, None).unwrap();
        (0..60).for_each(|_| s.run_frame());
        if state {
            // Older states, without the converters' charge, and without what
            // came after it (18 bytes here).
            let kept = s.save_state();
            s.load_state(&kept[..kept.len() - 18]).unwrap();
            s.load_state(&kept[..kept.len() - 18 - 4]).unwrap();
        }
        s.take_audio();
        (0..60).for_each(|_| s.run_frame());
        s.take_audio().iter().map(|v| v.unsigned_abs()).max().unwrap()
    };
    assert!(loudest(0xF0, false) > 1000, "{}", loudest(0xF0, false));
    assert_eq!(loudest(0xF0, true), loudest(0xF0, false));
    // (The boot leaves the others off.)
    assert_eq!(loudest(0x00, false), 0);
}

/// A byte each way through the cable, and two consoles that go on from a
/// state as they would have.
#[test]
fn linked() {
    use texel_gb::link::Link;
    let console = |byte: u8, control: u8, wait: u8| {
        let mut rom = small();
        // LD B, wait; (LD C, 0; DEC C; JR NZ) as often; the transfer; until
        // it is done; what came, to FF80.
        let code = [
            0x06, wait, 0x0E, 0x00, 0x0D, 0x20, 0xFD, 0x05, 0x20, 0xF8, 0x3E, byte, 0xE0, 0x01, 0x3E, control, 0xE0,
            0x02, 0xF0, 0x02, 0xCB, 0x7F, 0x20, 0xFA, 0xF0, 0x01, 0xE0, 0x80, 0x18, 0xFE,
        ];
        rom[0x150..0x150 + code.len()].copy_from_slice(&code);
        System::new(&rom, Model::Dmg, None).unwrap()
    };
    // (The one that gives the clock last.)
    let mut link = Link::new([console(0x42, 0x81, 40), console(0x99, 0x80, 1)]);
    link.run_frame();
    let kept = link.save_state();
    let ends = |l: &mut Link| {
        (0..20).for_each(|_| l.run_frame());
        l.consoles
            .each_ref()
            .map(|c| (c.debug_read(0xFF80), c.state_checksum()))
    };
    let first = ends(&mut link);
    assert_eq!(first.map(|e| e.0), [0x99, 0x42]);
    link.load_state(&kept).unwrap();
    assert_eq!(ends(&mut link), first);
    assert!(link.load_state(&kept[..100]).is_err());
}
