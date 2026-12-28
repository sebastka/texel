//! Runs a game twice, in step: drawing at a higher resolution in software,
//! and recording for the GPU renderer; compares the displayed pictures
//! every second (they must be the same), and writes both when they differ.
//!
//! ```sh
//! cargo run --release -p texel-ps1-gpu --example compare-ps1 -- BIOS DISC.cue [FRAMES] [SCALE] [OUT_DIR]
//! ```
//!
//! `GPU_ONLY=1` runs only the recording console, to measure it; `PRESS`
//! as the PlayStation's headless example (frame:button, held 6 frames).
//! `PRECISE=1` and `WIDESCREEN=1` turn the enhancements on for the GPU
//! (which then draws otherwise: its pictures are written every second,
//! with how many triangles were precise, not compared). `SHOTS=1` writes
//! the GPU's pictures every second in any case (with `GPU_ONLY`).
//! `SOFT=1` replays the recording in software (`gpu_record::Replay`), as a
//! browser's drawing worker does, rather than on the GPU. `DEFERRED=1`
//! defers the native resolution's drawing to a native-only replay, which
//! passes the GPU what it needs (`Replay::for_gpu`), as a browser's
//! drawing worker does with WebGPU.
//! `ROOM=1`: as a netplay room draws: no deferral, the recording passed
//! through that native-only replay, which shows 24-bit pictures.
//! `ROLLBACK=n` (with `ROOM`): every 12 frames, `n` frames run without
//! their input, then again with it, as a room with rollback corrects them
//! (`HELD=1`: only the last four drawn scaled); the wrong ones are not
//! compared. `OPENED=n`: the room opened at frame `n`, the game deferred
//! until then. `RELOAD=n`: the state saved and loaded every `n` frames, as
//! a guest gets the host's. `MASH=1`:
//! buttons pressed at random. `EVERY=n`: compared every `n` frames (60), from
//! frame `FROM` on.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use texel_disc::{Disc, FileReader, ReadError, parse_cue};
use texel_ps1::System;
use texel_ps1_gpu::GpuRenderer;

struct Files(Vec<File>);

impl FileReader for Files {
    fn read_at(&mut self, file: usize, offset: u64, buf: &mut [u8]) -> Result<(), ReadError> {
        let f = self
            .0
            .get_mut(file)
            .ok_or_else(|| ReadError::Io("no such file".into()))?;
        f.seek(SeekFrom::Start(offset))
            .map_err(|e| ReadError::Io(e.to_string()))?;
        f.read_exact(buf).map_err(|e| ReadError::Io(e.to_string()))
    }
}

fn open_disc(path: &Path) -> Result<texel_ps1::DiscImage, Box<dyn std::error::Error>> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let text = std::fs::read_to_string(path)?;
    let layout = parse_cue(&text, |name| std::fs::metadata(dir.join(name)).ok().map(|m| m.len()))?;
    let files = layout
        .files
        .iter()
        .map(|f| File::open(dir.join(f)))
        .collect::<Result<_, _>>()?;
    Ok(Disc::new(layout, Box::new(Files(files)) as Box<dyn FileReader>))
}

fn write_ppm(path: &Path, rgba: &[u8], w: usize, h: usize) -> std::io::Result<()> {
    let mut f = File::create(path)?;
    write!(f, "P6\n{w} {h}\n255\n")?;
    let rgb: Vec<u8> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    f.write_all(&rgb)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let usage = "usage: compare BIOS DISC.cue [FRAMES] [SCALE] [OUT_DIR]";
    let bios = std::fs::read(args.get(1).ok_or(usage)?)?;
    let disc = PathBuf::from(args.get(2).ok_or(usage)?);
    let frames: u32 = args.get(3).map_or(Ok(1200), |f| f.parse())?;
    let scale: usize = args.get(4).map_or(Ok(2), |f| f.parse())?;
    let out = PathBuf::from(args.get(5).map_or(".", String::as_str));
    let gpu_only = std::env::var("GPU_ONLY").is_ok();
    let presses: Vec<(u32, u16)> = std::env::var("PRESS")
        .unwrap_or_default()
        .split(',')
        .filter_map(|p| {
            let (frame, name) = p.split_once(':')?;
            let b = match name {
                "cross" => texel_ps1::button::CROSS,
                "circle" => texel_ps1::button::CIRCLE,
                "start" => texel_ps1::button::START,
                "up" => texel_ps1::button::UP,
                "down" => texel_ps1::button::DOWN,
                "left" => texel_ps1::button::LEFT,
                "right" => texel_ps1::button::RIGHT,
                _ => return None,
            };
            Some((frame.parse().ok()?, b))
        })
        .collect();
    let soft = std::env::var("SOFT").is_ok();
    let deferred = std::env::var("DEFERRED").is_ok();
    if soft && deferred {
        return Err("DEFERRED is for the GPU (not with SOFT)".into());
    }
    let room = std::env::var("ROOM").is_ok();
    let number = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<u32>().ok());
    let late = number("ROLLBACK").unwrap_or(0);
    let hold = std::env::var("HELD").is_ok();
    let every = number("EVERY").unwrap_or(60).max(1);
    let mash = std::env::var("MASH").is_ok();
    let compared_from = number("FROM").unwrap_or(0);
    let mut rewinds: Vec<texel_ps1::Rewind> = (0..=late).map(|_| Default::default()).collect();
    let native = std::rc::Rc::new(std::cell::RefCell::new(texel_ps1::gpu_record::Replay::for_gpu()));
    let mut gpu = if soft { None } else { Some(GpuRenderer::new_blocking()?) };
    let mut replay = texel_ps1::gpu_record::Replay::new();
    let mut replayed = Vec::new();
    if let Some(g) = &gpu {
        println!("GPU: {}", g.adapter);
    }
    let mut recorded = System::new(&bios)?;
    recorded.insert_disc(Some(open_disc(&disc)?));
    recorded.set_resolution_scale(scale);
    recorded.set_gpu_recording(true);
    let enhanced = std::env::var("PRECISE").is_ok() || std::env::var("WIDESCREEN").is_ok();
    recorded.set_precise_geometry(std::env::var("PRECISE").is_ok());
    recorded.set_widescreen(std::env::var("WIDESCREEN").is_ok());
    let (mut precise, mut rounded) = (0u64, 0u64);
    let opened = number("OPENED");
    let reload = number("RELOAD");
    if deferred || opened.is_some() {
        let r = native.clone();
        recorded.set_gpu_deferred(Some(Box::new(move |commands, vram: &mut [u16]| {
            let mut r = r.borrow_mut();
            r.apply(&commands);
            vram.copy_from_slice(r.native());
        })));
    }
    let mut software = if gpu_only || enhanced {
        None
    } else {
        let mut s = System::new(&bios)?;
        s.insert_disc(Some(open_disc(&disc)?));
        s.set_resolution_scale(scale);
        Some(s)
    };
    let started = std::time::Instant::now();
    let mut differing = 0;
    for n in 1..=frames {
        let input = |n: u32| {
            let pressed = presses
                .iter()
                .filter(|(f, _)| (*f..*f + 6).contains(&n))
                .fold(0, |a, (_, b)| a | b);
            if !mash {
                return pressed;
            }
            // A button at a time, held 7 frames, some of them none.
            use texel_ps1::button::*;
            let any = [CROSS, UP, LEFT, RIGHT, DOWN, SQUARE, CROSS, CIRCLE, START, 0, 0, 0];
            pressed | any[((n / 7).wrapping_mul(2_654_435_761) >> 16) as usize % any.len()]
        };
        let held = input(n);
        if late == 0 {
            recorded.set_buttons(0, held);
            recorded.run_frame();
        } else {
            let ring = late + 1;
            let wrong = |n: u32| n % 12 >= 12 - late;
            if n % 12 == 0 {
                let from = n - late;
                recorded.load_rewind(&rewinds[(from % ring) as usize])?;
                for f in from..n {
                    if !hold || f + 4 >= n {
                        recorded.redraw_gpu_held();
                    }
                    recorded.set_buttons(0, input(f));
                    recorded.run_frame();
                }
                recorded.set_gpu_held(false);
            }
            recorded.save_rewind(&mut rewinds[(n % ring) as usize]);
            recorded.set_buttons(0, if wrong(n) { 0 } else { held });
            recorded.run_frame();
        }
        if opened == Some(n) {
            recorded.set_gpu_deferred(None);
        }
        if reload.is_some_and(|k| n % k == 0) {
            recorded.sync_vram();
            let state = recorded.save_state();
            recorded.load_state(&state)?;
        }
        let commands = if deferred || room {
            let mut r = native.borrow_mut();
            r.apply(&recorded.take_gpu_commands_for_replay());
            r.take_forwarded()
        } else if soft {
            recorded.take_gpu_commands_for_replay()
        } else {
            recorded.take_gpu_commands()
        };
        for c in &commands {
            match c {
                texel_ps1::gpu_record::Command::Precise { .. } => precise += 1,
                texel_ps1::gpu_record::Command::Triangle { .. } => rounded += 1,
                _ => {}
            }
        }
        match gpu.as_mut() {
            Some(g) => g.submit(&commands),
            None => replay.apply(&commands),
        }
        if let Some(s) = software.as_mut() {
            s.set_buttons(0, held);
            s.run_frame();
        }
        if n % 1000 == 0 {
            eprintln!("at frame {n}");
        }
        if n < compared_from || (n % every != 0 && n != frames) || (late > 0 && n % 12 >= 12 - late) {
            continue;
        }
        let picture = match gpu.as_ref() {
            // Deferred, the recorder's native VRAM falls behind.
            Some(g) if deferred || room => g.display(recorded.gpu_display(), native.borrow().native()),
            Some(g) => g.display(recorded.gpu_display(), recorded.vram()),
            None => {
                let (w, h) = replay.render_display(recorded.gpu_display(), &mut replayed);
                (w > 0 && h > 0).then(|| (w, h, replayed.clone()))
            }
        };
        let Some(s) = software.as_mut() else {
            if (enhanced || std::env::var("SHOTS").is_ok())
                && let Some((w, h, g)) = &picture
            {
                write_ppm(&out.join(format!("gpu-{n:05}.ppm")), g, *w, *h)?;
                println!("frame {n}: triangles {precise} precise, {rounded} rounded");
            }
            let fps = f64::from(n) / started.elapsed().as_secs_f64();
            let (batches, primitives) = gpu.as_ref().map_or((0, 0), |g| (g.batches, g.primitives));
            println!("frame {n}: {fps:.0} fps, {batches} batches, {primitives} primitives");
            continue;
        };
        let (rgba, w, h) = s.frame();
        if std::env::var("SHOTS").is_ok() && n % 600 < every {
            write_ppm(&out.join(format!("at-{n:05}.ppm")), rgba, w, h)?;
        }
        match picture {
            Some((gw, gh, g)) if (gw, gh) == (w, h) => {
                let diff = g
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(rgba.as_chunks::<4>().0)
                    .filter(|(a, b)| a != b)
                    .count();
                if diff == 0 {
                    if every == 60 {
                        println!("frame {n}: {w}x{h}, same");
                    }
                } else {
                    differing += 1;
                    println!("frame {n}: {w}x{h}, {diff} pixels differ");
                    write_ppm(&out.join(format!("gpu-{n:05}.ppm")), &g, gw, gh)?;
                    write_ppm(&out.join(format!("sw-{n:05}.ppm")), rgba, w, h)?;
                }
            }
            Some((gw, gh, _)) => {
                differing += 1;
                println!("frame {n}: sizes differ: GPU {gw}x{gh}, software {w}x{h}");
            }
            None => println!("frame {n}: no picture on the GPU (software {w}x{h})"),
        }
    }
    println!(
        "{frames} frames in {:.1} s; {differing} differing",
        started.elapsed().as_secs_f64()
    );
    if differing > 0 {
        std::process::exit(1);
    }
    Ok(())
}
