//! Runs games without a screen: what each says of itself, how long it took,
//! and its last picture, as a PNG in a folder.
//!
//!     cargo run --release -p texel-gb --example survey -- SECONDS OUT ROM...
//!
//! Start, A and B are pressed now and then, to get past the title. Half-way, the
//! game is also continued from a save state in another console, which must do
//! the same. The checksum is the whole console's at the end, to compare two
//! builds. With `SURVEY_COLOR=1`, all games run in a Game Boy Color; with
//! `SURVEY_SUPER=1`, in a Super Game Boy.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use texel_gb::{Header, Model, System, button};

fn buttons(frame: u32) -> u8 {
    match frame % 240 {
        120..126 => button::START,
        160..166 => button::A,
        200..206 => button::B,
        _ => 0,
    }
}

/// Whether a console given `s`'s state goes on as `s` does, for two seconds
/// (`s` itself stays where it is).
fn state_holds(s: &System, rom: &[u8], frame: u32) -> Result<bool, String> {
    let state = s.save_state();
    let mut ends = [0; 2];
    for (n, end) in ends.iter_mut().enumerate() {
        let mut other = System::new(rom, s.model(), None).map_err(|e| e.to_string())?;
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

fn run(path: &Path, seconds: u32, out: &Path) -> Result<String, String> {
    let rom = std::fs::read(path).map_err(|e| e.to_string())?;
    let header = Header::read(&rom).map_err(|e| e.to_string())?;
    let asked = |name: &str| std::env::var_os(name).is_some();
    let model = if asked("SURVEY_COLOR") {
        Model::Cgb
    } else if asked("SURVEY_SUPER") {
        Model::Sgb
    } else {
        System::model_for(&header)
    };
    let mut s = System::new(&rom, model, None).map_err(|e| e.to_string())?;
    let mut start = Instant::now();
    let mut holds = true;
    let (mut loud, mut changes, mut shown) = (0i16, 0, false);
    let mut last = Vec::new();
    let mut changed = 0;
    for f in 0..seconds * 60 {
        if f == seconds * 30 {
            let before = Instant::now();
            holds = state_holds(&s, &rom, f)?;
            start += before.elapsed();
        }
        s.set_buttons(buttons(f));
        s.run_frame();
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
    }
    let took = start.elapsed().as_secs_f64();
    let frame = s.frame();
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let file = std::fs::File::create(out.join(format!("{name}.png"))).map_err(|e| e.to_string())?;
    let (width, height) = s.size();
    let mut e = png::Encoder::new(file, width as u32, height as u32);
    e.set_color(png::ColorType::Rgba);
    e.write_header()
        .and_then(|mut w| w.write_image_data(&frame))
        .map_err(|e| e.to_string())?;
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
        "{flag}\t{:?}\t{:.1}x\tpc {:04X}\t{:08x}\t{}",
        header.chip,
        f64::from(seconds) / took,
        s.debug_pc(),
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
    let next = AtomicUsize::new(0);
    let print = Mutex::new(());
    let threads = std::env::var("THREADS").ok().and_then(|t| t.parse().ok()).unwrap_or(12);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(rom) = roms.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let path = Path::new(rom);
                    let text = run(path, seconds, Path::new(out)).unwrap_or_else(|e| format!("ERROR\t{e}"));
                    let _held = print.lock();
                    println!("{text}\t{}", path.file_name().unwrap_or_default().to_string_lossy());
                }
            });
        }
    });
}
