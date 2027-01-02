//! Runs a Nintendo 64 game without a screen: `run-n64 ROM [--frames N] [--shots EVERY]
//! [--out DIR] [--random SEED] [--small]
//! [--interpret] [--away] [--states FILE] [--every N]`; the last two write the
//! state's checksum every N (10) frames, to compare runs. `--away`: drawn on a
//! thread of its own; `--gpu`: by the graphics card.
//! `--transfer ROM SAVE`: a Game Boy's cartridge with that save, in a Transfer
//! Pak; `--code CODE`, applied from the start; `--press FRAME:BUTTONS,…` (in
//! hexadecimal), for 6 frames each; `--peek ADDRESS`: what is there at the end.
//! `--reload N`: goes on from its own state every N frames,
//! having played `--stray K` others.
use std::path::{Path, PathBuf};
use std::time::Instant;
#[global_allocator]
static HEAP: texel_native_jit::window::Heap = texel_native_jit::window::Heap;

use texel_n64::{Held, Options, Picture, System, button};

fn read(path: &Path) -> Vec<u8> {
    let data = std::fs::read(path).expect("read");
    if data.starts_with(b"PK") {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(data)).expect("zip");
        let mut out = Vec::new();
        std::io::copy(&mut zip.by_index(0).expect("file"), &mut out).expect("unzip");
        return out;
    }
    data
}

fn save(path: &Path, p: &Picture) {
    let file = std::fs::File::create(path).expect("create");
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), p.width as u32, p.height as u32);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.write_header()
        .and_then(|mut w| w.write_image_data(&p.pixels))
        .expect("png");
}

/// Says at the end what the card did.
struct Counted(texel_n64_gpu::GpuDrawer);

impl texel_n64::away::Draws for Counted {
    fn draws(&mut self, message: &[u32]) -> Option<(Vec<u32>, Option<Picture>)> {
        self.0.draws(message)
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        let [batches, drawings, software, waits] = self.0.counts;
        println!("  card: {batches} batches, {drawings} drawings ({software} in software), {waits} waits");
        println!("  {} {:?}", self.0.adapter(), self.0.refused());
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut rom, mut frames, mut shots, mut out, mut seed, mut small) =
        (None, 600u32, 0u32, PathBuf::from("."), 0u32, false);
    let (mut reload, mut stray) = (0, 0);
    let (mut transfer, mut codes, mut presses, mut peek) = (None, Vec::new(), Vec::new(), None);
    let (mut compile, mut states, mut away, mut gpu, mut every) = (true, None, false, false, 10);
    while let Some(a) = args.next() {
        let mut next = || args.next().expect("value");
        match a.as_str() {
            "--frames" => frames = next().parse().expect("number"),
            "--shots" => shots = next().parse().expect("number"),
            "--out" => out = next().into(),
            "--random" => seed = next().parse().expect("number"),
            "--small" => small = true,
            "--away" => away = true,
            "--gpu" => gpu = true,
            "--stray" => stray = next().parse().expect("number"),
            "--reload" => reload = next().parse().expect("number"),
            "--every" => every = next().parse().expect("number"),
            "--transfer" => transfer = Some((PathBuf::from(next()), PathBuf::from(next()))),
            "--code" => codes.extend(texel_n64::codes::parse(&next()).expect("a code")),
            "--press" => {
                for p in next().split(',') {
                    let (frame, buttons) = p.split_once(':').expect("FRAME:BUTTONS");
                    let buttons = u16::from_str_radix(buttons, 16).expect("hexadecimal");
                    presses.push((frame.parse::<u32>().expect("number"), buttons));
                }
            }
            "--peek" => peek = Some(usize::from_str_radix(&next(), 16).expect("hexadecimal")),
            "--interpret" => compile = false,
            "--states" => states = Some(std::fs::File::create(next()).expect("create")),
            _ => rom = Some(PathBuf::from(a)),
        }
    }
    let path = rom.expect("a ROM");
    let name = path.file_stem().expect("name").to_string_lossy().into_owned();
    let mut system = Box::new(System::new(&read(&path), Options { small }).expect("a ROM"));
    if compile {
        texel_native_jit::attach_n64(&mut system).expect("a compiler");
    }
    if away {
        let thread = texel_n64::away::thread::Thread::start(texel_n64::away::Drawer::default).expect("a thread");
        system.draw_away(Some(Box::new(thread)));
    }
    if gpu {
        let card = || Counted(texel_n64_gpu::GpuDrawer::new_blocking().expect("a graphics card"));
        let thread = texel_n64::away::thread::Thread::start(card).expect("a thread");
        system.draw_away(Some(Box::new(thread)));
    }
    if let Some((rom, save)) = transfer {
        system.plug_game_boy(0, &read(&rom)).expect("a cartridge");
        let cart = &mut system.game_boy_mut(0).expect("plugged").cart;
        cart.set_battery(&read(&save), 0).expect("a save");
    }
    system.set_codes(codes);
    let h = system.header();
    println!("{name}: {} {} {:?} {:?} {:?}", h.title, h.code, h.region, h.cic, h.kept);
    let mut r = seed;
    let started = Instant::now();
    let mut held = Held::default();
    let mut sound = 0u64;
    for frame in 1..=frames {
        if seed != 0 && frame % 8 == 0 {
            r = r.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let all = [
                button::A,
                button::START,
                button::B,
                button::A,
                button::Z,
                0,
                0,
                button::C_DOWN,
            ];
            let buttons = if frame % 16 == 0 {
                all[(r >> 24 & 7) as usize]
            } else {
                0
            };
            let stick = [(r >> 8) as i8 / 2, (r >> 16) as i8 / 2];
            let stick = if frame / 240 % 2 == 0 { [0, 0] } else { stick };
            held = Held { buttons, stick };
            system.set_held(0, held);
        }
        if !presses.is_empty() {
            let now = presses.iter().filter(|(f, _)| (*f..*f + 6).contains(&frame));
            held.buttons = now.fold(0, |all, (_, b)| all | b);
            system.set_held(0, held);
        }
        if reload != 0 && frame % reload == 0 {
            // (As who joins a room: another console goes on from its state.)
            let state = system.save_state();
            // (Or as in a room that guessed wrong, and goes back.)
            for k in 0..stray {
                let buttons = [button::START, 0, button::A, button::Z][(k % 4) as usize];
                let stick = [(frame as i8).wrapping_mul(7) / 2, (k * 30) as i8];
                system.set_held(0, Held { buttons, stick });
                system.set_held(1, Held { buttons, stick });
                system.run_frame();
            }
            if stray != 0 {
                system.set_held(0, held);
                system.set_held(1, Held::default());
            }
            system.load_state(&state).expect("a state");
        }
        system.run_frame();
        sound += system
            .take_audio()
            .iter()
            .map(|v| u64::from(v.unsigned_abs()))
            .sum::<u64>();
        if let Some(f) = &mut states
            && frame % every == 0
        {
            use std::hash::{DefaultHasher, Hash, Hasher};
            use std::io::Write;
            let mut h = DefaultHasher::new();
            system.save_state().hash(&mut h);
            writeln!(f, "{frame} {:016x} {} {:x}", h.finish(), system.cpu.now, system.cpu.pc).expect("write");
        }
        if shots != 0 && frame % shots == 0 || frame == frames {
            save(&out.join(format!("{name}-{frame:05}.png")), system.picture());
        }
    }
    let t = started.elapsed().as_secs_f64();
    let p = system.picture();
    println!(
        "  {frames} frames in {t:.2} s ({:.0}/s), {}x{}, pc {:x}, sound {}",
        f64::from(frames) / t,
        p.width,
        p.height,
        system.cpu.pc,
        sound / u64::from(frames)
    );
    if let Some(at) = peek {
        println!("  {at:x}: {:08x}", system.bus.ram.read32(at & !3));
    }
    if let Some(away) = &system.bus.away {
        println!("  pages asked for: {}", away.asked);
    }
    if let Some(jit) = &system.jit {
        println!("  {:?}", jit.stats);
    }
    if let Some(jit) = &system.bus.sp_jit {
        println!("  RSP: {:?}", jit.stats);
    }
}
