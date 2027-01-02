//! A game being played, for the page. (Built into each module of cartridge
//! consoles: this one, and the Nintendo 64's.)

use texel_cartridge::{Gun, Look, Machine, PORTS, Pointer, Shown, Start};
use wasm_bindgen::prelude::*;

pub fn error(why: String) -> JsError {
    JsError::new(&why)
}

#[wasm_bindgen]
pub struct CartridgeEmulator {
    machine: Machine,
}

#[allow(dead_code, reason = "a console's own module asks for more of it")]
impl CartridgeEmulator {
    pub fn machine_mut(&mut self) -> &mut Machine {
        &mut self.machine
    }
}

#[wasm_bindgen]
impl CartridgeEmulator {
    /// A game on its `console` (its name in the library). `look`: what a
    /// game for the first Game Boy looks like ("greens", "greys", "color",
    /// "super"); of a Nintendo 64, "small" has no Expansion Pak. `boot`: the console's own boot ROM, to start by it, or
    /// the program of the cartridge's chip (empty: a state brings it). `name`:
    /// the game's file's.
    #[wasm_bindgen(constructor)]
    pub fn new(
        console: &str,
        rom: &[u8],
        look: &str,
        boot: Option<Vec<u8>>,
        name: &str,
    ) -> Result<CartridgeEmulator, JsError> {
        let now = js_sys::Date::new_0();
        let start = Start {
            look: Look::from_name(look),
            boot,
            name: name.to_owned(),
            zone: (now.get_timezone_offset() * -60.0) as i32,
            small: look == "small",
        };
        let machine = crate::open(console, rom, &start, now.get_time())?;
        Ok(Self { machine })
    }

    /// What the cartridge and its console have: "tilt", "camera",
    /// "printer", "link" (and "four": three others can be), "codes", "gyro",
    /// "light", "zapper", "bare" (those need no cartridge), "pointers" (see
    /// `pointWith`; "for-mouse" and such: this game is made for it),
    /// "pads" (four controllers), "wireless", "cards", "sticks" (on each
    /// controller), "transfer" (it reads Game Boy cartridges), "pak-rumble"
    /// and such (controllers take paks: the best one for it), by spaces.
    #[wasm_bindgen(getter)]
    pub fn senses(&self) -> String {
        let s = self.machine.core().senses();
        [
            (s.tilt, "tilt"),
            (s.camera, "camera"),
            (s.printer, "printer"),
            (s.links > 0, "link"),
            (s.links > 1, "four"),
            (s.codes, "codes"),
            (s.gyro, "gyro"),
            (s.light, "light"),
            (s.zapper, "zapper"),
            (s.bare, "bare"),
            (s.pointers, "pointers"),
            (s.four, "pads"),
            (s.wireless, "wireless"),
            (s.cards, "cards"),
            (s.sticks, "sticks"),
            (s.transfer, "transfer"),
        ]
        .into_iter()
        .filter(|(has, _)| *has)
        .map(|(_, name)| name.to_owned())
        .chain(s.made_for.map(|p| format!("for-{}", p.name())))
        .chain(s.pak.map(|p| format!("pak-{p}")))
        .collect::<Vec<_>>()
        .join(" ")
    }

    /// How it runs, for diagnostics.
    pub fn about(&self) -> String {
        self.machine.core().about()
    }

    #[wasm_bindgen(js_name = setLook)]
    pub fn set_look(&mut self, look: &str) {
        self.machine.core_mut().set_look(Look::from_name(look));
    }

    #[wasm_bindgen(js_name = runFrame)]
    pub fn run_frame(&mut self) {
        self.machine.run_frame(js_sys::Date::now());
    }

    /// How long to show what `rewind` goes back to (ms).
    #[wasm_bindgen(getter, js_name = rewindPause)]
    pub fn rewind_pause(&self) -> f64 {
        self.machine.rewind_pause()
    }

    /// Goes back a little, and shows it. False: no further.
    pub fn rewind(&mut self) -> bool {
        self.machine.rewind()
    }

    /// The cartridge's memory (and clock), kept from an earlier play.
    #[wasm_bindgen(js_name = loadSave)]
    pub fn load_save(&mut self, data: &[u8]) -> Result<(), JsError> {
        self.machine.load_save(0, data).map_err(error)
    }

    /// A console's (`k`) cartridge's memory, to be kept, if the game wrote
    /// to it: once it is done writing, or it has been a while; at once when
    /// `now`. To be asked every few seconds.
    #[wasm_bindgen(js_name = takeSave)]
    pub fn take_save(&mut self, now: bool, k: usize) -> Option<Vec<u8>> {
        self.machine.take_save(k, now)
    }

    #[wasm_bindgen(getter, js_name = frameWidth)]
    pub fn frame_width(&self) -> usize {
        self.machine.size().0
    }

    #[wasm_bindgen(getter, js_name = frameHeight)]
    pub fn frame_height(&self) -> usize {
        self.machine.size().1
    }

    /// The last frame, RGBA8888.
    pub fn frame(&self) -> js_sys::Uint8ClampedArray {
        js_sys::Uint8ClampedArray::from(&self.machine.frame()[..])
    }

    /// Interleaved stereo samples at 44.1 kHz produced since the last call.
    #[wasm_bindgen(js_name = takeAudio)]
    pub fn take_audio(&mut self) -> js_sys::Int16Array {
        js_sys::Int16Array::from(&self.machine.take_audio()[..])
    }

    /// At PAL's rate.
    #[wasm_bindgen(getter, js_name = isPal)]
    pub fn is_pal(&self) -> bool {
        self.machine.core().rate() < 55.0
    }

    #[wasm_bindgen(js_name = setButtons)]
    pub fn set_buttons(&mut self, port: usize, pressed: u16) {
        self.machine.press(port, pressed);
    }

    /// The sticks (0 to 255, right and down): the left one holds a console
    /// whose cartridge feels it.
    #[wasm_bindgen(js_name = setAxes)]
    pub fn set_axes(&mut self, port: usize, lx: u8, ly: u8, rx: u8, ry: u8) {
        self.machine.core_mut().set_sticks(port, [lx, ly, rx, ry]);
        let linked = self.machine.is_linked();
        if port > 0 && !linked {
            return;
        }
        let [left, up] = [lx, ly].map(|v| -(f32::from(v) - 128.0) / 128.0);
        self.machine.core_mut().set_tilt(port, left, up);
    }

    /// Whether the sticks are read.
    #[wasm_bindgen(js_name = isAnalog)]
    pub fn is_analog(&self, _port: usize) -> bool {
        let s = self.machine.core().senses();
        s.tilt || s.gyro || s.sticks
    }

    /// The cartridge's motor (a few have one), as both of a gamepad's.
    pub fn rumble(&self, port: usize) -> u16 {
        if self.machine.core().rumble(port) { 0xFFA0 } else { 0 }
    }

    /// Whether a controller is plugged in, of a console that tells.
    #[wasm_bindgen(js_name = setPresent)]
    pub fn set_present(&mut self, port: usize, there: bool) {
        self.machine.core_mut().set_present(port, there);
    }

    /// What is plugged in a controller: "memory", "rumble" or "none".
    #[wasm_bindgen(js_name = setPak)]
    pub fn set_pak(&mut self, port: usize, name: &str) {
        self.machine.core_mut().set_pak(port, name);
    }

    /// The next one linked is this controller's, where they are cartridges
    /// in Transfer Paks.
    #[wasm_bindgen(js_name = placeNext)]
    pub fn place_next(&mut self, port: usize) {
        self.machine.core_mut().place_next(port);
    }

    /// What its camera sees: 128 by 112, from black to white.
    #[wasm_bindgen(js_name = setView)]
    pub fn set_view(&mut self, view: &[u8]) {
        self.machine.core_mut().set_view(0, view);
    }

    /// The sun on its sensor, from night (0) to noon.
    #[wasm_bindgen(js_name = setLight)]
    pub fn set_light(&mut self, light: u8) {
        self.machine.core_mut().set_light(light);
    }

    /// The light gun points there on the picture (255 and more down: away
    /// from it); -1 across: it is not plugged in. `second`: its other
    /// button.
    #[wasm_bindgen(js_name = setGun)]
    pub fn set_gun(&mut self, x: i32, y: i32, trigger: bool, second: bool) {
        let at = u8::try_from(x).ok().zip(u8::try_from(y).ok().filter(|y| *y < 255));
        let gun = (x >= 0).then_some(Gun { at, trigger, second });
        self.machine.core_mut().set_gun(gun);
    }

    /// What is plugged in a controller's place: "mouse", "scope" or
    /// "justifier"; else, controllers only.
    #[wasm_bindgen(js_name = pointWith)]
    pub fn point_with(&mut self, pointer: &str) {
        self.machine.core_mut().point_with(Pointer::from_name(pointer));
    }

    /// The mouse moved so far since last told (right, down), and its
    /// buttons.
    #[wasm_bindgen(js_name = moveMouse)]
    pub fn move_mouse(&mut self, right: i16, down: i16, left_button: bool, right_button: bool) {
        self.machine
            .core_mut()
            .move_mouse(right, down, [left_button, right_button]);
    }

    #[wasm_bindgen(js_name = plugPrinter)]
    pub fn plug_printer(&mut self, on: bool) {
        self.machine.core_mut().plug_printer(on);
    }

    /// The next strip of paper: 160 dots a line, 0 (white) to 3.
    #[wasm_bindgen(js_name = takePrint)]
    pub fn take_print(&mut self) -> Option<Vec<u8>> {
        self.machine.core_mut().take_print()
    }

    /// Cheat codes: blocks between empty lines, a name then its codes.
    /// Gives back those refused: a name, a tab and why, a line each.
    #[wasm_bindgen(js_name = setCodes)]
    pub fn set_codes(&mut self, blocks: &str) -> String {
        self.machine
            .set_codes(blocks)
            .into_iter()
            .map(|(name, why)| format!("{name}\t{why}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn reset(&mut self) {
        self.machine.core_mut().reset();
    }

    /// The first console alone.
    #[wasm_bindgen(js_name = resetFirst)]
    pub fn reset_first(&mut self) {
        self.machine.core_mut().reset_first();
    }

    // Other consoles.

    /// Keeps another console's cartridge at hand (empty: it has none), under
    /// an `id` of its own: for `plug`, or for a state that has it.
    pub fn prepare(&mut self, id: u32, rom: Vec<u8>, look: &str) {
        self.machine.prepare(id, rom, Look::from_name(look));
    }

    /// It is not needed any more, but where it is linked.
    pub fn forget(&mut self, id: u32) {
        self.machine.forget(id);
    }

    /// Links the console prepared as `id`, with its cartridge's memory.
    pub fn plug(&mut self, id: u32, save: &[u8]) -> Result<(), JsError> {
        self.machine.plug(id, save).map_err(error)
    }

    pub fn unplug(&mut self, id: u32) {
        self.machine.unplug(id);
    }

    /// One of the consoles reads cards with dot codes.
    #[wasm_bindgen(js_name = takesCards)]
    pub fn takes_cards(&self) -> bool {
        self.machine.core().takes_cards()
    }

    /// Cards for it, from a file or a picture (a `.pgm`) of them.
    #[wasm_bindgen(js_name = showCards)]
    pub fn show_cards(&mut self, file: &[u8]) -> Result<(), JsError> {
        self.machine.core_mut().show_cards(file).map_err(error)
    }

    /// Wireless adapters link them, or the cable.
    #[wasm_bindgen(js_name = setWireless)]
    pub fn set_wireless(&mut self, on: bool) {
        self.machine.set_wireless(on);
    }

    #[wasm_bindgen(js_name = isWireless)]
    pub fn is_wireless(&self) -> bool {
        self.machine.is_wireless()
    }

    /// The ids of those linked, from the second console on.
    pub fn linked(&self) -> Vec<u32> {
        self.machine.linked()
    }

    /// The console seen and heard; past the last: all of them.
    pub fn show(&mut self, which: usize) {
        self.machine
            .show(if which < PORTS { Shown::One(which) } else { Shown::All });
    }

    // States.

    #[wasm_bindgen(js_name = saveState)]
    pub fn save_state(&mut self) -> Vec<u8> {
        self.machine.save_state()
    }

    #[wasm_bindgen(js_name = loadState)]
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), JsError> {
        self.machine.load_state(data).map_err(error)
    }

    /// In a room, or alone again.
    #[wasm_bindgen(js_name = setTogether)]
    pub fn set_together(&mut self, on: bool) {
        self.machine.set_together(on);
    }

    #[wasm_bindgen(js_name = stateChecksum)]
    pub fn state_checksum(&mut self) -> u32 {
        self.machine.checksum()
    }

    #[wasm_bindgen(js_name = rewindSave)]
    pub fn rewind_save(&mut self, slot: usize) {
        self.machine.keep(slot);
    }

    #[wasm_bindgen(js_name = rewindLoad)]
    pub fn rewind_load(&mut self, slot: usize) -> Result<(), JsError> {
        self.machine.back_to(slot).map_err(error)
    }

    #[wasm_bindgen(js_name = rewindChecksum)]
    pub fn rewind_checksum(&self, slot: usize) -> Option<u32> {
        self.machine.kept_checksum(slot)
    }
}
