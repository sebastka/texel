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
    let draws: usize = recorded.iter().flatten().filter(|c| matches!(c, Command::Draw { .. })).count();
    println!("{frames} frames, {draws} draws ({} a frame)", draws / frames);
    for _ in 0..3 {
        let t = std::time::Instant::now();
        let mut kept = 0u64;
        for c in recorded.iter().flatten() {
            if let Command::Draw { kind, regs, vertices } = c
                && let Some(p) = texel_ps2_gpu::prims::setup(*kind, regs, vertices, 0)
            {
                kept += u64::from(p.words[1]);
            }
        }
        let s = t.elapsed().as_secs_f64();
        println!("setup: {:.1} ns a draw ({kept})", s * 1e9 / draws as f64);
        let t = std::time::Instant::now();
        for f in &recorded {
            gpu.submit(f);
        }
        let s = t.elapsed().as_secs_f64();
        println!("submit: {:.1} ns a draw, {:.2} ms a frame", s * 1e9 / draws as f64, s * 1e3 / frames as f64);
    }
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
