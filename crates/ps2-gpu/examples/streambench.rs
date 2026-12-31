//! Times what the website's GS worker does, natively: the GIF's stream of
//! each frame followed by a GS that records, its draws prepared for the GPU.
//!
//! ```sh
//! cargo run --release -p texel-ps2-gpu --example streambench -- BIOS STATE DISC FILE [FRAMES] [ROUNDS]
//! ```
//!
//! The streams are kept in FILE, for the runs after. Prints the primitives
//! by kind, how long they take, and a hash of GS memory after them: the same
//! for two versions that draw the same. `RECORD=1`: strips as triangles.

use std::time::{Duration, Instant};

use texel_ps2::Ps2;
use texel_ps2::gs::{Command, Gs, Rendering};
use texel_ps2_gpu::GpuGs;

/// As the GS worker's (`texel-web-ps2`).
const DRAWS_AT_ONCE: usize = 1024;
const PIECES_AT_ONCE: u32 = 4;

/// Parts, each after its length.
fn put(out: &mut Vec<u8>, part: &[u8]) {
    out.extend_from_slice(&(part.len() as u32).to_le_bytes());
    out.extend_from_slice(part);
}

fn record(bios: &str, state: &str, disc: &str, frames: usize) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut ps2 = Box::new(Ps2::new(&std::fs::read(bios)?));
    let layout = texel_disc::Layout::single_file(disc, std::fs::metadata(disc)?.len()).ok_or("not a disc image")?;
    let medium = texel_disc::Disc::new(layout, Box::new(FileImage(std::fs::File::open(disc)?)) as _);
    ps2.insert_disc(medium, true)?;
    ps2.load_state(&std::fs::read(state)?)?;
    ps2.ee.waits.on = true;
    ps2.iop_waits.on = true;
    let mut out = Vec::new();
    put(&mut out, &Ps2::gs_state(&ps2.bus.gif, &ps2.bus.gs));
    let words = ps2.bus.gs.mem.words.iter().chain(ps2.bus.gs.clut());
    put(&mut out, &words.flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>());
    ps2.bus.gs.rendering = Rendering::Off;
    ps2.bus.gif.set_forward(true);
    let mut stream = Vec::new();
    for _ in 0..frames {
        ps2.run(ps2.bus.frame_cycles());
        stream.clear();
        ps2.settle();
        ps2.bus.gif.forward_to(&mut stream);
        put(&mut out, &stream);
    }
    Ok(out)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [bios, state, disc, file, rest @ ..] = &a[..] else {
        return Err("usage: streambench BIOS STATE DISC FILE [FRAMES] [ROUNDS]".into());
    };
    let number = |k: usize, or: usize| rest.get(k).map_or(Ok(or), |s| s.parse());
    let (frames, rounds) = (number(0, 60)?, number(1, 5)?);
    if !std::path::Path::new(file).exists() {
        std::fs::write(file, record(bios, state, disc, frames)?)?;
    }
    let bytes = std::fs::read(file)?;
    let mut parts = Vec::new();
    let mut left = &bytes[..];
    while let Some((n, rest)) = left.split_first_chunk::<4>() {
        let (part, rest) = rest.split_at(u32::from_le_bytes(*n) as usize);
        parts.push(part);
        left = rest;
    }
    let [state, memory, streams @ ..] = &parts[..] else {
        return Err("not a file of streams".into());
    };
    let words: Vec<u32> = (memory.as_chunks::<4>().0.iter())
        .map(|b| u32::from_le_bytes(*b))
        .collect();
    let (vram, clut) = words.split_at(words.len() - 256);
    let mut gpu = GpuGs::new_blocking()?;
    let mut kinds = [0u64; 8];
    let mut best = [Duration::MAX; 3];
    for round in 0..=rounds {
        let (mut gif, mut gs) = Ps2::read_gs_state(state)?;
        if std::env::var_os("RECORD").is_some() {
            gs.rendering = Rendering::Record;
        }
        gs.set_clut(clut);
        gpu.restore(vram, clut);
        gpu.wait();
        let began = Instant::now();
        let (mut feeding, mut finishing) = (Duration::ZERO, Duration::ZERO);
        for stream in streams {
            let start = Instant::now();
            let (mut fed, mut other) = (0, Duration::ZERO);
            let mut after = |gs: &mut Gs| {
                if gs.pending() >= DRAWS_AT_ONCE {
                    if round == 0 {
                        count(gs.commands(), &mut kinds);
                    }
                    gpu.feed(gs.recorded());
                    gs.clear_commands();
                    fed += 1;
                    if fed == PIECES_AT_ONCE {
                        fed = 0;
                        let start = Instant::now();
                        gpu.finish();
                        other += start.elapsed();
                    }
                }
            };
            let mut none = |_, _| Err("VU1's data, from nowhere".to_owned());
            texel_ps2::vu1q::replay_forwarded(stream, &mut gif, &mut gs, &mut none, &mut after)?;
            gpu.feed(gs.recorded());
            gs.clear_commands();
            feeding += start.elapsed() - other;
            let start = Instant::now();
            gpu.finish();
            finishing += other + start.elapsed();
        }
        gpu.wait();
        // (The first round warms up.)
        if round > 0 {
            best = [
                best[0].min(feeding),
                best[1].min(finishing),
                best[2].min(began.elapsed()),
            ];
        }
    }
    let n = streams.len();
    let hash = (gpu.read_vram().iter()).fold(0xCBF2_9CE4_8422_2325u64, |h, w| {
        (h ^ u64::from(*w)).wrapping_mul(0x0100_0000_01B3)
    });
    let ms = best.map(|d| 1e3 * d.as_secs_f64() / n as f64);
    println!(
        "{n} frames: prepared in {:.2} ms, handed over in {:.2} ms, all done with the card in {:.2} ms a frame, {} batches, {} primitives, memory {hash:016x}",
        ms[0],
        ms[1],
        ms[2],
        gpu.batches / (n * (rounds + 1)) as u64,
        gpu.primitives / (n * (rounds + 1)) as u64,
    );
    println!("a frame by kind (last: not draws): {:?}", kinds.map(|k| k / n as u64));
    Ok(())
}

fn count(commands: &[Command], kinds: &mut [u64; 8]) {
    for c in commands {
        match c {
            Command::Draw { kind, .. } => kinds[*kind as usize] += 1,
            Command::Strip { count, .. } => kinds[4] += u64::from(*count),
            _ => kinds[7] += 1,
        }
    }
}

struct FileImage(std::fs::File);

impl texel_disc::FileReader for FileImage {
    fn read_at(&mut self, _file: usize, offset: u64, buf: &mut [u8]) -> Result<(), texel_disc::ReadError> {
        use std::os::unix::fs::FileExt;
        self.0
            .read_exact_at(buf, offset)
            .map_err(|e| texel_disc::ReadError::Io(e.to_string()))
    }
}
