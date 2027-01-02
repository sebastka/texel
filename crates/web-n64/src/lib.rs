//! The Nintendo 64, for the browser: the interface of the other consoles
//! played from cartridges, in a module of its own, which only its games load.

#[path = "../../web-cartridge/src/emulator.rs"]
mod emulator;
#[cfg(target_arch = "wasm32")]
mod jit;
mod rdp;

use emulator::error;
use texel_cartridge::{Core, Machine, Start};
use texel_n64::console::N64;
use wasm_bindgen::prelude::*;

/// A game, for `emulator`.
fn open(_console: &str, rom: &[u8], start: &Start, now: f64) -> Result<Machine, JsError> {
    #[cfg_attr(not(target_arch = "wasm32"), allow(unused_mut))]
    let mut console = N64::new(rom, start).map_err(error)?;
    #[cfg(target_arch = "wasm32")]
    if let Ok([cpu, rsp]) = jit::WebBackend::pair() {
        // (Without them, everything is interpreted.)
        console.system_mut().set_compiler(Box::new(cpu), Box::new(rsp));
    }
    let core: Box<dyn Core> = Box::new(console);
    Ok(Machine::with(core, start, now))
}

/// Whether a file may be what this game saves: an error, saying why, when it
/// is not.
#[wasm_bindgen(js_name = checkSave)]
pub fn check_save(_console: &str, rom: &[u8], save: &[u8]) -> Result<(), JsError> {
    let core = N64::new(rom, &Start::default()).map_err(error)?;
    texel_cartridge::check_save_of(&core, save).map_err(error)
}
