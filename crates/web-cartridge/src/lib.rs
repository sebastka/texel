//! The consoles played from cartridges, for the browser: `texel-cartridge`
//! with the interface the worker asks of any console
//! (`frontend/src/machine.ts`), and of one in a room (`netplay.ts`).

mod emulator;

use emulator::error;
use texel_cartridge::{Kind, Machine, Start};
use wasm_bindgen::prelude::*;

fn kind(console: &str) -> Result<Kind, JsError> {
    Kind::from_name(console).ok_or_else(|| JsError::new("this console is not emulated yet"))
}

/// Whether a game is for the Game Boy Color (or for both).
#[wasm_bindgen(js_name = isForColor)]
pub fn is_for_color(rom: &[u8]) -> Result<bool, JsError> {
    texel_cartridge::is_for_color(rom).map_err(error)
}

/// Whether a file may be what this game saves: an error, saying why, when it
/// is not.
#[wasm_bindgen(js_name = checkSave)]
pub fn check_save(console: &str, rom: &[u8], save: &[u8]) -> Result<(), JsError> {
    texel_cartridge::check_save(kind(console)?, rom, save).map_err(error)
}

/// What a game needs of the library beside its own file: the program of a
/// chip in its cartridge, by its name there.
#[wasm_bindgen(js_name = programNeeded)]
pub fn program_needed(console: &str, rom: &[u8]) -> Option<String> {
    texel_cartridge::program_needed(kind(console).ok()?, rom).map(str::to_owned)
}

/// A game on its console, for `emulator`.
fn open(console: &str, rom: &[u8], start: &Start, now: f64) -> Result<Machine, JsError> {
    Machine::new(kind(console)?, rom, start, now).map_err(error)
}
