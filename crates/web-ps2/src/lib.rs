//! WebAssembly bindings of the PlayStation 2 emulator, used from a Web
//! Worker. A separate module from the PlayStation's, loaded only for the
//! PS2; its interface follows the PlayStation's where they overlap, so the
//! worker drives both the same way.
//!
//! So far: a BIOS boots to its browser, or a game's disc (straight to its
//! executable), with two controllers, two memory cards and sound (48 kHz;
//! with reverb), and save states.
//!
//! The GS draws in software (`new`, pictures read with `frame`), or on the
//! GPU through WebGPU: here (`withGpu`, pictures shown on the canvas given,
//! with `present`), or in another worker (`setGsWorker`, where a `GsWorker`
//! draws what each frame recorded).

#[cfg(target_arch = "wasm32")]
mod jit;

use texel_ps2::Ps2;
#[cfg(target_arch = "wasm32")]
use texel_ps2::gs::Rendering;
use wasm_bindgen::prelude::*;

/// A little more than the EE's compiler's tables take (`Jit::new`).
const ROOM: usize = 9 << 20;

#[wasm_bindgen]
pub struct Ps2Emulator {
    /// Room for the EE's compiler's tables, taken before the console's
    /// memory and given back for them: compiled code reads one at each
    /// access to memory, at an address it knows, and Firefox adds an
    /// instruction and a check to addresses beyond 32 MB.
    room: Vec<u8>,
    ps2: Ps2,
    bios: Vec<u8>,
    frame: Vec<u8>,
    size: (usize, usize),
    /// The EE's code is compiled (see `setCompiler`), VU1's microprograms
    /// too (`setVuCompiler`).
    compiler: bool,
    vu_compiler: bool,
    audio: Vec<i16>,
    #[cfg(target_arch = "wasm32")]
    gpu: Option<texel_ps2_gpu::GpuGs>,
    /// The GS on the GPU in another worker (`setGsWorker`).
    #[cfg(target_arch = "wasm32")]
    gs_worker: Option<GsLink>,
    /// `setGsWorker`'s `send` and `fetch` (see `install_fetch`).
    #[cfg(target_arch = "wasm32")]
    fetch_vram: Option<(js_sys::Function, js_sys::Function)>,
    /// How many times the GS moved on (frames, states loaded, resets), and
    /// that count when `readGs` last read it (see `drawHere`).
    #[cfg(target_arch = "wasm32")]
    gs_moves: (u32, Option<u32>),
    /// With the IOP in another worker (`splitIop`): what stayed here of
    /// its side (the disc, memory cards).
    iop_host: Option<texel_ps2::IopMachine>,
}

/// The emulation worker's end of a `GsWorker`: `send(bytes)` posts it one
/// message of the stream (a view of this module's memory: copied at once),
/// `read()` gives a promise of its GIF's and GS's state, after what was
/// sent (`GsWorker::read_state`). The GIF here forwards what it receives
/// (`Gif::set_forward`): the GS worker's GIF and GS do the work.
#[cfg(target_arch = "wasm32")]
struct GsLink {
    send: js_sys::Function,
    /// None for a link that only sends (`install_fetch`).
    read: Option<js_sys::Function>,
    /// The message being made, kept for its room.
    out: Vec<u8>,
}

/// The messages to a `GsWorker`: their first byte.
#[cfg(target_arch = "wasm32")]
const GS_FRAME: u8 = 0;
#[cfg(target_arch = "wasm32")]
const GS_RESTORE: u8 = 1;
#[cfg(target_arch = "wasm32")]
const GS_CLEAR: u8 = 2;

/// A GIF's and GS's state, as `GS_RESTORE` and `GsWorker::read_state` carry
/// it: the length of `Ps2::gs_state`'s bytes (u32), those, GS memory and the
/// CLUT (little-endian words).
#[cfg(target_arch = "wasm32")]
fn gs_state_message(gif: &texel_ps2::gif::Gif, gs: &texel_ps2::gs::Gs, out: &mut Vec<u8>) {
    let state = Ps2::gs_state(gif, gs);
    out.extend_from_slice(&(state.len() as u32).to_le_bytes());
    out.extend_from_slice(&state);
    for w in gs.mem.words.iter().chain(gs.clut()) {
        out.extend_from_slice(&w.to_le_bytes());
    }
}

/// `gs_state_message`'s bytes with GS memory and the CLUT read back from
/// `gpu`: a promise of them.
#[cfg(target_arch = "wasm32")]
fn gs_state_read(gif: &texel_ps2::gif::Gif, gs: &texel_ps2::gs::Gs, gpu: &texel_ps2_gpu::GpuGs) -> js_sys::Promise {
    let read = gpu.read_state();
    let state = Ps2::gs_state(gif, gs);
    wasm_bindgen_futures::future_to_promise(async move {
        let (vram, clut) = read.await;
        let mut bytes = Vec::with_capacity(4 + state.len() + 4 * (vram.len() + clut.len()));
        bytes.extend_from_slice(&(state.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&state);
        for w in vram.iter().chain(&clut) {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        Ok(js_sys::Uint8Array::from(&bytes[..]).into())
    })
}

/// `gs_state_message`'s parts: the state's bytes, GS memory, the CLUT.
#[cfg(target_arch = "wasm32")]
fn split_gs_state(bytes: &[u8]) -> Option<(&[u8], Vec<u32>, Vec<u32>)> {
    let (n, rest) = bytes.split_first_chunk::<4>()?;
    let (state, rest) = rest.split_at_checked(u32::from_le_bytes(*n) as usize)?;
    let words: Vec<u32> = rest.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).collect();
    let (vram, clut) = words.split_at(words.len().checked_sub(256)?);
    Some((state, vram.to_vec(), clut.to_vec()))
}

#[cfg(target_arch = "wasm32")]
impl GsLink {
    fn send(&self) {
        // A view, as `JsVu1::send`'s: the JavaScript side copies it before
        // anything runs here again.
        let memory: js_sys::WebAssembly::Memory = wasm_bindgen::memory().unchecked_into();
        let view = js_sys::Uint8Array::new_with_byte_offset_and_length(
            &memory.buffer(),
            self.out.as_ptr() as usize as u32,
            self.out.len() as u32,
        );
        self.send
            .call1(&JsValue::NULL, &view)
            .expect("the GS worker took no message");
    }

    /// The frame: the display's registers, then what the GIF received
    /// (taken).
    fn frame(&mut self, gif: &mut texel_ps2::gif::Gif, gs: &texel_ps2::gs::Gs) {
        self.out.clear();
        self.out.push(GS_FRAME);
        for r in gs.privileged.regs {
            self.out.extend_from_slice(&r.to_le_bytes());
        }
        gif.forward_to(&mut self.out);
        self.send();
    }

    /// The GIF's and GS's state (`gs_state_message`), from a state loaded
    /// or the machine as it is.
    fn restore(&mut self, gif: &texel_ps2::gif::Gif, gs: &texel_ps2::gs::Gs) {
        self.out.clear();
        self.out.push(GS_RESTORE);
        gs_state_message(gif, gs, &mut self.out);
        self.send();
    }

    fn clear(&mut self) {
        self.out.clear();
        self.out.push(GS_CLEAR);
        self.send();
    }
}

#[wasm_bindgen]
impl Ps2Emulator {
    #[wasm_bindgen(constructor)]
    pub fn new(bios: &[u8]) -> Result<Ps2Emulator, JsError> {
        if texel_ps2::bios::identify(bios).is_none() {
            return Err(JsError::new("not a PlayStation 2 BIOS"));
        }
        Ok(Self {
            // (Before the rest.)
            room: Vec::with_capacity(ROOM),
            ps2: Ps2::new(bios),
            bios: bios.to_vec(),
            frame: Vec::new(),
            size: (0, 0),
            compiler: false,
            vu_compiler: false,
            audio: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            gpu: None,
            #[cfg(target_arch = "wasm32")]
            gs_worker: None,
            #[cfg(target_arch = "wasm32")]
            fetch_vram: None,
            #[cfg(target_arch = "wasm32")]
            gs_moves: (0, None),
            iop_host: None,
        })
    }

    /// Runs the IOP's side in another worker from now on (an `IopWorker`
    /// made from the bytes returned): `send(bytes)` hands it an epoch's
    /// message (a view of this module's memory: to copy at once),
    /// `receive()` waits for its reply (a Uint8Array), `access(bytes)` asks
    /// it for the EE's reach into its side and waits for the answer.
    #[wasm_bindgen(js_name = splitIop)]
    pub fn split_iop(
        &mut self,
        send: js_sys::Function,
        receive: js_sys::Function,
        access: js_sys::Function,
    ) -> Vec<u8> {
        self.ps2.settle();
        let machine = self.ps2.split_iop();
        let (bytes, host) = machine.to_bytes(&self.bios);
        self.iop_host = Some(host);
        self.ps2.bus.iop_link = Some(Box::new(JsIop { send, receive, access }));
        bytes
    }

    /// Draws on the GPU in another worker from now on (see `GsWorker`):
    /// `send(bytes)` hands it a message (a Uint8Array viewing this module's
    /// memory: to copy at once), `read()` returns a promise of its GS memory
    /// and CLUT (a Uint8Array) once it has drawn what was sent; `fetch()`
    /// waits for its GS memory, for the game to read (a Uint8Array; null
    /// when it cannot be had). Without `fetch`, games read nothing back.
    /// Also while a game runs, drawing in software until then: from the
    /// machine as it is. VU1 then runs here until `setVu1Worker`.
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen(js_name = setGsWorker)]
    pub fn set_gs_worker(&mut self, send: js_sys::Function, read: js_sys::Function, fetch: Option<js_sys::Function>) {
        self.vu1_here();
        self.ps2.bus.gs.rendering = texel_ps2::gs::Rendering::Stream;
        self.ps2.bus.gs.clear_commands();
        self.ps2.bus.gif.set_forward(true);
        self.fetch_vram = fetch.map(|f| (send.clone(), f));
        self.install_fetch();
        let mut link = GsLink {
            send,
            read: Some(read),
            out: Vec::new(),
        };
        // From the machine as it is.
        link.restore(&self.ps2.bus.gif, &self.ps2.bus.gs);
        // The display's registers, to show the picture before the next frame.
        link.frame(&mut self.ps2.bus.gif, &self.ps2.bus.gs);
        self.gs_worker = Some(link);
    }

    /// The GS on the GPU (here or in its worker): a promise of its GIF's and
    /// GS's state, for `drawHere`.
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen(js_name = readGs)]
    pub fn read_gs(&mut self) -> Result<js_sys::Promise, JsValue> {
        // VU1's queued work first (its drawing too).
        self.ps2.settle();
        self.gs_moves.1 = Some(self.gs_moves.0);
        if let Some(link) = &mut self.gs_worker {
            link.frame(&mut self.ps2.bus.gif, &self.ps2.bus.gs);
            let read = link.read.as_ref().ok_or("no way to read the GS worker's state")?;
            return Ok(js_sys::Promise::from(read.call0(&JsValue::NULL)?));
        }
        let gpu = self.gpu.as_mut().ok_or("the GS is not on the GPU")?;
        gpu.submit(self.ps2.bus.gs.recorded());
        self.ps2.bus.gs.clear_commands();
        Ok(gs_state_read(&self.ps2.bus.gif, &self.ps2.bus.gs, gpu))
    }

    /// The GS on the GPU: draws in software here from now on, from `state`
    /// (`readGs`'s), a game running or not. Returns false, changing nothing,
    /// when the GS moved on since that was read (a frame, a state loaded):
    /// to read again. VU1 then runs here until `setVu1Worker`.
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen(js_name = drawHere)]
    pub fn draw_here(&mut self, state: &[u8]) -> Result<bool, JsError> {
        if self.gs_moves.1.take() != Some(self.gs_moves.0) {
            return Ok(false);
        }
        let (state, vram, clut) = split_gs_state(state).ok_or_else(|| JsError::new("a bad state from the GS"))?;
        let (gif, mut gs) = Ps2::read_gs_state(state).map_err(|e| JsError::new(&e))?;
        if gs.mem.words.len() != vram.len() {
            return Err(JsError::new("the GS memory has the wrong size"));
        }
        self.vu1_here();
        self.gpu = None;
        self.gs_worker = None;
        self.fetch_vram = None;
        self.ps2.bus.fetch_vram = None;
        // The display's registers and the interrupt are this side's.
        let b = &mut self.ps2.bus;
        gs.privileged = std::mem::take(&mut b.gs.privileged);
        gs.irq = b.gs.irq;
        gs.mem.words.copy_from_slice(&vram);
        gs.set_clut(&clut);
        gs.rendering = Rendering::Software;
        b.gif = gif;
        b.gs = gs;
        b.vu1q.set_backend(None, &b.vu1, &b.gif, &b.vif1);
        // The picture, to show before the next frame.
        self.size = b.gs.display(&mut self.frame);
        Ok(true)
    }

    /// With the GS on the GPU, showing pictures on `canvas` (which must have
    /// no context yet): fails without WebGPU.
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen(js_name = withGpu)]
    pub async fn with_gpu(
        bios: Vec<u8>,
        canvas: web_sys::OffscreenCanvas,
        copied: Option<bool>,
    ) -> Result<Ps2Emulator, JsError> {
        let mut emu = Self::new(&bios)?;
        let mut gpu = texel_ps2_gpu::GpuGs::with_surface(
            texel_ps2_gpu::wgpu::SurfaceTarget::OffscreenCanvas(canvas),
            canvas_format(copied),
        )
        .await
        .map_err(|e| JsError::new(&e))?;
        gpu.staged = firefox();
        emu.ps2.bus.gs.rendering = Rendering::Stream;
        emu.gpu = Some(gpu);
        Ok(emu)
    }

    /// Compiles the EE's code to WebAssembly as it runs (`true`), or
    /// interprets it all (`false`). Fails where WebAssembly modules cannot
    /// be made at run time.
    #[wasm_bindgen(js_name = setCompiler)]
    pub fn set_compiler(&mut self, on: bool) -> Result<(), JsError> {
        self.compiler = on;
        self.ps2.ee.jit = None;
        self.ps2.ee.waits.on = on;
        self.ps2.iop_waits.on = on;
        self.ps2.iop_jit = None;
        drop(std::mem::take(&mut self.room));
        #[cfg(target_arch = "wasm32")]
        if on {
            let backend = jit::WebBackend::new().map_err(|e| JsError::new(&format!("{e:?}")))?;
            self.ps2.ee.jit = Some(Box::new(texel_ps2::ee::jit::Jit::new(Box::new(backend))));
            // The IOP's code too (the PlayStation's compiler).
            let backend = jit::WebBackend::new().map_err(|e| JsError::new(&format!("{e:?}")))?;
            self.ps2.iop_jit = Some(Box::new(texel_ps2::ps1::jit::Jit::new(Box::new(backend))));
        }
        Ok(())
    }

    /// Compiles the VUs' microprograms to WebAssembly (`true`), or
    /// interprets them (`false`). Fails where WebAssembly modules cannot be
    /// made at run time.
    #[wasm_bindgen(js_name = setVuCompiler)]
    pub fn set_vu_compiler(&mut self, on: bool) -> Result<(), JsError> {
        self.vu_compiler = on;
        self.ps2.bus.vu0.jit = None;
        self.ps2.bus.vu1.jit = None;
        #[cfg(target_arch = "wasm32")]
        if on {
            for vu in [&mut self.ps2.bus.vu0, &mut self.ps2.bus.vu1] {
                let backend = jit::WebBackend::new().map_err(|e| JsError::new(&format!("{e:?}")))?;
                vu.jit = Some(Box::new(texel_ps2::vu_jit::VuJit::new(Box::new(backend))));
            }
        }
        Ok(())
    }

    /// Runs VU1 in another worker from now on: `send(batch)` hands it a
    /// batch of operations (a Uint8Array), `wait()` waits for those sent
    /// to have run and returns what they recorded, `wait(upto)` for the
    /// first `upto` only, returning nothing (see `vu1-pipe.ts`).
    /// `direct`: VU1's worker sends its GIF data to the GS worker itself
    /// (`Vu1Worker::setSplit`), which needs one (`setGsWorker` first).
    #[wasm_bindgen(js_name = setVu1Worker)]
    pub fn set_vu1_worker(&mut self, send: js_sys::Function, wait: js_sys::Function, direct: Option<bool>) {
        self.ps2.settle();
        let b = &mut self.ps2.bus;
        b.vu1q.take_backend();
        let direct = direct.unwrap_or(false) && b.gif.forwards();
        let backend = JsVu1 {
            send,
            wait,
            direct,
            sent: 0,
            given: 0,
            before: [0; texel_ps2::vu1q::BEHIND],
        };
        b.vu1q.set_backend(Some(Box::new(backend)), &b.vu1, &b.gif, &b.vif1);
    }

    /// What the VUs' compiler did, for diagnostics.
    #[wasm_bindgen(js_name = vuCompilerStats)]
    pub fn vu_compiler_stats(&self) -> String {
        let stats = |vu: &texel_ps2::vu::Vu| vu.jit.as_ref().map_or("off".to_owned(), |j| format!("{:?}", j.stats));
        format!(
            "VU0 {}; VU1 {}; VU1 queue {:?}",
            stats(&self.ps2.bus.vu0),
            stats(&self.ps2.bus.vu1),
            self.ps2.bus.vu1q.stats
        )
    }

    /// What the compiler did, for diagnostics.
    #[wasm_bindgen(js_name = compilerStats)]
    pub fn compiler_stats(&self) -> String {
        match (&self.ps2.ee.jit, &self.ps2.iop_jit) {
            (Some(j), Some(i)) => format!("{:?}; IOP {:?}", j.stats, i.stats),
            (Some(j), None) => format!("{:?}", j.stats),
            _ => "off".into(),
        }
    }

    /// A hash of the EE's registers and memory and of the GS memory: equal
    /// on two runs when they went the same way.
    #[wasm_bindgen(js_name = stateHash)]
    pub fn state_hash(&mut self) -> String {
        // VU1's work done, wherever it runs.
        self.ps2.settle();
        // FNV-1a, 64 bits.
        let mut h: u64 = 0xCBF2_9CE4_8422_2325;
        let mut eat = |bytes: &[u8]| {
            for &b in bytes {
                h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3);
            }
        };
        let ee = &self.ps2.ee;
        for r in ee.gpr {
            eat(&r.to_le_bytes());
        }
        eat(&ee.pc.to_le_bytes());
        eat(&ee.cycles.to_le_bytes());
        eat(&self.ps2.bus.ram);
        for w in &self.ps2.bus.gs.mem.words {
            eat(&w.to_le_bytes());
        }
        // The vector units: registers, flags, data memory.
        for vu in [&self.ps2.bus.vu0, &self.ps2.bus.vu1] {
            for r in vu.vf.iter().flatten() {
                eat(&r.to_le_bytes());
            }
            for r in vu.vi {
                eat(&r.to_le_bytes());
            }
            for r in vu
                .acc
                .iter()
                .chain([&vu.q, &vu.p, &vu.i, &vu.r, &vu.mac, &vu.status, &vu.clip])
            {
                eat(&r.to_le_bytes());
            }
            eat(&vu.data);
        }
        format!("{h:016x}")
    }

    /// A checksum of the machine, for netplay's members to compare: the
    /// EE's registers and memory, the vector units' state; not the GS's
    /// memory (drawn elsewhere on some members, and only output). A few
    /// milliseconds: words, not bytes.
    #[wasm_bindgen(js_name = stateChecksum)]
    pub fn state_checksum(&mut self) -> u32 {
        self.ps2.checksum()
    }

    /// The memory card's image in slot `slot` (0 or 1), if one is in.
    #[wasm_bindgen(js_name = memoryCard)]
    pub fn memory_card(&self, slot: usize) -> Option<Vec<u8>> {
        Some(self.ps2.bus.iop.sio2.cards.get(slot)?.as_ref()?.data.clone())
    }

    /// Diagnostics, VU1 here (no VU1 worker): each compiled VU run is run
    /// again interpreted, on a copy (`Vu::shadow`).
    #[wasm_bindgen(js_name = setVuShadow)]
    pub fn set_vu_shadow(&mut self, on: bool) {
        self.ps2.bus.vu0.shadow = on.then(Vec::new);
        self.ps2.bus.vu1.shadow = on.then(Vec::new);
    }

    /// What the shadow found: one line per run that ended apart.
    #[wasm_bindgen(js_name = vuShadowReport)]
    pub fn vu_shadow_report(&self) -> String {
        let found = |vu: &texel_ps2::vu::Vu| {
            let runs = vu.shadow.as_deref().unwrap_or_default();
            runs.iter()
                .map(|(d, _)| format!("VU{}: {d}\n", vu.index))
                .collect::<String>()
        };
        found(&self.ps2.bus.vu0) + &found(&self.ps2.bus.vu1)
    }

    /// The VU as the shadow's `n`th finding started (`Vu::snapshot`), for
    /// `vuReplay`.
    #[wasm_bindgen(js_name = vuShadowCase)]
    pub fn vu_shadow_case(&self, n: usize) -> Option<Vec<u8>> {
        let found = self.ps2.bus.vu1.shadow.as_deref()?;
        found.get(n).map(|(_, b)| b.clone())
    }

    /// VU1 instructions run since the start (diagnostics).
    #[wasm_bindgen(js_name = vu1Steps)]
    pub fn vu1_steps(&self) -> f64 {
        self.ps2.bus.vu1.steps as f64
    }

    /// With the GS on the GPU: the batches of primitives it dispatched and
    /// the primitives in them so far, for diagnostics.
    #[wasm_bindgen(getter, js_name = gpuStats)]
    pub fn gpu_stats(&self) -> Option<Vec<f64>> {
        #[cfg(target_arch = "wasm32")]
        if let Some(gpu) = &self.gpu {
            let e = gpu.ended;
            return Some(vec![
                gpu.batches as f64,
                gpu.primitives as f64,
                e[0] as f64,
                e[1] as f64,
                e[2] as f64,
                e[3] as f64,
            ]);
        }
        None
    }

    /// The GPU's name, when the GS is on it (empty when the browser does
    /// not tell).
    #[wasm_bindgen(getter)]
    pub fn renderer(&self) -> Option<String> {
        #[cfg(target_arch = "wasm32")]
        if let Some(gpu) = &self.gpu {
            return Some(gpu.adapter.clone());
        }
        None
    }

    /// Saves the machine's state (not the BIOS, the disc or the memory
    /// cards): a promise of its bytes (the GS memory is read back from the
    /// GPU when it draws there).
    #[wasm_bindgen(js_name = saveState)]
    pub fn save_state(&mut self) -> js_sys::Promise {
        // VU1's queued work first (its drawing too, to the GPU).
        self.ps2.settle();
        #[cfg(target_arch = "wasm32")]
        if let Some(link) = &mut self.gs_worker {
            link.frame(&mut self.ps2.bus.gif, &self.ps2.bus.gs);
            let core = self.ps2.save_core();
            let read = match &link.read {
                Some(read) => read.call0(&JsValue::NULL),
                None => Err(JsError::new("no way to read the GS worker's state").into()),
            };
            return wasm_bindgen_futures::future_to_promise(async move {
                let bytes = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::from(read?)).await?;
                let bytes = js_sys::Uint8Array::from(bytes).to_vec();
                let (state, vram, clut) =
                    split_gs_state(&bytes).ok_or_else(|| JsError::new("a bad state from the GS worker"))?;
                let core = Ps2::with_gs_state(&core, state).map_err(|e| JsError::new(&e))?;
                Ok(js_sys::Uint8Array::from(&Ps2::pack_state(&core, &vram, &clut)[..]).into())
            });
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(gpu) = &mut self.gpu {
            gpu.submit(self.ps2.bus.gs.recorded());
            self.ps2.bus.gs.clear_commands();
            let core = self.ps2.save_core();
            let read = gpu.read_state();
            return wasm_bindgen_futures::future_to_promise(async move {
                let (vram, clut) = read.await;
                Ok(js_sys::Uint8Array::from(&Ps2::pack_state(&core, &vram, &clut)[..]).into())
            });
        }
        let state: JsValue = js_sys::Uint8Array::from(&self.ps2.save_state()[..]).into();
        js_sys::Promise::resolve(&state)
    }

    /// Restores a state saved with `saveState`, with the same BIOS (the
    /// disc and memory cards stay as they are).
    #[wasm_bindgen(js_name = loadState)]
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), JsError> {
        self.ps2.load_state(data).map_err(|e| JsError::new(&e))?;
        self.audio.clear();
        #[cfg(target_arch = "wasm32")]
        self.gs_moved();
        // Fresh blocks for the restored memory, and programs.
        self.set_compiler(self.compiler)?;
        self.set_vu_compiler(self.vu_compiler)?;
        #[cfg(target_arch = "wasm32")]
        if let Some(gpu) = &mut self.gpu {
            gpu.restore(&self.ps2.bus.gs.mem.words, self.ps2.bus.gs.clut());
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(link) = &mut self.gs_worker {
            self.ps2.bus.gs.rendering = texel_ps2::gs::Rendering::Stream;
            link.restore(&self.ps2.bus.gif, &self.ps2.bus.gs);
        }
        Ok(())
    }

    /// Puts a game's disc in the drive (`files`: its files' names and
    /// sizes, `read`: `(file, offset, length) => Uint8Array`), and boots it
    /// directly. Returns its executable's path.
    #[wasm_bindgen(js_name = insertDisc)]
    pub fn insert_disc(
        &mut self,
        cue: Option<String>,
        names: Vec<String>,
        sizes: Vec<f64>,
        read: js_sys::Function,
    ) -> Result<String, JsError> {
        let disc = texel_web_disc::open(cue, &names, &sizes, read)?;
        let cnf = self.ps2.insert_disc(disc, true).map_err(|e| JsError::new(&e))?;
        Ok(cnf.boot)
    }

    /// Puts a memory card in slot `slot` (0 or 1): its image (8 MiB and its
    /// ECC), or a fresh, unformatted card.
    #[wasm_bindgen(js_name = insertMemoryCard)]
    pub fn insert_memory_card(&mut self, slot: usize, data: Option<Vec<u8>>) {
        if let Some(s) = self.ps2.bus.iop.sio2.cards.get_mut(slot) {
            *s = Some(Box::new(texel_ps2::memcard::MemoryCard::new(data.as_deref())));
        }
    }

    /// The memory card's image, if it was written since the last call.
    #[wasm_bindgen(js_name = takeWrittenMemoryCard)]
    pub fn take_written_memory_card(&mut self, slot: usize) -> Option<Vec<u8>> {
        let card = self.ps2.bus.iop.sio2.cards.get_mut(slot)?.as_mut()?;
        card.take_written().map(<[u8]>::to_vec)
    }

    pub fn reset(&mut self) {
        #[cfg(target_arch = "wasm32")]
        self.gs_moved();
        let rendering = self.ps2.bus.gs.rendering;
        let disc = self.ps2.bus.iop.cdvd.disc.take();
        let cards = std::mem::take(&mut self.ps2.bus.iop.sio2.cards);
        let vu1 = self.ps2.bus.vu1q.take_backend();
        self.ps2.ee.jit = None;
        self.room = Vec::with_capacity(ROOM);
        self.ps2 = Ps2::new(&self.bios);
        let b = &mut self.ps2.bus;
        b.vu1q.set_backend(vu1, &b.vu1, &b.gif, &b.vif1);
        self.ps2.bus.iop.sio2.cards = cards;
        // The same disc, booted again.
        if let Some(d) = disc {
            let _ = self.ps2.insert_disc(d.medium, true);
        }
        self.ps2.bus.gs.rendering = rendering;
        #[cfg(target_arch = "wasm32")]
        self.ps2.bus.gif.set_forward(self.gs_worker.is_some());
        #[cfg(target_arch = "wasm32")]
        self.install_fetch();
        // Fresh blocks for the fresh memory.
        let _ = self.set_compiler(self.compiler);
        #[cfg(target_arch = "wasm32")]
        if let Some(gpu) = &mut self.gpu {
            gpu.clear();
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(link) = &mut self.gs_worker {
            link.clear();
        }
    }

    /// Runs a frame's worth of time (1/60 s, or 1/50 s once the game sets
    /// PAL timing), then reads the picture out (in software) or sends the
    /// frame's drawing to the GPU.
    #[wasm_bindgen(js_name = runFrame)]
    pub fn run_frame(&mut self) {
        #[cfg(target_arch = "wasm32")]
        self.gs_moved();
        // Those compiled since the last frame.
        if let Some(jit) = &mut self.ps2.ee.jit {
            jit.take_ready();
        }
        self.ps2.run(self.ps2.bus.frame_cycles());
        // The blocks compiled in the frame go to the browser.
        if let Some(jit) = &mut self.ps2.ee.jit {
            jit.end_frame();
        }
        if let Some(jit) = &mut self.ps2.iop_jit {
            jit.end_frame();
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(gpu) = &mut self.gpu {
            gpu.submit(self.ps2.bus.gs.recorded());
            self.ps2.bus.gs.clear_commands();
            let (w, h) = texel_ps2_gpu::GpuGs::display_size(&self.ps2.bus.gs.privileged);
            self.size = (w as usize, h as usize);
            return;
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(link) = &mut self.gs_worker {
            link.frame(&mut self.ps2.bus.gif, &self.ps2.bus.gs);
            let (w, h) = texel_ps2_gpu::GpuGs::display_size(&self.ps2.bus.gs.privileged);
            self.size = (w as usize, h as usize);
            return;
        }
        self.size = self.ps2.bus.gs.display(&mut self.frame);
    }

    /// With the GS on the GPU: shows the last frame on the canvas, sized
    /// `width`×`height` (bilinear when `smooth`), with a half hidden
    /// (netplay's split screen: 1 top, 2 bottom, 3 left, 4 right; 0 none).
    pub fn present(&mut self, width: u32, height: u32, smooth: bool, hidden: u32) {
        #[cfg(target_arch = "wasm32")]
        if let Some(gpu) = &mut self.gpu {
            gpu.present(&self.ps2.bus.gs.privileged, width, height, smooth, hidden);
        }
        let _ = (width, height, smooth, hidden);
    }

    #[wasm_bindgen(getter, js_name = frameWidth)]
    pub fn frame_width(&self) -> usize {
        self.size.0
    }

    #[wasm_bindgen(getter, js_name = frameHeight)]
    pub fn frame_height(&self) -> usize {
        self.size.1
    }

    /// The last frame, RGBA (software GS only: empty on the GPU).
    pub fn frame(&self) -> js_sys::Uint8ClampedArray {
        let len = (self.size.0 * self.size.1 * 4).min(self.frame.len());
        js_sys::Uint8ClampedArray::from(&self.frame[..len])
    }

    /// Draws nothing from now on (software GS only): for measuring the
    /// rest of the console.
    #[wasm_bindgen(js_name = disableGraphics)]
    pub fn disable_graphics(&mut self) {
        self.ps2.bus.gs.rendering = texel_ps2::gs::Rendering::Off;
    }

    /// The sound since the last call: interleaved stereo at 48 kHz.
    #[wasm_bindgen(js_name = takeAudio)]
    pub fn take_audio(&mut self) -> js_sys::Int16Array {
        self.audio.clear();
        self.ps2.bus.iop.spu2.drain_output(&mut self.audio);
        js_sys::Int16Array::from(&self.audio[..])
    }

    /// Whether the game runs at PAL timing (frames paced at 50 a second).
    #[wasm_bindgen(getter, js_name = isPal)]
    pub fn is_pal(&self) -> bool {
        self.ps2.bus.pal()
    }

    #[wasm_bindgen(js_name = setResolutionScale)]
    pub fn set_resolution_scale(&mut self, _scale: usize) {}

    #[wasm_bindgen(js_name = setButtons)]
    pub fn set_buttons(&mut self, port: usize, pressed: u16) {
        if let Some(pad) = self.ps2.bus.iop.sio2.pads.get_mut(port) {
            pad.buttons = pressed;
        }
    }

    /// SingStar's microphones plugged into the first USB port, or out.
    #[wasm_bindgen(js_name = plugMicrophones)]
    pub fn plug_microphones(&mut self, on: bool) {
        self.ps2.plug_microphones(on);
    }

    /// The microphones' samples since the last call: interleaved left
    /// (the first player's) and right (the second's), taken at `rate`.
    #[wasm_bindgen(js_name = microphoneSamples)]
    pub fn microphone_samples(&mut self, rate: u32, samples: &[i16]) {
        let frames = samples.as_chunks::<2>().0.to_vec();
        self.ps2.microphone_samples(rate, frames);
    }

    #[wasm_bindgen(js_name = setAxes)]
    pub fn set_axes(&mut self, port: usize, lx: u8, ly: u8, rx: u8, ry: u8) {
        if let Some(pad) = self.ps2.bus.iop.sio2.pads.get_mut(port) {
            pad.axes = [lx, ly, rx, ry];
        }
    }

    #[wasm_bindgen(js_name = pressAnalogButton)]
    pub fn press_analog_button(&mut self, port: usize) -> bool {
        match self.ps2.bus.iop.sio2.pads.get_mut(port) {
            Some(pad) => {
                pad.press_analog_button();
                pad.analog
            }
            None => false,
        }
    }

    #[wasm_bindgen(js_name = isAnalog)]
    pub fn is_analog(&self, port: usize) -> bool {
        self.ps2.bus.iop.sio2.pads.get(port).is_some_and(|p| p.analog)
    }

    /// Small motor (high byte) and large (low byte).
    pub fn rumble(&self, port: usize) -> u16 {
        self.ps2
            .bus
            .iop
            .sio2
            .pads
            .get(port)
            .map_or(0, |p| u16::from(p.rumble.0) << 8 | u16::from(p.rumble.1))
    }

    /// The BIOS, as the player shows it.
    #[wasm_bindgen(js_name = biosInfo)]
    pub fn bios_info(&self) -> String {
        match texel_ps2::bios::identify(&self.bios) {
            Some(i) => format!("PlayStation 2 BIOS {} ({}, {})", i.version, i.date, i.region.as_str()),
            None => String::new(),
        }
    }
}

/// VU1 in another worker, through the functions given to `setVu1Worker`.
struct JsVu1 {
    send: js_sys::Function,
    wait: js_sys::Function,
    /// VU1's worker sends its GIF data to the GS worker itself: the
    /// records say where it goes (`rec::VU1`), from the batches sent and
    /// those placed (counted from 1).
    direct: bool,
    sent: u32,
    given: u32,
    /// Those sent as of the last calls to `catch_up`, the oldest first.
    before: [u32; texel_ps2::vu1q::BEHIND],
}

impl texel_ps2::vu1q::Vu1Backend for JsVu1 {
    fn send(&mut self, batch: &mut Vec<u8>) {
        // A view of this module's memory where the batch is, not a copy
        // (an address and a length, as the pictures: no unsafe code):
        // `Vu1Link.send` copies it into the pipe at once and runs no
        // WebAssembly meanwhile (its wait for room drains records in
        // JavaScript), so the memory can neither grow (detaching the view)
        // nor change under it.
        let memory: js_sys::WebAssembly::Memory = wasm_bindgen::memory().unchecked_into();
        let view = js_sys::Uint8Array::new_with_byte_offset_and_length(
            &memory.buffer(),
            batch.as_ptr() as usize as u32,
            batch.len() as u32,
        );
        self.send
            .call1(&JsValue::NULL, &view)
            .expect("VU1's worker took no batch");
        self.sent = self.sent.wrapping_add(1);
    }

    fn wait(&mut self) -> Vec<u8> {
        let records = self.wait.call0(&JsValue::NULL).expect("VU1's worker gave no records");
        // A Uint8Array already (`Vu1Link.wait`): copied once, into this
        // module's memory (`Uint8Array::new` would copy it in JavaScript
        // first).
        let mut records = records.unchecked_into::<js_sys::Uint8Array>().to_vec();
        if self.direct && self.sent != self.given {
            texel_ps2::vu1q::mark_vu1(&mut records, self.given.wrapping_add(1), self.sent);
            self.given = self.sent;
        }
        records
    }

    fn places(&self) -> bool {
        self.direct
    }

    fn place(&mut self) -> Option<(u32, u32)> {
        let first = self.given.wrapping_add(1);
        let placed = self.direct && self.sent != self.given;
        self.given = self.sent;
        placed.then_some((first, self.sent))
    }

    fn catch_up(&mut self) {
        let upto = self.before[0];
        self.before.rotate_left(1);
        self.before[texel_ps2::vu1q::BEHIND - 1] = self.sent;
        self.wait
            .call1(&JsValue::NULL, &JsValue::from(upto))
            .expect("VU1's worker stopped");
    }

    fn dropped(&mut self) {
        self.given = self.sent;
    }
}

/// The IOP's side in another worker, through the functions given to
/// `splitIop`.
struct JsIop {
    send: js_sys::Function,
    receive: js_sys::Function,
    access: js_sys::Function,
}

impl texel_ps2::IopLink for JsIop {
    fn send(&mut self, msg: &texel_ps2::sif::ToIop) {
        let bytes = msg.to_bytes();
        self.send
            .call1(&JsValue::NULL, &memory_view(&bytes))
            .expect("the IOP's worker took no message");
    }

    fn receive(&mut self) -> texel_ps2::sif::ToEe {
        let reply = self
            .receive
            .call0(&JsValue::NULL)
            .expect("the IOP's worker gave no reply");
        let reply = reply.unchecked_into::<js_sys::Uint8Array>().to_vec();
        texel_ps2::sif::ToEe::from_bytes(&reply).expect("a bad reply from the IOP's worker")
    }

    fn access(&mut self, access: texel_ps2::sif::Access) -> u128 {
        let bytes = access.to_bytes();
        let answer = self
            .access
            .call1(&JsValue::NULL, &memory_view(&bytes))
            .expect("the IOP's worker gave no answer");
        let answer = answer.unchecked_into::<js_sys::Uint8Array>().to_vec();
        let mut v = [0u8; 16];
        let n = answer.len().min(16);
        v[..n].copy_from_slice(&answer[..n]);
        u128::from_le_bytes(v)
    }
}

/// The IOP's side for another worker (see `Ps2Emulator::splitIop`): runs
/// each epoch's message, returning its reply.
#[wasm_bindgen]
pub struct IopWorker {
    machine: texel_ps2::IopMachine,
    epochs: u32,
    reply: Vec<u8>,
    audio: Vec<i16>,
}

#[wasm_bindgen]
impl IopWorker {
    /// From `splitIop`'s bytes, with the same BIOS.
    #[wasm_bindgen(constructor)]
    pub fn new(bios: &[u8], bytes: &[u8]) -> Result<IopWorker, JsError> {
        let machine = texel_ps2::IopMachine::from_bytes(bios, bytes, |_| {}).map_err(|e| JsError::new(&e))?;
        Ok(Self {
            machine,
            epochs: 0,
            reply: Vec::new(),
            audio: Vec::new(),
        })
    }

    /// The disc the machine was split with (as `Ps2Emulator::insertDisc`
    /// takes it), read from here.
    #[wasm_bindgen(js_name = putDisc)]
    pub fn put_disc(
        &mut self,
        cue: Option<String>,
        names: Vec<String>,
        sizes: Vec<f64>,
        read: js_sys::Function,
    ) -> Result<(), JsError> {
        let disc = texel_web_disc::open(cue, &names, &sizes, read)?;
        self.machine.put_disc(disc);
        Ok(())
    }

    /// Compiles the IOP's code (`true`), at once (this worker does not go
    /// back to its event loop), or interprets it.
    #[wasm_bindgen(js_name = setCompiler)]
    pub fn set_compiler(&mut self, on: bool) -> Result<(), JsError> {
        self.machine.jit = None;
        #[cfg(target_arch = "wasm32")]
        if on {
            let backend = jit::WebBackend::new_sync().map_err(|e| JsError::new(&format!("{e:?}")))?;
            self.machine.jit = Some(Box::new(texel_ps2::ps1::jit::Jit::new(Box::new(backend))));
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = on;
        Ok(())
    }

    /// Runs an epoch: its reply, as a view of this module's memory (valid
    /// until the next call: copied at once).
    pub fn epoch(&mut self, msg: &[u8]) -> Result<js_sys::Uint8Array, JsError> {
        let msg = texel_ps2::sif::ToIop::from_bytes(msg).map_err(|e| JsError::new(&e))?;
        let reply = self.machine.side().epoch(&msg);
        self.machine.bus.spu2.drain_output(&mut self.audio);
        // The blocks compiled go in now and then, as a frame's would.
        self.epochs = self.epochs.wrapping_add(1);
        if self.epochs.is_multiple_of(256)
            && let Some(jit) = &mut self.machine.jit
        {
            jit.end_frame();
        }
        self.reply = reply.to_bytes();
        Ok(memory_view(&self.reply))
    }

    /// The EE's reach into this side: its answer (16 bytes).
    pub fn access(&mut self, access: &[u8]) -> Result<Vec<u8>, JsError> {
        let access = texel_ps2::sif::Access::from_bytes(access).map_err(|e| JsError::new(&e))?;
        Ok(self.machine.side().access(access).to_le_bytes().to_vec())
    }

    /// Sound made since the last call (48 kHz, interleaved stereo).
    #[wasm_bindgen(js_name = takeAudio)]
    pub fn take_audio(&mut self) -> js_sys::Int16Array {
        let out = js_sys::Int16Array::from(&self.audio[..]);
        self.audio.clear();
        out
    }
}

/// A view of this module's memory where `bytes` are (an address and a
/// length, no unsafe code): valid while no WebAssembly runs (which could
/// grow the memory, detaching it, or change the bytes).
fn memory_view(bytes: &[u8]) -> js_sys::Uint8Array {
    let memory: js_sys::WebAssembly::Memory = wasm_bindgen::memory().unchecked_into();
    js_sys::Uint8Array::new_with_byte_offset_and_length(
        &memory.buffer(),
        bytes.as_ptr() as usize as u32,
        bytes.len() as u32,
    )
}

/// VU1 for another worker (see `Ps2Emulator::setVu1Worker`): runs the
/// batches of operations it is given, returning what they recorded.
#[wasm_bindgen]
pub struct Vu1Worker {
    engine: texel_ps2::vu1q::Vu1Engine,
    /// Where the next batch is copied to, straight from the pipe (`room`).
    input: Vec<u8>,
}

#[wasm_bindgen]
impl Vu1Worker {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Vu1Worker {
        Self {
            engine: Default::default(),
            input: Vec::new(),
        }
    }

    /// Compiles VU1's microprograms to WebAssembly (`true`), or interprets
    /// them, as `Ps2Emulator::setVuCompiler`.
    #[wasm_bindgen(js_name = setCompiler)]
    pub fn set_compiler(&mut self, on: bool) -> Result<(), JsError> {
        self.engine.vu.jit = None;
        #[cfg(target_arch = "wasm32")]
        if on {
            let backend = jit::WebBackend::new().map_err(|e| JsError::new(&format!("{e:?}")))?;
            self.engine.vu.jit = Some(Box::new(texel_ps2::vu_jit::VuJit::new(Box::new(backend))));
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = on;
        Ok(())
    }

    /// Runs a batch: what it recorded, as a view of this module's memory
    /// (no copy: `serve` copies it into the pipe at once, running nothing
    /// here meanwhile; valid until the next batch).
    pub fn process(&mut self, batch: &[u8]) -> js_sys::Uint8Array {
        let records = self.engine.process_in_place(batch);
        memory_view(records)
    }

    /// Room for a batch of `length` bytes, in this memory: the pipe copies
    /// it there, then `processRoom` runs it (one copy instead of two,
    /// megabytes a frame). Valid until the next call into this.
    pub fn room(&mut self, length: usize) -> js_sys::Uint8Array {
        if self.input.len() < length {
            self.input.resize(length, 0);
        }
        memory_view(&self.input[..length])
    }

    /// `process` for the batch `room` holds.
    #[wasm_bindgen(js_name = processRoom)]
    pub fn process_room(&mut self, length: usize) -> js_sys::Uint8Array {
        let records = self.engine.process_in_place(&self.input[..length]);
        memory_view(records)
    }

    /// The GIF data goes to the GS worker directly (`gsData`), not with the
    /// records (see `Ps2Emulator::setVu1Worker`'s `direct`).
    #[wasm_bindgen(js_name = setSplit)]
    pub fn set_split(&mut self, on: bool) {
        self.engine.set_split(on);
    }

    /// The last batch's GIF data (`setSplit`), as `process` gives its
    /// records: a view, valid until the next batch.
    #[wasm_bindgen(js_name = gsData)]
    pub fn gs_data(&self) -> js_sys::Uint8Array {
        memory_view(self.engine.gs_data())
    }

    /// What the compiler did, for diagnostics.
    #[wasm_bindgen(js_name = compilerStats)]
    pub fn compiler_stats(&self) -> String {
        self.engine
            .vu
            .jit
            .as_ref()
            .map_or("off".to_owned(), |j| format!("{:?}", j.stats))
    }
}

impl Default for Vu1Worker {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether this is Firefox (SpiderMonkey's own error type is there).
#[cfg(target_arch = "wasm32")]
fn firefox() -> bool {
    js_sys::Reflect::has(&js_sys::global(), &"InternalError".into()).unwrap_or(false)
}

/// The canvas's format: the browser's preferred one, or RGBA to have pictures
/// copied to the screen (canvas-format.ts).
#[cfg(target_arch = "wasm32")]
fn canvas_format(copied: Option<bool>) -> Option<texel_ps2_gpu::wgpu::TextureFormat> {
    (copied == Some(true)).then_some(texel_ps2_gpu::wgpu::TextureFormat::Rgba8Unorm)
}

#[cfg(target_arch = "wasm32")]
impl Ps2Emulator {
    /// The GS goes on from where `readGs` read it.
    fn gs_moved(&mut self) {
        self.gs_moves.0 = self.gs_moves.0.wrapping_add(1);
    }

    /// VU1's queued work done, and VU1 run here from now on: its worker
    /// sends its GIF data where the GS was.
    fn vu1_here(&mut self) {
        self.ps2.settle();
        let b = &mut self.ps2.bus;
        b.vu1q.take_backend();
        b.vu1q.set_backend(None, &b.vu1, &b.gif, &b.vif1);
    }

    /// The machine's way to the GS worker's memory (`Bus::fetch_vram`):
    /// what the frame has forwarded so far goes first.
    fn install_fetch(&mut self) {
        self.ps2.bus.fetch_vram = self.fetch_vram.clone().map(|(send, fetch)| {
            let mut link = GsLink {
                send,
                read: None,
                out: Vec::new(),
            };
            let f = move |gif: &mut texel_ps2::gif::Gif, gs: &texel_ps2::gs::Gs, first: u32, to: &mut [u32]| {
                link.frame(gif, gs);
                if to.is_empty() {
                    return true;
                }
                let Ok(memory) = fetch.call2(&JsValue::NULL, &first.into(), &(to.len() as u32).into()) else {
                    return false;
                };
                let Ok(memory) = memory.dyn_into::<js_sys::Uint8Array>() else {
                    return false;
                };
                if memory.length() as usize != 4 * to.len() {
                    return false;
                }
                let bytes = memory.to_vec();
                for (w, b) in to.iter_mut().zip(bytes.as_chunks::<4>().0) {
                    *w = u32::from_le_bytes(*b);
                }
                true
            };
            Box::new(f) as texel_ps2::bus::FetchVram
        });
    }
}

/// The GS on the GPU, in a worker of its own (see `Ps2Emulator::setGsWorker`):
/// draws each frame the emulation worker recorded, and shows the pictures on
/// its canvas.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub struct GsWorker {
    gpu: texel_ps2_gpu::GpuGs,
    /// The display's registers, as the last frame left them.
    privileged: texel_ps2::gs::Privileged,
    /// What the emulation worker's GIF received goes to these (the GS
    /// recording for the GPU).
    gif: texel_ps2::gif::Gif,
    gs: texel_ps2::gs::Gs,
    /// Gives the GIF data of VU1's worker's batches `first` to `upto`
    /// (`setVu1Source`).
    vu1: Option<js_sys::Function>,
}

/// Commands the GS worker gathers before it prepares them for the GPU: about
/// 130 bytes each, for a processor's second-level cache.
#[cfg(target_arch = "wasm32")]
const DRAWS_AT_ONCE: usize = 1024;

/// Pieces of so many commands the GPU is given at a time: it draws them
/// while the next ones are prepared, not after the whole frame.
#[cfg(target_arch = "wasm32")]
const PIECES_AT_ONCE: u32 = 4;

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
impl GsWorker {
    /// Where VU1's GIF data comes from when VU1's worker sends it here:
    /// `(first, upto) => Uint8Array`, the data of its batches `first` to
    /// `upto` (see `vu1q::rec::VU1`).
    #[wasm_bindgen(js_name = setVu1Source)]
    pub fn set_vu1_source(&mut self, source: js_sys::Function) {
        self.vu1 = Some(source);
    }

    /// On the GPU, showing pictures on `canvas` (which must have no context
    /// yet): fails without WebGPU.
    pub async fn create(canvas: web_sys::OffscreenCanvas, copied: Option<bool>) -> Result<GsWorker, JsError> {
        let mut gpu = texel_ps2_gpu::GpuGs::with_surface(
            texel_ps2_gpu::wgpu::SurfaceTarget::OffscreenCanvas(canvas),
            canvas_format(copied),
        )
        .await
        .map_err(|e| JsError::new(&e))?;
        gpu.staged = firefox();
        Ok(Self {
            gpu,
            privileged: Default::default(),
            gif: Default::default(),
            gs: Self::recording_gs(),
            vu1: None,
        })
    }

    fn recording_gs() -> texel_ps2::gs::Gs {
        let mut gs = texel_ps2::gs::Gs::default();
        gs.rendering = Rendering::Stream;
        gs
    }

    /// A message from the emulation worker (`GsLink`): a frame's GIF data,
    /// the GIF's and GS's state restored, or cleared.
    pub fn apply(&mut self, message: &[u8]) -> Result<(), JsError> {
        let bad = || JsError::new("not a message for the GS worker");
        let (&kind, rest) = message.split_first().ok_or_else(bad)?;
        match kind {
            GS_FRAME => {
                let (regs, stream) = rest.split_at_checked(16 * 8).ok_or_else(bad)?;
                for (r, b) in self.privileged.regs.iter_mut().zip(regs.as_chunks::<8>().0) {
                    *r = u64::from_le_bytes(*b);
                }
                let source = &self.vu1;
                let mut vu1 = |first: u32, upto: u32| -> Result<Vec<u8>, String> {
                    let f = source.as_ref().ok_or("VU1's data, from nowhere")?;
                    let data = f
                        .call2(&JsValue::NULL, &first.into(), &upto.into())
                        .map_err(|e| format!("VU1's data: {e:?}"))?;
                    // The batches' data, in parts (`Vu1Data::take`), copied
                    // once.
                    let parts: js_sys::Array = data.unchecked_into();
                    let parts: Vec<js_sys::Uint8Array> = parts.iter().map(JsCast::unchecked_into).collect();
                    let mut out = vec![0; parts.iter().map(|p| p.length() as usize).sum()];
                    let mut at = 0;
                    for p in &parts {
                        let n = p.length() as usize;
                        p.copy_to(&mut out[at..at + n]);
                        at += n;
                    }
                    Ok(out)
                };
                // The draws taken a few at a time, while they are in the
                // processor's cache.
                let gpu = &mut self.gpu;
                let mut fed = 0;
                let mut after = |gs: &mut texel_ps2::gs::Gs| {
                    if gs.pending() >= DRAWS_AT_ONCE {
                        gpu.feed(gs.recorded());
                        gs.clear_commands();
                        fed += 1;
                        if fed == PIECES_AT_ONCE {
                            fed = 0;
                            gpu.finish();
                        }
                    }
                };
                texel_ps2::vu1q::replay_forwarded(stream, &mut self.gif, &mut self.gs, &mut vu1, &mut after)
                    .map_err(|e| JsError::new(&e))?;
                self.gpu.submit(self.gs.recorded());
                self.gs.clear_commands();
            }
            GS_RESTORE => {
                let (state, vram, clut) = split_gs_state(rest).ok_or_else(bad)?;
                let (gif, mut gs) = Ps2::read_gs_state(state).map_err(|e| JsError::new(&e))?;
                gs.set_clut(&clut);
                self.gif = gif;
                self.gs = gs;
                self.gpu.restore(&vram, &clut);
            }
            GS_CLEAR => {
                self.gif = Default::default();
                self.gs = Self::recording_gs();
                self.gpu.clear();
            }
            _ => return Err(bad()),
        }
        Ok(())
    }

    /// Shows the last frame on the canvas, sized `width`×`height` (bilinear
    /// when `smooth`), with a half hidden (as `Ps2Emulator::present`).
    pub fn present(&mut self, width: u32, height: u32, smooth: bool, hidden: u32) {
        self.gpu.present(&self.privileged, width, height, smooth, hidden);
    }

    /// The GIF's and GS's state, GS memory and the CLUT draws use
    /// (`gs_state_message`): a promise, for a save state.
    #[wasm_bindgen(js_name = readState)]
    pub fn read_state(&self) -> js_sys::Promise {
        gs_state_read(&self.gif, &self.gs, &self.gpu)
    }

    /// A promise, kept once the GPU has done everything given so far (the
    /// last frame shown among it).
    #[wasm_bindgen(js_name = workDone)]
    pub fn work_done(&self) -> js_sys::Promise {
        let done = self.gpu.work_done();
        wasm_bindgen_futures::future_to_promise(async move {
            done.await;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// `words` words of GS memory from `first` on, for a game reading it
    /// back: a promise of their bytes.
    #[wasm_bindgen(js_name = readMemory)]
    pub fn read_memory(&self, first: u32, words: u32) -> js_sys::Promise {
        let read = self.gpu.read_memory(first, words);
        wasm_bindgen_futures::future_to_promise(async move {
            let vram = read.await;
            let mut bytes = vec![0u8; 4 * vram.len()];
            for (b, w) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(&vram) {
                *b = w.to_le_bytes();
            }
            Ok(js_sys::Uint8Array::from(&bytes[..]).into())
        })
    }

    /// Has the browser look whether the GPU is done (see `GpuGs::poke`).
    pub fn poke(&self) {
        self.gpu.poke();
    }

    /// The GPU's name (empty when the browser does not tell).
    #[wasm_bindgen(getter)]
    pub fn renderer(&self) -> String {
        self.gpu.adapter.clone()
    }

    /// The batches of primitives dispatched and the primitives in them so
    /// far, and why batches ended (diagnostics, as `Ps2Emulator::gpuStats`).
    #[wasm_bindgen(getter, js_name = gpuStats)]
    pub fn gpu_stats(&self) -> Vec<f64> {
        let e = self.gpu.ended;
        vec![
            self.gpu.batches as f64,
            self.gpu.primitives as f64,
            e[0] as f64,
            e[1] as f64,
            e[2] as f64,
            e[3] as f64,
        ]
    }
}

/// Checks the VU compiler against the interpreter on `count` random
/// programs and states (`vu_jit::fuzz`, from `seed`): each run interpreted,
/// and compiled; returns how many differed, then the first differences.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(js_name = vuFuzz)]
pub fn vu_fuzz(seed: u32, count: u32) -> Result<String, JsError> {
    let mut gif = texel_ps2::gif::Gif::default();
    let mut gs = texel_ps2::gs::Gs::default();
    let (mut failed, mut compiled) = (0, 0);
    let mut report = String::new();
    for k in 0..count {
        let s = u64::from(seed) << 32 | u64::from(k);
        let (d, ran) = vu_fuzz_run(s, &[], &mut gif, &mut gs)?;
        compiled += u32::from(ran);
        if let Some(d) = d {
            failed += 1;
            if failed <= 5 {
                report += &format!("case {seed} {k}: {d}\n");
            }
        }
    }
    Ok(format!(
        "{failed} of {count} differ ({compiled} ran compiled)\n{report}"
    ))
}

/// A VU from `Vu::snapshot` run from `pc`, interpreted and compiled, with
/// its micro memory's instruction pairs at `nops` made NOPs: what differs,
/// or nothing.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(js_name = vuReplay)]
pub fn vu_replay(snapshot: &[u8], pc: u32, nops: Vec<u32>) -> Result<String, JsError> {
    use texel_ps2::vu::Vu;
    use texel_ps2::vu_jit::{VuJit, fuzz};
    let make = || -> Result<Vu, JsError> {
        let mut vu = Vu::from_snapshot(snapshot).map_err(|e| JsError::new(&e))?;
        for &k in &nops {
            let at = 8 * k as usize;
            if at + 8 <= vu.micro.len() {
                let e = u32::from_le_bytes(vu.micro[at + 4..at + 8].try_into().expect("4 bytes")) & (1 << 30);
                vu.micro[at..at + 4].copy_from_slice(&0x8000_033Cu32.to_le_bytes());
                vu.micro[at + 4..at + 8].copy_from_slice(&(0x2FF | e).to_le_bytes());
            }
        }
        Ok(vu)
    };
    let mut gif = texel_ps2::gif::Gif::default();
    let mut gs = texel_ps2::gs::Gs::default();
    let mut interpreted = make()?;
    interpreted.run(pc, &mut gif, &mut gs);
    let backend = jit::WebBackend::new().map_err(|_| JsError::new("no compiler"))?;
    let mut warm = make()?;
    warm.jit = Some(Box::new(VuJit::new(Box::new(backend))));
    warm.run(pc, &mut gif, &mut gs);
    let mut again = make()?;
    again.jit = warm.jit.take();
    again.run(pc, &mut gif, &mut gs);
    let mut vu = make()?;
    vu.jit = again.jit.take();
    vu.run(pc, &mut gif, &mut gs);
    Ok(fuzz::diff(&interpreted, &vu).unwrap_or_default())
}

/// One case of `vuFuzz` (`seed`, its number `k`), the instruction pairs at
/// `nops` made NOPs: what differs and the program, or nothing.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(js_name = vuFuzzCase)]
pub fn vu_fuzz_case(seed: u32, k: u32, nops: Vec<u32>, warm: u32) -> Result<String, JsError> {
    let mut gif = texel_ps2::gif::Gif::default();
    let mut gs = texel_ps2::gs::Gs::default();
    // The cases before it first, as `vuFuzz` runs them (should it matter).
    for j in k.saturating_sub(warm)..k {
        vu_fuzz_run(u64::from(seed) << 32 | u64::from(j), &[], &mut gif, &mut gs)?;
    }
    let s = u64::from(seed) << 32 | u64::from(k);
    let (d, _) = vu_fuzz_run(s, &nops, &mut gif, &mut gs)?;
    Ok(d.map(|d| {
        let words: Vec<String> = texel_ps2::vu_jit::fuzz::program(&texel_ps2::vu_jit::fuzz::case_without(s, &nops))
            .iter()
            .map(|(u, l)| format!("{u:08X}:{l:08X}"))
            .collect();
        format!("{d}\nprogram {}", words.join(" "))
    })
    .unwrap_or_default())
}

/// Runs case `s` interpreted and compiled: what differs, and whether it ran
/// compiled.
#[cfg(target_arch = "wasm32")]
fn vu_fuzz_run(
    s: u64,
    nops: &[u32],
    gif: &mut texel_ps2::gif::Gif,
    gs: &mut texel_ps2::gs::Gs,
) -> Result<(Option<String>, bool), JsError> {
    use texel_ps2::vu_jit::{VuJit, fuzz};
    let mut interpreted = fuzz::case_without(s, nops);
    interpreted.run(0, gif, gs);
    if fuzz::twice(s) {
        interpreted.run(0, gif, gs);
    }
    // A program is compiled the second time it runs, and runs compiled
    // from the third: twice on copies first.
    let backend = jit::WebBackend::new().map_err(|_| JsError::new("no compiler"))?;
    let mut warm = fuzz::case_without(s, nops);
    warm.jit = Some(Box::new(VuJit::new(Box::new(backend))));
    warm.run(0, gif, gs);
    let mut again = fuzz::case_without(s, nops);
    again.jit = warm.jit.take();
    again.run(0, gif, gs);
    let mut vu = fuzz::case_without(s, nops);
    vu.jit = again.jit.take();
    vu.run(0, gif, gs);
    if fuzz::twice(s) {
        vu.run(0, gif, gs);
    }
    let ran = vu.jit.as_ref().is_some_and(|j| j.stats.runs > 0);
    let stats = vu.jit.as_ref().map(|j| j.stats);
    Ok((
        fuzz::diff(&interpreted, &vu).map(|d| format!("{d}; compiler {stats:?}")),
        ran,
    ))
}

/// Gzip at its fastest level, at once: netplay's states (40 MB and the
/// memory cards) in a few hundred milliseconds, where the browser's
/// compression streams, a chunk between two frames, take half a minute
/// when the console runs flat out.
#[wasm_bindgen]
pub fn gzip(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut out = flate2::write::GzEncoder::new(Vec::with_capacity(data.len() / 3), flate2::Compression::fast());
    out.write_all(data).expect("writing to memory");
    out.finish().expect("writing to memory")
}

/// What `gzip` (or any gzip) compressed.
#[wasm_bindgen]
pub fn gunzip(data: &[u8]) -> Result<Vec<u8>, JsError> {
    use std::io::Read;
    let mut out = Vec::with_capacity(data.len() * 3);
    flate2::read::GzDecoder::new(data)
        .read_to_end(&mut out)
        .map_err(|e| JsError::new(&e.to_string()))?;
    Ok(out)
}
