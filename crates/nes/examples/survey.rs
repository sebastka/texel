//! Runs games without a screen: what each says of itself, how long it took,
//! and its last picture, as a PNG in a folder.
//!
//!     cargo run --release -p texel-nes --example survey -- SECONDS OUT ROM...
//!
//! Start, A, B and right are pressed now and then, to get past the title.
//! Half-way, the game is also continued from a save state in another
//! console, which must do the same as this one. The checksum is the whole
//! console's at the end, to compare two builds. `SURVEY_SHOTS=12,20`: also
//! its pictures after that many seconds. `SURVEY_SECOND=1`: the second
//! controller is held too, as the contests' cartridges want.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use texel_nes::{HEIGHT, Header, System, WIDTH, button};

fn buttons(frame: u32) -> u8 {
    match frame % 300 {
        120..126 => button::START,
        160..166 => button::A,
        200..206 => button::B,
        230..290 => button::RIGHT | if frame % 20 < 10 { button::A } else { 0 },
        _ => 0,
    }
}

fn save(s: &System, file: &Path) -> Result<(), String> {
    let file = std::fs::File::create(file).map_err(|e| e.to_string())?;
    let mut e = png::Encoder::new(file, WIDTH as u32, HEIGHT as u32);
    e.set_color(png::ColorType::Rgba);
    e.write_header()
        .and_then(|mut w| w.write_image_data(&s.frame()))
        .map_err(|e| e.to_string())
}

fn run(path: &Path, seconds: u32, out: &Path) -> Result<String, String> {
    let rom = std::fs::read(path).map_err(|e| e.to_string())?;
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let header = Header::read(&rom).map_err(|e| e.to_string())?;
    let region = Some(System::region_for(&header, &name));
    let mut s = System::new(&rom, region).map_err(|e| e.to_string())?;
    // (One comes with texts there, without which it shows nothing.)
    let save_file = std::fs::read(path.with_extension("sav")).unwrap_or_default();
    if !save_file.is_empty() {
        s.set_battery(&save_file).map_err(|e| e.to_string())?;
    }
    let shots: Vec<u32> = std::env::var("SURVEY_SHOTS")
        .unwrap_or_default()
        .split(',')
        .filter_map(|n| n.parse().ok())
        .collect();
    let second = std::env::var("SURVEY_SECOND").is_ok();
    let mut start = Instant::now();
    let mut holds = true;
    let mut other: Option<(System, u32)> = None;
    let (mut loud, mut changes, mut shown) = (0i16, 0, false);
    let mut last = Vec::new();
    let mut changed = 0;

    for f in 0..seconds * 60 {
        if f == seconds * 30 {
            let before = Instant::now();
            // (It has run something else before.)
            let mut o = System::new(&rom, region).map_err(|e| e.to_string())?;
            (0..90).for_each(|_| o.run_frame());
            o.load_state(&s.save_state()).map_err(|e| e.to_string())?;
            other = Some((o, f + 120));
            start += before.elapsed();
        }
        s.set_buttons(0, buttons(f));
        s.set_buttons(1, if second { buttons(f) } else { 0 });
        s.run_frame();
        loud = s.take_audio().iter().fold(loud, |l, v| l.max(v.saturating_abs()));
        if let Some((o, end)) = &mut other {
            let before = Instant::now();
            o.set_buttons(0, buttons(f));
            o.set_buttons(1, if second { buttons(f) } else { 0 });
            o.run_frame();
            o.take_audio();
            if f + 1 == *end {
                holds = o.state_checksum() == s.state_checksum();
                other = None;
            }
            start += before.elapsed();
        }
        if f % 30 == 0 {
            let now = s.raw_frame().to_vec();
            if now != last {
                changes += 1;
                changed = f;
            }
            shown |= now.iter().any(|v| *v != now[0]);
            last = now;
        }
        if f % 60 == 59 && shots.contains(&(f / 60 + 1)) {
            save(&s, &out.join(format!("{name}.{}.png", f / 60 + 1)))?;
        }
    }
    let took = start.elapsed().as_secs_f64();
    save(&s, &out.join(format!("{name}.png")))?;
    let flag = match (shown, changes, s.is_locked()) {
        (_, _, true) => "LOCKED",
        _ if !holds => "STATE",
        (false, ..) => "BLANK",
        (_, ..3, _) => "STILL",
        _ if changed < seconds * 30 => "STUCK",
        _ if loud == 0 => "SILENT",
        _ => "ok",
    };
    Ok(format!(
        "{flag}\t{}.{}\t{:?}\t{:.2} ms\tpc {:04X}\t{:08x}",
        header.mapper,
        header.submapper,
        s.region(),
        1000.0 * took / f64::from(seconds * 60),
        s.debug_pc(),
        s.state_checksum(),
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
