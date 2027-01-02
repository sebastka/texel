//! Runs games without a screen: what each says of itself, how long it took,
//! and its last picture with something on it, as a PNG in a folder.
//!
//!     cargo run --release -p texel-snes --example survey -- SECONDS OUT ROM...
//!
//! Start, A, B and right are pressed now and then, to get past the title.
//! Half-way, the game is also continued from a save state in another
//! console, which must do the same as this one. The checksum is the whole
//! console's at the end, to compare two builds. `SURVEY_SHOTS=12,20`: also
//! its pictures after that many seconds. `SURVEY_CHIPS`: a folder
//! with the programs some cartridges' chips need. `SURVEY_RESET=12,30`: off
//! and on again after that many seconds. `SURVEY_KEYS=60-70:start,90-95:b`:
//! only these buttons, in these frames. `SURVEY_PLUG=mouse,tap`: on each port; also
//! `scope`, `justifier`. `SURVEY_SECOND=1`: the second
//! controller is held too.

use std::io::Read as _;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use texel_snes::{Device, Gun, Header, Mouse, Region, System, button};

/// In which frames which buttons.
type Key = (std::ops::Range<u32>, u16);

/// `60-70:start,90-95:b`, read once.
fn keys() -> Option<&'static [Key]> {
    static KEYS: std::sync::OnceLock<Option<Vec<Key>>> = std::sync::OnceLock::new();
    let read = || {
        let text = std::env::var("SURVEY_KEYS").ok()?;
        text.split(',')
            .map(|one| {
                let (when, name) = one.split_once(':')?;
                let (from, to) = when.split_once('-')?;
                let bit = match name {
                    "start" => button::START,
                    "select" => button::SELECT,
                    "a" => button::A,
                    "b" => button::B,
                    "x" => button::X,
                    "y" => button::Y,
                    "l" => button::L,
                    "r" => button::R,
                    "up" => button::UP,
                    "down" => button::DOWN,
                    "left" => button::LEFT,
                    "right" => button::RIGHT,
                    _ => return None,
                };
                Some((from.parse().ok()?..to.parse().ok()?, bit))
            })
            .collect()
    };
    KEYS.get_or_init(read).as_deref()
}

fn buttons(frame: u32) -> u16 {
    if let Some(keys) = keys() {
        return keys
            .iter()
            .filter(|(when, _)| when.contains(&frame))
            .fold(0, |all, (_, b)| all | b);
    }
    match frame % 300 {
        120..126 => button::START,
        160..166 => button::A,
        200..206 => button::B,
        230..290 => button::RIGHT | if frame % 20 < 10 { button::A } else { 0 },
        _ => 0,
    }
}

fn save(s: &System, file: &Path) -> Result<(), String> {
    write(s.size(), &s.frame(), file)
}

fn write((width, height): (usize, usize), frame: &[u8], file: &Path) -> Result<(), String> {
    let file = std::fs::File::create(file).map_err(|e| e.to_string())?;
    let mut e = png::Encoder::new(file, width as u32, height as u32);
    e.set_color(png::ColorType::Rgba);
    e.write_header()
        .and_then(|mut w| w.write_image_data(frame))
        .map_err(|e| e.to_string())
}

/// A ROM, or the first file in a zip.
fn read(path: &Path) -> Result<Vec<u8>, String> {
    let file = std::fs::read(path).map_err(|e| e.to_string())?;
    if !file.starts_with(b"PK") {
        return Ok(file);
    }
    let mut all = zip::ZipArchive::new(std::io::Cursor::new(file)).map_err(|e| e.to_string())?;
    let mut rom = Vec::new();
    let mut inside = all.by_index(0).map_err(|e| e.to_string())?;
    inside.read_to_end(&mut rom).map_err(|e| e.to_string())?;
    Ok(rom)
}

/// A chip's program, by its name, in the folder `SURVEY_CHIPS`.
fn chip(name: &str) -> Option<Vec<u8>> {
    let folder = std::env::var("SURVEY_CHIPS").ok()?;
    let all = std::fs::read_dir(folder).ok()?.flatten();
    let name = format!("{name} (");
    let file = all
        .into_iter()
        .find(|e| e.file_name().to_string_lossy().starts_with(&name))?;
    std::fs::read(file.path()).ok()
}

fn run(path: &Path, seconds: u32, out: &Path) -> Result<String, String> {
    let rom = read(path)?;
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let header = Header::read(&rom).map_err(|e| e.to_string())?;
    let program = header.extra.program().and_then(chip);
    let region = Some(Region::from_name(&name).unwrap_or(header.region));
    let mut s = System::new(&rom, region, program.as_deref()).map_err(|e| e.to_string())?;
    let shots: Vec<u32> = std::env::var("SURVEY_SHOTS")
        .unwrap_or_default()
        .split(',')
        .filter_map(|n| n.parse().ok())
        .collect();
    let resets: Vec<u32> = std::env::var("SURVEY_RESET")
        .unwrap_or_default()
        .split(',')
        .filter_map(|n| n.parse().ok())
        .collect();
    let second = std::env::var("SURVEY_SECOND").is_ok();
    // (On each port: what games ask of it is told.)
    let plugged = std::env::var("SURVEY_PLUG").unwrap_or_default();
    for (port, name) in plugged.split(',').enumerate() {
        match name {
            "mouse" => s.plug(port, Device::Mouse),
            "tap" => s.plug(port, Device::Multitap),
            "scope" => s.plug(port, Device::SuperScope),
            "justifier" => s.plug(port, Device::Justifier),
            _ => {}
        }
    }
    let mut start = Instant::now();
    let mut holds = true;
    let mut other: Option<(System, u32)> = None;
    let (mut loud, mut changes, mut shown) = (0i16, 0, false);
    let mut last = Vec::new();
    let mut changed = 0;
    let (mut picture, mut pictured) = (None, 0);

    for f in 0..seconds * 60 {
        if f == seconds * 30 {
            let before = Instant::now();
            // (It has run something else before.)
            let mut o = System::new(&rom, region, program.as_deref()).map_err(|e| e.to_string())?;
            (0..90).for_each(|_| o.run_frame());
            o.load_state(&s.save_state()).map_err(|e| e.to_string())?;
            other = Some((o, f + 120));
            start += before.elapsed();
        }
        if f % 60 == 0 && resets.contains(&(f / 60)) {
            s.reset();
        }
        let hands = |s: &mut System| {
            let held = buttons(f);
            s.set_buttons(0, held);
            s.set_buttons(1, if second { held } else { 0 });
            if plugged.is_empty() {
                return;
            }
            let clicks = [held & button::A != 0, held & button::B != 0];
            let mouse = Mouse {
                right: (f / 64 % 9) as i16 - 4,
                down: (f / 99 % 7) as i16 - 3,
                buttons: clicks,
            };
            (0..2).for_each(|port| s.move_mouse(port, mouse));
            let gun = Gun {
                at: Some(((f / 3 % 256) as u8, (f / 7 % 224) as u8)),
                buttons: [clicks[0], clicks[1], false, held & button::START != 0],
            };
            s.set_gun(0, gun);
        };
        hands(&mut s);
        s.run_frame();
        loud = s.take_audio().iter().fold(loud, |l, v| l.max(v.saturating_abs()));
        if let Some((o, end)) = &mut other {
            let before = Instant::now();
            hands(o);
            o.run_frame();
            o.take_audio();
            if f + 1 == *end {
                holds = o.state_checksum() == s.state_checksum();
                other = None;
            }
            start += before.elapsed();
        }
        if f % 30 == 0 {
            let now = s.frame();
            if now != last {
                changes += 1;
                changed = f;
            }
            if now.chunks(4).any(|v| *v != now[..4]) {
                shown = true;
                picture = Some((s.size(), now.clone()));
                pictured = f;
            }
            last = now;
        }
        if f % 60 == 59 && shots.contains(&(f / 60 + 1)) {
            save(&s, &out.join(format!("{name}.{}.png", f / 60 + 1)))?;
        }
    }
    let took = start.elapsed().as_secs_f64();
    let (size, frame) = picture.unwrap_or_else(|| (s.size(), s.frame()));
    write(size, &frame, &out.join(format!("{name}.png")))?;
    let flag = match (shown, changes, s.is_locked()) {
        (_, _, true) => "LOCKED",
        _ if !holds => "STATE",
        (false, ..) => "BLANK",
        (_, ..3, _) => "STILL",
        _ if pictured + 720 < seconds * 60 => "DARK",
        _ if changed < seconds * 30 => "STUCK",
        _ if loud == 0 => "SILENT",
        _ => "ok",
    };
    Ok(format!(
        "{flag}\t{}\t{:?} {:?}\t{:?}\t{:.2} ms\tpc {:06X} {:04X}\t{:08x}\t{}",
        ["mouse1 ", "mouse2 ", "tap "]
            .into_iter()
            .zip(s.debug_asked())
            .filter_map(|(name, asked)| asked.then_some(name))
            .collect::<String>(),
        header.layout,
        header.extra,
        s.region(),
        1000.0 * took / f64::from(seconds * 60),
        s.debug_pc().0,
        s.debug_pc().1,
        s.state_checksum(),
        header.title,
    ))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [seconds, out, roms @ ..] = args.as_slice() else {
        eprintln!("survey SECONDS OUT ROM...");
        return;
    };
    let seconds = seconds.parse().unwrap_or(30);
    // (A file with a path a line, for more than a command can hold.)
    let listed: Vec<String> = match roms {
        [one] if one.ends_with(".txt") => std::fs::read_to_string(one)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect(),
        _ => roms.to_vec(),
    };
    let next = AtomicUsize::new(0);
    let print = Mutex::new(());
    let threads = std::env::var("THREADS").ok().and_then(|t| t.parse().ok()).unwrap_or(12);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(rom) = listed.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let path = Path::new(rom);
                    let text = std::panic::catch_unwind(|| run(path, seconds, Path::new(out)))
                        .unwrap_or_else(|_| Err("PANIC".to_owned()))
                        .unwrap_or_else(|e| format!("ERROR\t{e}"));
                    let _held = print.lock();
                    println!("{text}\t{}", path.file_name().unwrap_or_default().to_string_lossy());
                }
            });
        }
    });
}
