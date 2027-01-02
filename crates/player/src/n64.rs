//! The Nintendo 64, compiled, and its pictures drawn by the graphics card on
//! a thread of its own (by software there, without a card it can use: both
//! draw the same, to the last bit).

use texel_cartridge::Machine;
use texel_n64::System;
use texel_n64::away::{Drawer, Draws, thread::Thread};
use texel_n64::console::N64;
use texel_n64::scan::Picture;
use texel_n64_gpu::GpuDrawer;

enum Either {
    Card(Box<GpuDrawer>),
    Software(Box<Drawer>),
}

impl Either {
    fn new() -> Self {
        match GpuDrawer::new_blocking() {
            Ok(card) => {
                tracing::info!(card = card.adapter(), "the graphics card draws");
                Self::Card(Box::new(card))
            }
            Err(e) => {
                tracing::warn!(error = e, "drawn in software");
                Self::Software(Box::default())
            }
        }
    }
}

impl Draws for Either {
    fn draws(&mut self, message: &[u32]) -> Option<(Vec<u32>, Option<Picture>)> {
        match self {
            Self::Card(card) => {
                let drawn = card.draws(message);
                if drawn.is_none() {
                    tracing::error!(why = card.refused(), "the graphics card was lost");
                }
                drawn
            }
            Self::Software(s) => s.draws(message),
        }
    }
}

fn system(machine: &mut Machine) -> Option<&mut System> {
    let n64 = machine.core_mut().own()?.downcast_mut::<N64>()?;
    Some(n64.system_mut())
}

/// Nothing, for another console.
pub fn speed_up(machine: &mut Machine) -> Result<(), String> {
    if let Some(system) = system(machine) {
        texel_native_jit::attach_n64(system)?;
        let thread = Thread::start(Either::new).map_err(|e| format!("starting a thread: {e}"))?;
        system.draw_away(Some(Box::new(thread)));
    }
    Ok(())
}

/// What draws went away, with the pictures the game may read.
pub fn is_lost(machine: &mut Machine) -> bool {
    system(machine).is_some_and(|s| s.is_lost())
}
