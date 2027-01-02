//! Public test ROMs (`roms/roms.zip`, made by `roms/update.py`): each ends
//! with its results on the screen, of which `results.txt` has a checksum, and
//! whether it is as on the console, which its author took a picture of.
//!
//! When one changes, its picture tells more: `TEXEL_N64_PICTURES` is a folder
//! for them, and a new `results.txt`.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use texel_n64::{Options, Picture, System};

/// By line: the checksum, "ok" or "differs", the ROM's name.
const RESULTS: &str = include_str!("roms/results.txt");

/// The slowest are done by then.
const FRAMES: u32 = 75;

fn roms() -> Vec<(String, Vec<u8>)> {
    let data = include_bytes!("roms/roms.zip");
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
    (0..zip.len())
        .filter_map(|i| {
            let mut file = zip.by_index(i).unwrap();
            let name = file.name().unwrap().into_owned();
            let mut data = Vec::new();
            file.read_to_end(&mut data).unwrap();
            name.to_uppercase().ends_with(".N64").then_some((name, data))
        })
        .collect()
}

/// Runs one without its start-up code, which would copy the program to where
/// the header says, and go there.
fn run(rom: &[u8]) -> Picture {
    const LOADED: usize = 1 << 20;
    let mut rom = rom.to_vec();
    rom.resize(rom.len().max(0x1000 + LOADED), 0);
    let mut s = System::new(&rom, Options::default()).unwrap();
    let word = |at: usize| u32::from_be_bytes([rom[at], rom[at + 1], rom[at + 2], rom[at + 3]]);
    let entry = word(8);
    for k in (0..LOADED).step_by(4) {
        s.bus.ram.write32((entry as usize & 0x1FFF_FFFF) + k, word(0x1000 + k));
    }
    s.cpu.jump(i64::from(entry as i32) as u64);
    for _ in 0..FRAMES {
        s.run_frame();
        s.take_audio();
    }
    s.picture().clone()
}

/// FNV-1a.
fn checksum(p: &Picture) -> u64 {
    let size = [
        p.width as u8,
        (p.width >> 8) as u8,
        p.height as u8,
        (p.height >> 8) as u8,
    ];
    let all = size.iter().chain(&p.pixels);
    all.fold(0xCBF2_9CE4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01B3)
    })
}

fn save(file: &Path, p: &Picture) {
    let mut e = png::Encoder::new(std::fs::File::create(file).unwrap(), p.width as u32, p.height as u32);
    e.set_color(png::ColorType::Rgba);
    e.write_header().unwrap().write_image_data(&p.pixels).unwrap();
}

#[test]
fn public_test_roms() {
    let roms = roms();
    assert!(roms.len() > 100);
    let pictures = std::env::var("TEXEL_N64_PICTURES").ok();
    let (next, done) = (AtomicUsize::new(0), Mutex::new(BTreeMap::new()));
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(2, usize::from) {
            s.spawn(|| {
                while let Some((name, rom)) = roms.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let picture = run(rom);
                    if let Some(dir) = &pictures {
                        save(
                            &Path::new(dir).join(format!("{}.png", name.replace('/', "_"))),
                            &picture,
                        );
                    }
                    done.lock().unwrap().insert(name, checksum(&picture));
                }
            });
        }
    });
    let done = done.into_inner().unwrap();
    let known: BTreeMap<&str, (&str, &str)> = RESULTS
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once(' '))
        .filter_map(|(sum, rest)| rest.split_once(' ').map(|(how, name)| (name, (sum, how))))
        .collect();
    if let Some(dir) = &pictures {
        let line = |(name, sum): (&&String, &u64)| {
            let how = known.get(name.as_str()).map_or("?", |k| k.1);
            format!("{sum:016x} {how} {name}\n")
        };
        std::fs::write(
            Path::new(dir).join("results.txt"),
            done.iter().map(line).collect::<String>(),
        )
        .unwrap();
    }
    let changed: Vec<&&String> = done
        .iter()
        .filter(|(name, sum)| known.get(name.as_str()).is_none_or(|k| k.0 != format!("{sum:016x}")))
        .map(|(name, _)| name)
        .collect();
    assert!(changed.is_empty(), "other pictures than before: {changed:#?}");
    assert_eq!(known.len(), done.len(), "results.txt has ROMs that are gone");
}
