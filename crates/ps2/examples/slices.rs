//! Checks that slices run in one go, where nothing happens in between
//! (`Ps2::ee_slices`, `IopSide::idle_slices`), leave the machine as when run
//! one by one:
//!
//! ```sh
//! cargo run --release -p texel-ps2 --example slices -- BIOS DISC.iso STATE FRAMES
//! ```
//!
//! Two consoles run from the save state, each a way: their whole states are
//! compared every frame. Exits with 1 at the first that differs. `WAITS=1`
//! has both skip waits, as in browsers.

use texel_ps2::{Ps2, gs::Rendering};

fn open(bios: &[u8], disc: &str) -> Result<Ps2, Box<dyn std::error::Error>> {
    let mut ps2 = Ps2::new(bios);
    ps2.bus.gs.rendering = Rendering::Off;
    let layout = texel_disc::Layout::single_file(disc, std::fs::metadata(disc)?.len()).ok_or("not a disc image")?;
    let file = std::fs::File::open(disc)?;
    ps2.insert_disc(texel_disc::Disc::new(layout, Box::new(File(file)) as _), true)?;
    Ok(ps2)
}

struct File(std::fs::File);

impl texel_disc::FileReader for File {
    fn read_at(&mut self, _file: usize, offset: u64, buf: &mut [u8]) -> Result<(), texel_disc::ReadError> {
        std::os::unix::fs::FileExt::read_exact_at(&self.0, buf, offset)
            .map_err(|e| texel_disc::ReadError::Io(e.to_string()))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [bios, disc, state, frames] = args.as_slice() else {
        return Err("usage: slices BIOS DISC.iso STATE FRAMES".into());
    };
    let (bios, state, frames) = (std::fs::read(bios)?, std::fs::read(state)?, frames.parse::<u64>()?);
    let waits = std::env::var_os("WAITS").is_some();
    let mut consoles = Vec::new();
    for one_by_one in [false, true] {
        let mut ps2 = open(&bios, disc)?;
        ps2.load_state(&state)?;
        (ps2.ee.waits.on, ps2.iop_waits.on) = (waits, waits);
        (ps2.ee.waits.one_by_one, ps2.iop_waits.one_by_one) = (one_by_one, one_by_one);
        consoles.push(ps2);
    }
    let mut took = [std::time::Duration::ZERO; 2];
    for frame in 1..=frames {
        for (ps2, took) in consoles.iter_mut().zip(&mut took) {
            let started = std::time::Instant::now();
            ps2.run(ps2.bus.frame_cycles());
            *took += started.elapsed();
            ps2.settle();
        }
        let [a, b] = [0, 1].map(|k| consoles[k].save_state());
        if a != b {
            let at = a.iter().zip(&b).position(|(x, y)| x != y);
            println!(
                "frame {frame}: DIFFERENT (first byte {at:X?} of {} and {})",
                a.len(),
                b.len()
            );
            std::process::exit(1);
        }
    }
    println!(
        "{frames} frames the same ({:.2?} in one go, {:.2?} one by one)",
        took[0], took[1]
    );
    Ok(())
}
