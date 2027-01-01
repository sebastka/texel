//! Runs games without a screen: what each says of itself, how long it took,
//! and its last pictures, as PNGs in a folder.
//!
//!     cargo run --release -p texel-gba --example survey -- SECONDS OUT ROM...
//!
//! ROMs may be zipped. Start, A and others are pressed now and then, to get
//! past the title. Half-way, the game is also continued from a save state in
//! another console, which must do the same. The checksum is the whole
//! console's at the end, to compare two builds. `SURVEY_PICTURES`: seconds
//! after which a picture is kept as well, as "5,20".

use std::io::Read;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use texel_gba::{HEIGHT, System, WIDTH, button};

fn buttons(frame: u32) -> u16 {
    // (Nothing at first: some show their menus only after their films.)
    match frame % 360 {
        120..126 | 300..306 => button::START,
        160..166 | 200..206 | 260..266 => button::A,
        230..250 => button::RIGHT,
        330..334 => button::DOWN,
        _ => 0,
    }
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    if !data.starts_with(b"PK") {
        return Ok(data);
    }
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(data)).map_err(|e| e.to_string())?;
    let mut rom = Vec::new();
    zip.by_index(0)
        .map_err(|e| e.to_string())?
        .read_to_end(&mut rom)
        .map_err(|e| e.to_string())?;
    Ok(rom)
}

fn save(s: &System, file: &Path) -> Result<(), String> {
    let file = std::fs::File::create(file).map_err(|e| e.to_string())?;
    let mut e = png::Encoder::new(file, WIDTH as u32, HEIGHT as u32);
    e.set_color(png::ColorType::Rgba);
    e.write_header()
        .and_then(|mut w| w.write_image_data(&s.frame()))
        .map_err(|e| e.to_string())
}

/// Whether a console given `s`'s state goes on as `s` does, for two seconds
/// (`s` itself stays where it is).
fn state_holds(s: &System, rom: &[u8], frame: u32) -> Result<bool, String> {
    let state = s.save_state();
    let mut ends = [0; 2];
    for (n, end) in ends.iter_mut().enumerate() {
        let mut other = System::new(rom, None).map_err(|e| e.to_string())?;
        // (The second has run something else before.)
        (0..n * 90).for_each(|_| other.run_frame());
        other.load_state(&state).map_err(|e| e.to_string())?;
        for f in frame..frame + 120 {
            other.set_buttons(buttons(f));
            other.run_frame();
        }
        *end = other.state_checksum();
    }
    Ok(ends[0] == ends[1])
}

fn run(path: &Path, seconds: u32, out: &Path, pictures: &[u32]) -> Result<String, String> {
    let rom = read(path)?;
    let mut s = System::new(&rom, None).map_err(|e| e.to_string())?;
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let header = s.header().clone();
    let mut start = Instant::now();
    let mut holds = true;
    let (mut loud, mut changes, mut shown) = (0i16, 0, false);
    let mut last = Vec::new();
    let (mut changed, mut slowest) = (0, 0.0f64);
    for f in 0..seconds * 60 {
        if f == seconds * 30 && std::env::var_os("SURVEY_SPEED").is_none() {
            let before = Instant::now();
            holds = state_holds(&s, &rom, f)?;
            start += before.elapsed();
        }
        s.set_buttons(buttons(f));
        let before = Instant::now();
        s.run_frame();
        slowest = slowest.max(before.elapsed().as_secs_f64());
        loud = s.take_audio().iter().fold(loud, |l, v| l.max(v.saturating_abs()));
        if f % 30 == 0 {
            let now = s.raw_frame().to_vec();
            if now != last {
                changes += 1;
                changed = f;
            }
            shown |= now.iter().any(|v| *v != now[0]);
            last = now;
        }
        if f % 60 == 59 && pictures.contains(&(f / 60 + 1)) {
            save(&s, &out.join(format!("{name}.{}.png", f / 60 + 1)))?;
        }
    }
    let took = start.elapsed().as_secs_f64();
    save(&s, &out.join(format!("{name}.png")))?;
    let flag = match (shown, changes) {
        _ if !holds => "STATE",
        (false, _) => "BLANK",
        (_, ..3) => "STILL",
        _ if changed < seconds * 30 => "STUCK",
        _ if loud == 0 => "SILENT",
        _ => "ok",
    };
    Ok(format!(
        "{flag}\t{}\t{:?}\t{}\t{:.2} ms\t{:.1} ms\tpc {:08X}\t{:08x}\t{}",
        header.code,
        header.save,
        s.battery().len(),
        took * 1000.0 / f64::from(seconds * 60),
        slowest * 1000.0,
        s.debug_registers()[15],
        s.state_checksum(),
        header.title
    ))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [seconds, out, roms @ ..] = args.as_slice() else {
        eprintln!("survey SECONDS OUT ROM...");
        return;
    };
    let seconds = seconds.parse().unwrap_or(30);
    let pictures: Vec<u32> = std::env::var("SURVEY_PICTURES")
        .map(|p| p.split(',').filter_map(|s| s.parse().ok()).collect())
        .unwrap_or_default();
    let next = AtomicUsize::new(0);
    let print = Mutex::new(());
    let threads = std::env::var("THREADS").ok().and_then(|t| t.parse().ok()).unwrap_or(12);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(rom) = roms.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let path = Path::new(rom);
                    let text = run(path, seconds, Path::new(out), &pictures).unwrap_or_else(|e| format!("ERROR\t{e}"));
                    let _held = print.lock();
                    println!("{text}\t{}", path.file_name().unwrap_or_default().to_string_lossy());
                }
            });
        }
    });
}
