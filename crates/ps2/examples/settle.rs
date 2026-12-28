//! Checks that finishing VU1's queued work at any frame (`Ps2::settle`: a
//! save state, netplay's checksum) changes nothing a game sees:
//!
//! ```sh
//! cargo run --release -p texel-ps2 --example settle -- BIOS DISC.iso STATE FRAMES AT...
//! ```
//!
//! For each `AT`, two consoles run from the save state, one settling after
//! that many frames, and a third loads that one's state there: the EE and
//! the main memory of the three are compared every frame. Exits with 1 if
//! any differ. `THREAD=1` has VU1 on a thread of its own on the first;
//! `THREAD=2` too, the GS's signals known without waiting for it, as when
//! VU1's worker sends its data to a GS worker itself. `WARM=frames` first
//! runs the state that long and saves it again (states before format 16 do
//! not say what VU1's programs were seen to do).

use texel_ps2::{Ps2, gs::Rendering, vu1q};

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

/// VU1 on a thread, as if its data went to the GS directly (which draws
/// nothing here: its order does not matter).
struct Placing(vu1q::Thread);

impl vu1q::Vu1Backend for Placing {
    fn send(&mut self, batch: &mut Vec<u8>) {
        self.0.send(batch);
    }
    fn wait(&mut self) -> Vec<u8> {
        self.0.wait()
    }
    fn places(&self) -> bool {
        true
    }
}

/// What differs, in short.
fn differ(a: &Ps2, b: &Ps2) -> Option<String> {
    let ram = a.bus.ram.iter().zip(&b.bus.ram).filter(|(x, y)| x != y).count();
    let ee = a.ee.gpr != b.ee.gpr || a.ee.pc != b.ee.pc || a.ee.cycles != b.ee.cycles;
    (ram > 0 || ee).then(|| {
        let first = a.bus.ram.iter().zip(&b.bus.ram).position(|(x, y)| x != y);
        format!("{ram} bytes of memory (first {first:X?}), EE {ee}")
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [bios, disc, state, frames, ats @ ..] = args.as_slice() else {
        return Err("usage: settle BIOS DISC.iso STATE FRAMES AT...".into());
    };
    let (bios, state, frames) = (std::fs::read(bios)?, std::fs::read(state)?, frames.parse::<u64>()?);
    let state = match std::env::var("WARM") {
        Ok(n) => {
            let mut ps2 = open(&bios, disc)?;
            ps2.load_state(&state)?;
            ps2.run(n.parse::<u64>()? * ps2.bus.frame_cycles());
            ps2.settle();
            ps2.save_state()
        }
        Err(_) => state,
    };
    let mut bad = false;
    for at in ats {
        let at: u64 = at.parse()?;
        let (mut a, mut b, mut c) = (open(&bios, disc)?, open(&bios, disc)?, open(&bios, disc)?);
        if let Ok(mode) = std::env::var("THREAD") {
            let bus = &mut a.bus;
            let thread = vu1q::Thread::spawn();
            let backend: Box<dyn vu1q::Vu1Backend> = if mode == "2" {
                Box::new(Placing(thread))
            } else {
                Box::new(thread)
            };
            bus.vu1q.set_backend(Some(backend), &bus.vu1, &bus.gif, &bus.vif1);
        }
        a.load_state(&state)?;
        b.load_state(&state)?;
        let frame = a.bus.frame_cycles();
        let mut found = None;
        for f in 1..=frames {
            a.run(frame);
            b.run(frame);
            if f == at {
                let before = (a.bus.gs.privileged.csr, a.bus.gs.irq);
                a.settle();
                println!(
                    "  settled: CSR and interrupt {before:X?} -> {:X?}",
                    (a.bus.gs.privileged.csr, a.bus.gs.irq)
                );
                c.load_state(&a.save_state())?;
            } else if f > at {
                c.run(frame);
            }
            let ab = differ(&a, &b).map(|d| format!("settled apart: {d}"));
            let ac = (f >= at)
                .then(|| differ(&a, &c))
                .flatten()
                .map(|d| format!("loaded apart: {d}"));
            if let Some(d) = ab.or(ac) {
                found = Some((f, d));
                break;
            }
        }
        match &found {
            Some((f, d)) => println!(
                "at {at}: frame {f}, {d}; VU1 {:?} {:?}",
                a.bus.vu1q.told(),
                b.bus.vu1q.told()
            ),
            None => println!("at {at}: the same up to frame {frames}"),
        }
        bad |= found.is_some();
    }
    std::process::exit(i32::from(bad));
}
