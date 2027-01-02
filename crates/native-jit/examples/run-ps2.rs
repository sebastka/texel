//! Runs a PlayStation 2 game from a save state without drawing, its code
//! compiled (`INTERPRET=1`: not), and prints a hash of the machine every
//! second: two runs that print the same went the same way. `VU1THREAD=1`:
//! VU1 on a thread of its own.
//!
//! ```sh
//! cargo run --release -p texel-native-jit --example run-ps2 -- BIOS DISC STATE [SECONDS]
//! ```

use std::time::{Duration, Instant};

use texel_ps2::Ps2;

#[global_allocator]
static HEAP: texel_native_jit::window::Heap = texel_native_jit::window::Heap;

struct Image(std::fs::File);

impl texel_disc::FileReader for Image {
    fn read_at(&mut self, _file: usize, offset: u64, buf: &mut [u8]) -> Result<(), texel_disc::ReadError> {
        use std::os::unix::fs::FileExt;
        self.0
            .read_exact_at(buf, offset)
            .map_err(|e| texel_disc::ReadError::Io(e.to_string()))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [bios, disc, state, rest @ ..] = &args[..] else {
        return Err("usage: run-ps2 BIOS DISC STATE [SECONDS]".into());
    };
    let seconds: u32 = rest.first().map_or(Ok(5), |s| s.parse())?;
    let mut ps2 = Box::new(Ps2::new(&std::fs::read(bios)?));
    let layout = texel_disc::Layout::single_file(disc, std::fs::metadata(disc)?.len()).ok_or("not a disc image")?;
    ps2.insert_disc(
        texel_disc::Disc::new(layout, Box::new(Image(std::fs::File::open(disc)?)) as _),
        true,
    )?;
    ps2.load_state(&std::fs::read(state)?)?;
    // PICTURE=PATH: drawn in software, and each second's picture as PPM, to
    // PATH.<second>.ppm.
    let picture = std::env::var("PICTURE").ok();
    if picture.is_none() {
        ps2.bus.gs.rendering = texel_ps2::gs::Rendering::Off;
    }
    if std::env::var_os("INTERPRET").is_none() {
        texel_native_jit::attach_ps2(&mut ps2)?;
        if std::env::var_os("VU1THREAD").is_some() {
            texel_native_jit::thread_vu1(&mut ps2, None);
        }
    }
    // INTERPRETED=ee,iop,vu0,vu1: these are not compiled.
    for part in std::env::var("INTERPRETED").unwrap_or_default().split(',') {
        match part {
            "ee" => ps2.ee.jit = None,
            "iop" => ps2.iop_jit = None,
            "vu0" => ps2.bus.vu0.jit = None,
            "vu1" => ps2.bus.vu1.jit = None,
            _ => {}
        }
    }
    // EXACT=fpu,adds,divider: the console's exact arithmetic, whichever the
    // game.
    for part in std::env::var("EXACT").unwrap_or_default().split(',') {
        match part {
            "fpu" => ps2.ee.exact_fpu = true,
            "adds" => (ps2.bus.vu0.exact_adds, ps2.bus.vu1.exact_adds) = (true, true),
            "divider" => (ps2.bus.vu0.exact_divider, ps2.bus.vu1.exact_divider) = (true, true),
            _ => {}
        }
    }
    // WAITS=0: none skipped; WAITS=ee, WAITS=iop: that side's alone.
    let waits = std::env::var("WAITS").unwrap_or("ee,iop".into());
    ps2.ee.waits.on = waits.contains("ee");
    ps2.iop_waits.on = waits.contains("iop");
    // SHADOW=1: what each compiled run of VU0 does otherwise than the
    // interpreter, on a copy.
    if std::env::var_os("SHADOW").is_some() {
        ps2.bus.vu0.shadow = Some(Vec::new());
    }
    let before = [ps2.bus.vu0.steps, ps2.bus.vu1.steps];
    let (mut longest, mut total) = (Duration::ZERO, Duration::ZERO);
    for second in 1..=seconds {
        let mut spent = Duration::ZERO;
        for _ in 0..50 {
            let start = Instant::now();
            if let Some(jit) = &mut ps2.ee.jit {
                jit.take_ready();
            }
            ps2.run(ps2.bus.frame_cycles());
            if let Some(jit) = &mut ps2.ee.jit {
                jit.end_frame();
            }
            if let Some(jit) = &mut ps2.iop_jit {
                jit.end_frame();
            }
            spent += start.elapsed();
            longest = longest.max(start.elapsed());
        }
        total += spent;
        ps2.settle();
        // Only diagnostics: where the last access to a device came from.
        ps2.bus.iop.pc = 0;
        let hash = ps2.save_state().iter().fold(0xCBF2_9CE4_8422_2325_u64, |h, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3)
        });
        if let Some(path) = &picture {
            let mut rgba = Vec::new();
            let (w, h) = ps2.bus.gs.display(&mut rgba);
            let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
            out.extend(
                rgba.as_chunks::<4>()
                    .0
                    .iter()
                    .take(w * h)
                    .flat_map(|p| [p[0], p[1], p[2]]),
            );
            std::fs::write(format!("{path}.{second}.ppm"), out)?;
        }
        // DUMP=PATH: the machine as saved, each second, to PATH.<second>.
        if let Ok(path) = std::env::var("DUMP") {
            std::fs::write(format!("{path}.{second}"), ps2.save_state())?;
        }
        println!("{second:3} s  {hash:016x}  {:6.1} fps", 50.0 / spent.as_secs_f64());
    }
    eprintln!(
        "{:.1} fps, longest frame {longest:?}",
        f64::from(seconds * 50) / total.as_secs_f64()
    );
    for (what, _) in ps2.bus.vu0.shadow.iter().flatten() {
        eprintln!("VU0 {what}");
    }
    eprintln!("Waits {:?}", ps2.ee.waits.stats);
    eprintln!("VU1's queue {:?}", ps2.bus.vu1q.stats);
    if let Some(jit) = &ps2.ee.jit {
        eprintln!("EE {:?}", jit.stats);
    }
    for (vu, before) in [&ps2.bus.vu0, &ps2.bus.vu1].into_iter().zip(before) {
        if let Some(jit) = &vu.jit {
            // (Its instructions, compiled or not.)
            eprintln!("VU {:?} of {}", jit.stats, vu.steps.wrapping_sub(before));
        }
    }
    Ok(())
}
