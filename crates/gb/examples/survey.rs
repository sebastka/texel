//! Runs games without a screen: what each says of itself, how long it took,
//! and its last picture, as a PNG in a folder.
//!
//!     cargo run --release -p texel-gb --example survey -- SECONDS OUT ROM...
//!
//! Start and A are pressed now and then, to get past the title.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use texel_gb::{HEIGHT, Header, System, WIDTH, button};

fn run(path: &Path, seconds: u32, out: &Path) -> Result<String, String> {
    let rom = std::fs::read(path).map_err(|e| e.to_string())?;
    let header = Header::read(&rom).map_err(|e| e.to_string())?;
    let mut s = System::new(&rom, System::model_for(&header), None).map_err(|e| e.to_string())?;
    let start = Instant::now();
    let (mut loud, mut changes, mut shown) = (0i16, 0, false);
    let mut last = Vec::new();
    for f in 0..seconds * 60 {
        s.set_buttons(match f % 240 {
            120..126 => button::START,
            180..186 => button::A,
            _ => 0,
        });
        s.run_frame();
        loud = s.take_audio().iter().fold(loud, |l, v| l.max(v.saturating_abs()));
        if f % 30 == 0 {
            let now = s.raw_frame().to_vec();
            changes += u32::from(now != last);
            shown |= now.iter().any(|v| *v != now[0]);
            last = now;
        }
    }
    let took = start.elapsed().as_secs_f64();
    let frame = s.frame();
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let file = std::fs::File::create(out.join(format!("{name}.png"))).map_err(|e| e.to_string())?;
    let mut e = png::Encoder::new(file, WIDTH as u32, HEIGHT as u32);
    e.set_color(png::ColorType::Rgba);
    e.write_header()
        .and_then(|mut w| w.write_image_data(&frame))
        .map_err(|e| e.to_string())?;
    let flag = match (shown, changes, s.is_locked()) {
        (_, _, true) => "LOCKED",
        (false, ..) => "BLANK",
        (_, ..3, _) => "STILL",
        _ if loud == 0 => "SILENT",
        _ => "ok",
    };
    Ok(format!(
        "{flag}\t{:?}\t{:.0}x\tpc {:04X}\t{}",
        header.chip,
        f64::from(seconds) / took,
        s.debug_pc(),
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
