//! The Game Boy and the Game Boy Color for the browser: `texel-gb` with the
//! interface the worker asks of any console (`frontend/src/machine.ts`).

mod past;
mod saves;

use past::Past;
use saves::{Saves, WorldTime};
use texel_gb::{GREENS, GREYS, HEIGHT, Header, Model, System, WIDTH, button};
use wasm_bindgen::prelude::*;

/// The controllers' buttons, as the page sends them (`buttons.ts`, a
/// PlayStation's), and the Game Boy's at the same place under the thumb: A on
/// the right, B on the left or below.
const BUTTONS: [(u16, u8); 10] = [
    (1 << 0, button::SELECT),
    (1 << 3, button::START),
    (1 << 4, button::UP),
    (1 << 5, button::RIGHT),
    (1 << 6, button::DOWN),
    (1 << 7, button::LEFT),
    // Circle, and Triangle.
    (1 << 13, button::A),
    (1 << 12, button::A),
    // Cross, and Square.
    (1 << 14, button::B),
    (1 << 15, button::B),
];

fn buttons(pressed: u16) -> u8 {
    BUTTONS
        .iter()
        .filter(|(bit, _)| pressed & bit != 0)
        .fold(0, |held, (_, b)| held | b)
}

/// Whether a game is for the Game Boy Color (or for both).
#[wasm_bindgen(js_name = isForColor)]
pub fn is_for_color(rom: &[u8]) -> Result<bool, JsError> {
    Ok(System::model_for(&Header::read(rom)?) == Model::Cgb)
}

/// Whether a file may be what this game saves: an error, saying why, when it
/// is not.
#[wasm_bindgen(js_name = checkSave)]
pub fn check_save(rom: &[u8], save: &[u8]) -> Result<(), JsError> {
    let system = System::new(rom, System::model_for(&Header::read(rom)?), None)?;
    if !system.has_battery() {
        return Err(JsError::new("this game saves nothing in its cartridge"));
    }
    if !system.is_battery_size(save.len()) {
        return Err(JsError::new(&format!(
            "not a save of this game: it has {} bytes, not {}",
            save.len(),
            system.battery_size()
        )));
    }
    Ok(())
}

#[wasm_bindgen]
pub struct GbEmulator {
    system: System,
    /// The buttons held on each of the page's two controllers: both play.
    held: [u8; 2],
    time: WorldTime,
    saves: Saves,
    past: Past,
}

impl GbEmulator {
    /// A state, then the world's time its cartridge's clock shows.
    fn timed_state(&self) -> Vec<u8> {
        let mut state = self.system.save_state();
        state.extend(self.time.shown().to_le_bytes());
        state
    }

    fn load_timed(&mut self, data: &[u8]) -> Result<(), texel_gb::Error> {
        let (state, time) = data.split_last_chunk::<8>().unwrap_or((data, &[0; 8]));
        self.system.load_state(state)?;
        // The clock catches up with the time gone by since, at the next
        // frame.
        self.time.set(f64::from_le_bytes(*time));
        Ok(())
    }
}

#[wasm_bindgen]
impl GbEmulator {
    /// A game in a Game Boy, or in a Game Boy Color (`color`). `boot`: that
    /// console's own boot ROM, to start by it.
    #[wasm_bindgen(constructor)]
    pub fn new(rom: &[u8], color: bool, boot: Option<Vec<u8>>) -> Result<GbEmulator, JsError> {
        let model = if color { Model::Cgb } else { Model::Dmg };
        Ok(Self {
            system: System::new(rom, model, boot.as_deref())?,
            held: [0; 2],
            time: WorldTime::new(js_sys::Date::now()),
            saves: Saves::default(),
            past: Past::default(),
        })
    }

    /// The first Game Boy's four shades: greys, or its screen's greens.
    #[wasm_bindgen(js_name = setGreys)]
    pub fn set_greys(&mut self, on: bool) {
        self.system.set_shades([if on { GREYS } else { GREENS }; 3]);
    }

    #[wasm_bindgen(js_name = runFrame)]
    pub fn run_frame(&mut self) {
        if self.past.frame() {
            let state = self.timed_state();
            self.past.keep(state);
        }
        self.time.before_frame(&mut self.system, js_sys::Date::now());
        self.system.run_frame();
    }

    /// Goes back a tenth of a second, and shows it. False: no further.
    pub fn rewind(&mut self) -> bool {
        let Some(state) = self.past.back() else { return false };
        if self.load_timed(&state).is_err() {
            return false;
        }
        // For its picture, without a sound.
        self.system.run_frame();
        self.system.take_audio();
        true
    }

    /// The cartridge's memory (and clock), kept from an earlier play.
    #[wasm_bindgen(js_name = loadSave)]
    pub fn load_save(&mut self, data: &[u8]) -> Result<(), JsError> {
        Ok(self.system.set_battery(data, self.time.seconds())?)
    }

    /// The same, to be kept, if the game wrote to it: once it is done
    /// writing, or it has been a while; at once when `now`. To be asked
    /// every few seconds.
    #[wasm_bindgen(js_name = takeSave)]
    pub fn take_save(&mut self, now: bool) -> Option<Vec<u8>> {
        let written = self.system.take_battery_written();
        self.saves
            .due(written, now)
            .then(|| self.system.battery(self.time.seconds()))
    }

    #[wasm_bindgen(getter, js_name = frameWidth)]
    pub fn frame_width(&self) -> usize {
        WIDTH
    }

    #[wasm_bindgen(getter, js_name = frameHeight)]
    pub fn frame_height(&self) -> usize {
        HEIGHT
    }

    /// The last frame, RGBA8888.
    pub fn frame(&self) -> js_sys::Uint8ClampedArray {
        js_sys::Uint8ClampedArray::from(&self.system.frame()[..])
    }

    /// Interleaved stereo samples at 44.1 kHz produced since the last call.
    #[wasm_bindgen(js_name = takeAudio)]
    pub fn take_audio(&mut self) -> js_sys::Int16Array {
        js_sys::Int16Array::from(&self.system.take_audio()[..])
    }

    /// (It has one rate.)
    #[wasm_bindgen(getter, js_name = isPal)]
    pub fn is_pal(&self) -> bool {
        false
    }

    #[wasm_bindgen(js_name = setButtons)]
    pub fn set_buttons(&mut self, port: usize, pressed: u16) {
        if let Some(held) = self.held.get_mut(port) {
            *held = buttons(pressed);
        }
        self.system.set_buttons(self.held[0] | self.held[1]);
    }

    /// The cartridge's motor (a few have one), as both of a gamepad's.
    pub fn rumble(&self, port: usize) -> u16 {
        if port == 0 && self.system.rumble() { 0xFFA0 } else { 0 }
    }

    pub fn reset(&mut self) {
        self.system.reset();
    }

    #[wasm_bindgen(js_name = saveState)]
    pub fn save_state(&self) -> Vec<u8> {
        self.timed_state()
    }

    #[wasm_bindgen(js_name = loadState)]
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), JsError> {
        Ok(self.load_timed(data)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_by_their_place() {
        assert_eq!(buttons(0), 0);
        assert_eq!(buttons(1 << 13 | 1 << 14), button::A | button::B);
        assert_eq!(buttons(1 << 5 | 1 << 3), button::RIGHT | button::START);
        // The shoulders and the sticks' buttons do nothing.
        assert_eq!(buttons(0x0F06), 0);
    }
}
