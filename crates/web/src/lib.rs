//! WebAssembly bindings of the emulation core, used from a Web Worker.
//!
//! Disc images are not loaded in memory: sectors are read on demand (see
//! `texel-web-disc`).
//!
//! Frames are drawn in software (`new`, pictures read with `frame`), or,
//! scaled, on the GPU through WebGPU (`withGpu`, pictures shown on the
//! canvas given, with `present`): the native resolution is still drawn in
//! software.

#[cfg(target_arch = "wasm32")]
mod jit;

use texel_disc::Subchannel;
use texel_ps1::System;
use wasm_bindgen::prelude::*;

/// What a disc is, from its files (as `insertDisc` takes them): its
/// SYSTEM.CNF's boot line, the serial from it, whether it is a PS2 disc
/// (BOOT2), the ISO 9660 volume's name, and a PlayStation disc's build
/// hash (DuckStation's, which picks its cheat files; null when it cannot
/// be read); as JSON. For discs chosen on the player's computer, before
/// any emulator runs.
#[wasm_bindgen(js_name = discInfo)]
pub fn disc_info(
    cue: Option<String>,
    names: Vec<String>,
    sizes: &[f64],
    read: js_sys::Function,
) -> Result<String, JsError> {
    let mut disc = texel_web_disc::open(cue, &names, sizes, read)?;
    let cnf = texel_disc::read_system_cnf(&mut disc).map_err(|e| JsError::new(&e.to_string()))?;
    let build = if cnf.ps2 {
        None
    } else {
        texel_disc::build_hash(&mut disc).ok()
    };
    Ok(format!(
        r#"{{"volumeId":{},"boot":{},"serial":{},"ps2":{},"build":{}}}"#,
        quote(&cnf.volume_id),
        quote(&cnf.boot),
        cnf.serial.as_deref().map_or("null".to_owned(), quote),
        cnf.ps2,
        build.as_deref().map_or("null".to_owned(), quote)
    ))
}

/// A JSON string: quotes and backslashes escaped, control characters as
/// `\u` escapes.
fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[wasm_bindgen]
pub struct Emulator {
    system: System,
    audio: Vec<i16>,
    /// Room for a picture wrapping around VRAM's edges (see `picture`).
    wrapped: Vec<u16>,
    /// Netplay's rollback: states kept, by slot (see `rewindSave`).
    rewinds: Vec<texel_ps1::Rewind>,
}

#[wasm_bindgen]
impl Emulator {
    #[wasm_bindgen(constructor)]
    pub fn new(bios: &[u8]) -> Result<Emulator, JsError> {
        Ok(Self {
            system: System::new(bios)?,
            audio: Vec::with_capacity(4096),
            wrapped: Vec::new(),
            rewinds: Vec::new(),
        })
    }

    /// Compiles the CPU's code to WebAssembly as it runs (`true`), or
    /// interprets it all (`false`). Fails where WebAssembly modules cannot
    /// be made at run time.
    #[wasm_bindgen(js_name = setCompiler)]
    pub fn set_compiler(&mut self, on: bool) -> Result<(), JsError> {
        self.system.set_compiler(None);
        #[cfg(target_arch = "wasm32")]
        if on {
            let backend = jit::WebBackend::new().map_err(|e| JsError::new(&format!("{e:?}")))?;
            self.system.set_compiler(Some(Box::new(backend)));
        }
        let _ = on;
        Ok(())
    }

    /// Diagnostics: one step (a compiled block or an instruction): the
    /// cycles run so far.
    #[wasm_bindgen(js_name = debugStep)]
    pub fn debug_step(&mut self) -> f64 {
        self.system.debug_step() as f64
    }

    /// Diagnostics: the CPU's state's checksum (hex) and pc.
    #[wasm_bindgen(js_name = debugCpu)]
    pub fn debug_cpu(&self) -> String {
        let (h, pc) = self.system.debug_cpu();
        format!("{h:016x} {pc:08x}")
    }

    /// Diagnostics: the cycles between the peripherals' catching up.
    #[wasm_bindgen(js_name = debugSetSlice)]
    pub fn debug_set_slice(&mut self, cycles: u32) {
        self.system.debug_set_slice(cycles);
    }

    /// Diagnostics: the CPU's state, a field per line.
    #[wasm_bindgen(js_name = debugCpuFields)]
    pub fn debug_cpu_fields(&self) -> String {
        self.system
            .debug_cpu_fields()
            .iter()
            .map(|(k, v)| format!("{k}: {v}\n"))
            .collect()
    }

    /// What the compiler did, for diagnostics.
    #[wasm_bindgen(js_name = compilerStats)]
    pub fn compiler_stats(&self) -> String {
        match self.system.compiler_stats() {
            Some(s) => format!("{s:?}"),
            None => "off".into(),
        }
    }

    /// Inserts a disc. `cue` is the CUE sheet, or `undefined` for a single
    /// ISO/BIN file; `names` and `sizes` describe the image files (in the
    /// order of the CUE sheet); `read` fetches bytes from them. `sbi` is the
    /// disc's SBI file, for discs protected by LibCrypt.
    #[wasm_bindgen(js_name = insertDisc)]
    pub fn insert_disc(
        &mut self,
        cue: Option<String>,
        names: Vec<String>,
        sizes: Vec<f64>,
        read: js_sys::Function,
        sbi: Option<Vec<u8>>,
    ) -> Result<(), JsError> {
        let mut disc = texel_web_disc::open(cue, &names, &sizes, read)?;
        if let Some(sbi) = sbi {
            disc = disc.with_subchannel(Subchannel::parse_sbi(&sbi)?);
        }
        self.system.insert_disc(Some(disc));
        Ok(())
    }

    /// Opens the lid, to change discs; `insertDisc` closes it.
    #[wasm_bindgen(js_name = openLid)]
    pub fn open_lid(&mut self) {
        self.system.open_lid();
    }

    pub fn reset(&mut self) {
        self.system.reset();
    }

    /// Emulates one video frame.
    #[wasm_bindgen(js_name = runFrame)]
    pub fn run_frame(&mut self) {
        self.system.run_frame();
        self.system.take_audio(&mut self.audio);
    }

    #[wasm_bindgen(getter, js_name = frameWidth)]
    pub fn frame_width(&self) -> usize {
        self.system.frame_size().0
    }

    #[wasm_bindgen(getter, js_name = frameHeight)]
    pub fn frame_height(&self) -> usize {
        self.system.frame_size().1
    }

    /// The last frame, RGBA8888 (made now: `picture` is cheaper).
    pub fn frame(&mut self) -> js_sys::Uint8ClampedArray {
        js_sys::Uint8ClampedArray::from(self.system.frame().0)
    }

    /// The last frame as VRAM holds it, to show without converting it: where
    /// its 15-bit pixels are in this module's memory (see `layout`), or
    /// nothing when only `frame` has it.
    pub fn picture(&mut self) -> Option<Vec<u32>> {
        self.system.picture(&mut self.wrapped).map(|p| layout(&p))
    }

    /// Interleaved stereo samples at 44.1 kHz produced since the last call.
    #[wasm_bindgen(js_name = takeAudio)]
    pub fn take_audio(&mut self) -> js_sys::Int16Array {
        let out = js_sys::Int16Array::from(&self.audio[..]);
        self.audio.clear();
        out
    }

    /// Saves the machine's state (not the BIOS, disc or memory cards).
    #[wasm_bindgen(js_name = saveState)]
    pub fn save_state(&mut self) -> Vec<u8> {
        self.system.sync_vram();
        self.system.save_state()
    }

    /// Rollback: keeps the machine as it is now in a slot (a few MB each,
    /// kept until the emulator goes; quick, between two frames).
    #[wasm_bindgen(js_name = rewindSave)]
    pub fn rewind_save(&mut self, slot: usize) {
        if self.rewinds.len() <= slot {
            self.rewinds.resize_with(slot + 1, Default::default);
        }
        self.system.sync_vram();
        self.system.save_rewind(&mut self.rewinds[slot]);
    }

    /// Rollback: goes back to the machine kept in a slot. The frames run
    /// since then were drawn: the scaled drawing is held from here (see
    /// `holdScaled`).
    #[wasm_bindgen(js_name = rewindLoad)]
    pub fn rewind_load(&mut self, slot: usize) -> Result<(), JsError> {
        let r = self
            .rewinds
            .get(slot)
            .ok_or_else(|| JsError::new("no state kept there"))?;
        self.system.load_rewind(r)?;
        Ok(())
    }

    /// Rollback: the frames run while `on` are not drawn scaled (nobody
    /// sees them): only the native VRAM is, its pixels that came out
    /// different then sent scaled up when the hold ends. Spares the GPU (or
    /// the drawing worker) most of a correction's frames. `rewindLoad`
    /// starts a hold: end it before the next frame shown.
    #[wasm_bindgen(js_name = holdScaled)]
    pub fn hold_scaled(&mut self, on: bool) {
        self.system.set_gpu_held(on);
    }

    /// Rollback, in a hold: the frames run from here may still be shown, so
    /// they are drawn scaled if the picture changed when the hold ends.
    #[wasm_bindgen(js_name = redrawScaled)]
    pub fn redraw_scaled(&mut self) {
        self.system.redraw_gpu_held();
    }

    /// A checksum of the machine kept in a slot, as every member of a
    /// netplay room computes it.
    #[wasm_bindgen(js_name = rewindChecksum)]
    pub fn rewind_checksum(&self, slot: usize) -> Option<u32> {
        let r = self.rewinds.get(slot).filter(|r| r.is_set())?;
        let h = r.checksum();
        Some((h ^ (h >> 32)) as u32)
    }

    /// Restores a state saved with `saveState`, with the same BIOS.
    #[wasm_bindgen(js_name = loadState)]
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), JsError> {
        self.system.load_state(data)?;
        Ok(())
    }

    /// Precise geometry (with the GPU): triangles the GTE projected are
    /// drawn from its exact positions, textures in perspective. What the
    /// console computes does not change.
    #[wasm_bindgen(js_name = setPreciseGeometry)]
    pub fn set_precise_geometry(&mut self, on: bool) {
        self.system.set_precise_geometry(on);
    }

    /// The cheat and patch codes enabled from now on (see `texel_ps1::cheats`):
    /// lines of `activation<TAB>name`, then the code's lines (its `?` digits
    /// filled), codes separated by an empty line. Returns those refused, a
    /// line each: `name<TAB>why`.
    #[wasm_bindgen(js_name = setCodes)]
    pub fn set_codes(&mut self, codes: &str) -> String {
        use texel_ps1::cheats::Activation;
        let parsed: Vec<(String, String, Activation)> = codes
            .split("\n\n")
            .filter_map(|block| {
                let (head, body) = block.split_once('\n')?;
                let (activation, name) = head.split_once('\t')?;
                let activation = match activation {
                    "StartFrame" => Activation::StartFrame,
                    "Manual" => Activation::Manual,
                    _ => Activation::EndFrame,
                };
                Some((name.to_owned(), body.to_owned(), activation))
            })
            .collect();
        self.system
            .set_codes(&parsed)
            .into_iter()
            .map(|(name, why)| format!("{name}\t{why}\n"))
            .collect()
    }

    /// Diagnostics: the CPU's pc.
    #[wasm_bindgen(js_name = debugPc)]
    pub fn debug_pc(&self) -> u32 {
        self.system.debug_pc()
    }

    /// Diagnostics: a word of memory, as the CPU reads it.
    #[wasm_bindgen(js_name = debugRead32)]
    pub fn debug_read32(&mut self, addr: u32) -> u32 {
        self.system.debug_read32(addr)
    }

    /// The CPU's speed, in percent (some patches need more than 100).
    #[wasm_bindgen(js_name = setOverclock)]
    pub fn set_overclock(&mut self, percent: u32) {
        self.system.set_overclock(percent);
    }

    /// RAM, in MiB: 2, or 8 as development consoles (some patches).
    #[wasm_bindgen(js_name = setRamSize)]
    pub fn set_ram_size(&mut self, mib: u32) {
        self.system.set_ram_size(mib as usize * 1024 * 1024);
    }

    /// Widescreen: 3D squeezed for a 16:9 picture (changes what the console
    /// computes: not in netplay).
    #[wasm_bindgen(js_name = setWidescreen)]
    pub fn set_widescreen(&mut self, on: bool) {
        self.system.set_widescreen(on);
    }

    /// Draws the scaled picture elsewhere (`true`): its drawing is recorded
    /// (`takeDrawing`) for a `Replayer` in another worker, on another core
    /// (in software, or on the GPU); the native resolution is still drawn
    /// here.
    #[wasm_bindgen(js_name = setDrawingElsewhere)]
    pub fn set_drawing_elsewhere(&mut self, on: bool) {
        self.system.set_gpu_recording(on);
    }

    /// Drawing elsewhere (see `setDrawingElsewhere`), the native resolution
    /// too (`fetch` given), not here: only the pixels each primitive covers
    /// are counted here (they time the GPU). When something reads VRAM (the
    /// game, a save state), `fetch` is called with what was recorded since
    /// the last `takeDrawing` (for `Replayer::applyCommands`), after what
    /// was taken before, and returns the replayer's native VRAM then
    /// (`Replayer::nativeVram`). `undefined`: drawn here again.
    #[wasm_bindgen(js_name = setDrawingDeferred)]
    pub fn set_drawing_deferred(&mut self, fetch: Option<js_sys::Function>) {
        let fetch = fetch.map(|f| -> texel_ps1::gpu_record::VramFetch {
            Box::new(move |commands, vram| {
                let bytes = postcard::to_stdvec(&commands).unwrap_or_default();
                let got = f.call1(&JsValue::NULL, &js_sys::Uint8Array::from(&bytes[..]));
                // A failure is the page's to report: VRAM stays as it was.
                if let Ok(got) = got
                    && let Ok(native) = got.dyn_into::<js_sys::Uint16Array>()
                    && native.length() as usize == vram.len()
                {
                    native.copy_to(vram);
                }
            })
        });
        self.system.set_gpu_deferred(fetch);
    }

    /// The drawing recorded since the last call, and the displayed
    /// picture's place, encoded for `Replayer::apply`.
    #[wasm_bindgen(js_name = takeDrawing)]
    pub fn take_drawing(&mut self) -> Vec<u8> {
        let commands = self.system.take_gpu_commands_for_replay();
        let display = self.system.gpu_display();
        postcard::to_stdvec(&(commands, display)).unwrap_or_default()
    }

    /// Internal resolution multiplier, 1 to 4.
    #[wasm_bindgen(js_name = setResolutionScale)]
    pub fn set_resolution_scale(&mut self, scale: usize) {
        self.system.set_resolution_scale(scale);
    }

    #[wasm_bindgen(getter, js_name = isPal)]
    pub fn is_pal(&self) -> bool {
        self.system.is_pal()
    }

    /// Sets the pressed buttons of a controller (bit layout of the
    /// controller protocol, 1 = pressed).
    #[wasm_bindgen(js_name = setButtons)]
    pub fn set_buttons(&mut self, port: usize, pressed: u16) {
        self.system.set_buttons(port, pressed);
    }

    /// Sets the analog sticks: left X, left Y, right X, right Y (0-255,
    /// 128 at rest).
    #[wasm_bindgen(js_name = setAxes)]
    pub fn set_axes(&mut self, port: usize, lx: u8, ly: u8, rx: u8, ry: u8) {
        self.system.set_axes(port, [lx, ly, rx, ry]);
    }

    /// Presses the controller's Analog button; returns whether analog mode is on.
    #[wasm_bindgen(js_name = pressAnalogButton)]
    pub fn press_analog_button(&mut self, port: usize) -> bool {
        self.system.press_analog_button(port)
    }

    #[wasm_bindgen(js_name = isAnalog)]
    pub fn is_analog(&self, port: usize) -> bool {
        self.system.is_analog(port)
    }

    /// Rumble motors as `small << 8 | large`.
    pub fn rumble(&self, port: usize) -> u16 {
        let (small, large) = self.system.rumble(port);
        (u16::from(small) << 8) | u16::from(large)
    }

    /// Inserts a memory card; with no data, a freshly formatted one.
    #[wasm_bindgen(js_name = insertMemoryCard)]
    pub fn insert_memory_card(&mut self, slot: usize, data: Option<Vec<u8>>) -> Result<(), JsError> {
        Ok(self.system.set_memory_card(slot, Some(data))?)
    }

    /// The memory card image, if one is inserted.
    #[wasm_bindgen(js_name = memoryCard)]
    pub fn memory_card(&self, slot: usize) -> Option<Vec<u8>> {
        self.system.memory_card(slot).map(<[u8]>::to_vec)
    }

    /// A checksum of the machine state, folded to 32 bits: equal on two
    /// machines that ran in step.
    #[wasm_bindgen(js_name = stateChecksum)]
    pub fn state_checksum(&mut self) -> u32 {
        self.system.sync_vram();
        let h = self.system.state_checksum();
        (h ^ (h >> 32)) as u32
    }

    /// The memory card image if the game wrote to it since the last call.
    #[wasm_bindgen(js_name = takeWrittenMemoryCard)]
    pub fn take_written_memory_card(&mut self, slot: usize) -> Option<Vec<u8>> {
        self.system.memory_card_if_written(slot).map(<[u8]>::to_vec)
    }

    /// The BIOS version and region, as JSON.
    #[wasm_bindgen(js_name = biosInfo)]
    pub fn bios_info(&self) -> String {
        let info = self.system.bios_info();
        format!(
            r#"{{"version":{},"region":"{}"}}"#,
            info.version.as_ref().map_or("null".to_owned(), |v| format!("{v:?}")),
            info.region.as_str()
        )
    }
}

/// Draws the scaled picture from an `Emulator`'s recorded drawing (see
/// `setDrawingElsewhere`), in another worker.
#[wasm_bindgen]
pub struct Replayer {
    replay: texel_ps1::gpu_record::Replay,
    /// Drawing scaled on the GPU (see `withGpu`), the native VRAM here.
    #[cfg(target_arch = "wasm32")]
    gpu: Option<texel_ps1_gpu::GpuRenderer>,
    display: Option<texel_ps1::gpu_record::Display>,
    frame: Vec<u8>,
    size: (usize, usize),
    /// Room for a picture wrapping around VRAM's edges (see `picture`).
    wrapped: Vec<u16>,
}

/// A picture's place in this module's memory, for JavaScript to read it
/// there (a view on the memory, no copy): the address of its pixels (bytes),
/// how many there are (16-bit), the length of their rows, and the picture's
/// position and size in them: `[address, length, stride, x, y, w, h]`. The
/// view is valid until the module runs again.
fn layout(p: &texel_ps1::Picture<'_>) -> Vec<u32> {
    // In WebAssembly, an address is an offset in the memory.
    [p.pixels.as_ptr() as usize, p.pixels.len(), p.stride, p.x, p.y, p.w, p.h]
        .iter()
        .map(|&v| v as u32)
        .collect()
}

#[wasm_bindgen]
impl Replayer {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Replayer {
        Self {
            replay: texel_ps1::gpu_record::Replay::new(),
            #[cfg(target_arch = "wasm32")]
            gpu: None,
            display: None,
            frame: Vec::new(),
            size: (0, 0),
            wrapped: Vec::new(),
        }
    }

    /// Drawing scaled on the GPU, showing pictures on `canvas` (which must
    /// have no context yet; `present`): only the native VRAM is drawn here
    /// (for `nativeVram`, and the textures the GPU reads). Fails without
    /// WebGPU.
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen(js_name = withGpu)]
    pub async fn with_gpu(canvas: web_sys::OffscreenCanvas, copied: Option<bool>) -> Result<Replayer, JsError> {
        let gpu = texel_ps1_gpu::GpuRenderer::with_surface(
            texel_ps1_gpu::wgpu::SurfaceTarget::OffscreenCanvas(canvas),
            canvas_format(copied),
        )
        .await
        .map_err(|e| JsError::new(&e))?;
        Ok(Self {
            replay: texel_ps1::gpu_record::Replay::for_gpu(),
            gpu: Some(gpu),
            ..Self::new()
        })
    }

    /// Runs drawing from `takeDrawing`.
    pub fn apply(&mut self, drawing: &[u8]) -> Result<(), JsError> {
        let (commands, display): (Vec<texel_ps1::gpu_record::Command>, texel_ps1::gpu_record::Display) =
            postcard::from_bytes(drawing).map_err(|e| JsError::new(&e.to_string()))?;
        self.run(&commands);
        self.display = Some(display);
        Ok(())
    }

    /// Runs commands from `Emulator::setDrawingDeferred`'s fetch.
    #[wasm_bindgen(js_name = applyCommands)]
    pub fn apply_commands(&mut self, commands: &[u8]) -> Result<(), JsError> {
        let commands: Vec<texel_ps1::gpu_record::Command> =
            postcard::from_bytes(commands).map_err(|e| JsError::new(&e.to_string()))?;
        self.run(&commands);
        Ok(())
    }

    /// The GPU's name, when drawing there (empty when the browser does not
    /// tell).
    #[wasm_bindgen(getter)]
    pub fn renderer(&self) -> Option<String> {
        #[cfg(target_arch = "wasm32")]
        if let Some(gpu) = &self.gpu {
            return Some(gpu.adapter.clone());
        }
        None
    }

    /// On the GPU: shows the last picture on the canvas, sized
    /// `width`×`height` (bilinear when `smooth`), with a half hidden
    /// (netplay's split screen: 1 top, 2 bottom, 3 left, 4 right; 0 none).
    pub fn present(&mut self, width: u32, height: u32, smooth: bool, hidden: u32) {
        #[cfg(target_arch = "wasm32")]
        if let (Some(gpu), Some(d)) = (&mut self.gpu, self.display) {
            gpu.present(d, self.replay.native(), width, height, smooth, hidden);
        }
        let _ = (width, height, smooth, hidden);
    }

    /// The native VRAM as drawn so far (1024 by 512 pixels), for
    /// `Emulator::setDrawingDeferred`'s fetch.
    #[wasm_bindgen(js_name = nativeVram)]
    pub fn native_vram(&self) -> js_sys::Uint16Array {
        js_sys::Uint16Array::from(self.replay.native())
    }

    /// Renders the displayed picture (read with `frame`, sized by
    /// `frameWidth` and `frameHeight`).
    pub fn render(&mut self) {
        if let Some(d) = self.display {
            self.size = self.replay.render_display(d, &mut self.frame);
        }
    }

    #[wasm_bindgen(getter, js_name = frameWidth)]
    pub fn frame_width(&self) -> usize {
        self.size.0
    }

    #[wasm_bindgen(getter, js_name = frameHeight)]
    pub fn frame_height(&self) -> usize {
        self.size.1
    }

    /// The last picture rendered, RGBA8888.
    pub fn frame(&self) -> js_sys::Uint8ClampedArray {
        js_sys::Uint8ClampedArray::from(&self.frame[..])
    }

    /// The displayed picture as the scaled VRAM holds it, to show without
    /// converting it (see `Emulator::picture`); nothing when only `render`
    /// and `frame` give it.
    pub fn picture(&mut self) -> Option<Vec<u32>> {
        let d = self.display?;
        self.replay.picture(d, &mut self.wrapped).map(|p| layout(&p))
    }
}

impl Replayer {
    /// Runs recorded commands: here, and on the GPU what it is passed.
    fn run(&mut self, commands: &[texel_ps1::gpu_record::Command]) {
        self.replay.apply(commands);
        #[cfg(target_arch = "wasm32")]
        if let Some(gpu) = &mut self.gpu {
            gpu.submit(&self.replay.take_forwarded());
        }
    }
}

impl Default for Replayer {
    fn default() -> Self {
        Self::new()
    }
}

/// The canvas's format: the browser's preferred one, or RGBA to have pictures
/// copied to the screen (canvas-format.ts).
#[cfg(target_arch = "wasm32")]
fn canvas_format(copied: Option<bool>) -> Option<texel_ps1_gpu::wgpu::TextureFormat> {
    (copied == Some(true)).then_some(texel_ps1_gpu::wgpu::TextureFormat::Rgba8Unorm)
}
