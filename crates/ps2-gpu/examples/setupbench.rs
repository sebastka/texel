//! Temporary: times the GPU renderer's primitive setup on recorded frames.
//! setupbench BIOS STATE DISC [FRAMES]

use texel_ps2::Ps2;
use texel_ps2::bus::FRAME_CYCLES;
use texel_ps2::gs::{Command, Rendering};
use texel_ps2_gpu::GpuGs;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let bios = std::fs::read(&a[0])?;
    let frames: usize = a.get(3).map_or(Ok(100), |s| s.parse())?;
    let mut ps2 = Ps2::new(&bios);
    ps2.bus.gs.rendering = Rendering::Record;
    let size = std::fs::metadata(&a[2])?.len();
    let layout = texel_disc::Layout::single_file(&a[2], size).ok_or("not a disc image")?;
    let medium = texel_disc::Disc::new(layout, Box::new(FileImage(std::fs::File::open(&a[2])?)) as _);
    ps2.insert_disc(medium, true)?;
    ps2.load_state(&std::fs::read(&a[1])?)?;
    let mut gpu = GpuGs::new_blocking()?;
    gpu.restore(&ps2.bus.gs.mem.words, ps2.bus.gs.clut());
    let mut recorded = Vec::new();
    for _ in 0..frames {
        ps2.run(FRAME_CYCLES);
        recorded.push(ps2.bus.gs.take_commands());
    }
    let draws: usize = recorded
        .iter()
        .flat_map(|r| &r.commands)
        .filter(|c| matches!(c, Command::Draw { .. }))
        .count();
    println!("{frames} frames, {draws} draws ({} a frame)", draws / frames);
    for _ in 0..3 {
        // Encoding for the GS worker (Recording::encode), each frame.
        let t = std::time::Instant::now();
        let mut bytes = Vec::new();
        let mut total = 0;
        for r in &recorded {
            bytes.clear();
            texel_ps2::gs::Recording::encode(&r.commands, &r.sets, &mut bytes);
            total += bytes.len();
        }
        let s = t.elapsed().as_secs_f64();
        println!(
            "encode: {:.1} ns a draw, {:.2} ms and {:.1} MB a frame",
            s * 1e9 / draws as f64,
            s * 1e3 / frames as f64,
            total as f64 / 1e6 / frames as f64
        );
        let t = std::time::Instant::now();
        let mut kept = 0u64;
        let mut changes = 0;
        for r in &recorded {
            let mut ctx: Option<(u32, texel_ps2_gpu::prims::Context)> = None;
            for c in &r.commands {
                if let Command::Draw { kind, regs, vertices } = c {
                    if ctx.as_ref().is_none_or(|(i, _)| i != regs) {
                        ctx = Some((*regs, texel_ps2_gpu::prims::Context::new(r.regs(*regs), 0)));
                        changes += 1;
                    }
                    let mut words = [0u32; texel_ps2_gpu::prims::BODY_WORDS];
                    if let Some((_, cx)) = &ctx
                        && texel_ps2_gpu::prims::setup(*kind, cx, vertices, &mut words).is_some()
                    {
                        kept += u64::from(words[0]);
                    }
                }
            }
        }
        println!("  {changes} register changes");
        let s = t.elapsed().as_secs_f64();
        println!("setup: {:.1} ns a draw ({kept})", s * 1e9 / draws as f64);
        let t = std::time::Instant::now();
        for f in &recorded {
            gpu.submit(&f.commands, &f.sets);
        }
        let s = t.elapsed().as_secs_f64();
        println!(
            "submit: {:.1} ns a draw, {:.2} ms a frame",
            s * 1e9 / draws as f64,
            s * 1e3 / frames as f64
        );
        gpu.read_vram();
        // The card's time: each frame submitted, then waited for.
        let mut waits = 0.0;
        for f in &recorded {
            gpu.submit(&f.commands, &f.sets);
            let t = std::time::Instant::now();
            gpu.wait();
            waits += t.elapsed().as_secs_f64();
        }
        println!("card: {:.2} ms a frame", waits * 1e3 / frames as f64);
    }
    let vram = gpu.read_vram();
    println!(
        "memory {:016x}",
        vram.iter().fold(0xcbf29ce484222325u64, |h, &w| (h ^ u64::from(w))
            .wrapping_mul(0x100000001b3))
    );
    Ok(())
}

struct FileImage(std::fs::File);

impl texel_disc::FileReader for FileImage {
    fn read_at(&mut self, _file: usize, offset: u64, buf: &mut [u8]) -> Result<(), texel_disc::ReadError> {
        use std::io::{Read, Seek, SeekFrom};
        self.0
            .seek(SeekFrom::Start(offset))
            .and_then(|_| self.0.read_exact(buf))
            .map_err(|e| texel_disc::ReadError::Io(e.to_string()))
    }
}
