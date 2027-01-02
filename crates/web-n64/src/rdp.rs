//! The RDP in a worker of its own: this module runs there too, as what
//! draws (`RdpDrawer`), and the console's sends it what to draw
//! (`frontend/src/rdp-client.ts`, `rdp-worker.ts`; see `texel_n64::away`).

use crate::emulator::CartridgeEmulator;
use js_sys::{Function, Uint32Array};
use texel_n64::away::{Drawer, Link};
use texel_n64::console::N64;
use texel_n64_gpu::{GpuDrawer, Poker};
use wasm_bindgen::prelude::*;

/// To the other worker, by the page's functions.
struct Way {
    send: Function,
    answer: Function,
}

impl Link for Way {
    fn send(&mut self, message: Vec<u32>, pictures: u32) {
        let message = Uint32Array::from(&message[..]);
        // (Should it fail, the next answer does.)
        let _ = self.send.call2(&JsValue::NULL, &message, &pictures.into());
    }

    fn answer(&mut self) -> Option<Vec<u32>> {
        let answer = self.answer.call0(&JsValue::NULL).ok()?;
        Some(answer.dyn_into::<Uint32Array>().ok()?.to_vec())
    }
}

#[wasm_bindgen]
impl CartridgeEmulator {
    /// Draws in another worker from now on: `send` takes it a message (a
    /// `Uint32Array`, and how many pictures it shows), `answer` waits for the
    /// answer to the last one (undefined: none came). Without them: here.
    #[wasm_bindgen(js_name = drawElsewhere)]
    pub fn draw_elsewhere(&mut self, send: Option<Function>, answer: Option<Function>) {
        let console = self
            .machine_mut()
            .core_mut()
            .own()
            .and_then(|c| c.downcast_mut::<N64>());
        if let Some(console) = console {
            let link = send
                .zip(answer)
                .map(|(send, answer)| Box::new(Way { send, answer }) as Box<dyn Link>);
            console.system_mut().draw_away(link);
        }
    }

    /// What draws does not answer any more: the game cannot go on.
    #[wasm_bindgen(getter, js_name = drawingLost)]
    pub fn drawing_lost(&mut self) -> bool {
        let console = self
            .machine_mut()
            .core_mut()
            .own()
            .and_then(|c| c.downcast_mut::<N64>());
        console.is_some_and(|c| c.system_mut().is_lost())
    }
}

/// What draws.
#[wasm_bindgen]
#[derive(Default)]
pub struct RdpDrawer {
    drawer: Drawer,
}

#[wasm_bindgen]
impl RdpDrawer {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Does what a message says; the answer, if it asks for something.
    pub fn take(&mut self, message: &[u32]) -> Result<Option<Vec<u32>>, JsError> {
        let answer = self.drawer.take(message).ok_or_else(|| JsError::new("not a message"))?;
        Ok((!answer.is_empty()).then_some(answer))
    }

    /// Pictures shown that were not the same again.
    #[wasm_bindgen(getter)]
    pub fn changed(&self) -> u32 {
        self.drawer.changed
    }

    #[wasm_bindgen(getter)]
    pub fn width(&self) -> usize {
        self.drawer.picture().width
    }

    #[wasm_bindgen(getter)]
    pub fn height(&self) -> usize {
        self.drawer.picture().height
    }

    /// The picture, RGBA8888.
    pub fn frame(&self) -> js_sys::Uint8ClampedArray {
        js_sys::Uint8ClampedArray::from(&self.drawer.picture().pixels[..])
    }
}

/// What draws on the graphics card (WebGPU), the same to the last bit.
/// Messages are given one at a time: the next once `take` is done.
#[wasm_bindgen]
pub struct RdpGpuDrawer {
    drawer: GpuDrawer,
    show: Function,
    changed: u32,
}

#[wasm_bindgen]
impl RdpGpuDrawer {
    /// `show` gets each picture once it is there: its pixels (RGBA8888),
    /// width and height.
    pub async fn start(show: Function) -> Result<RdpGpuDrawer, JsError> {
        let drawer = GpuDrawer::new().await.map_err(|e| JsError::new(&e))?;
        Ok(Self {
            drawer,
            show,
            changed: 0,
        })
    }

    /// To poke the card with while something is awaited.
    pub fn poker(&self) -> RdpPoker {
        RdpPoker(self.drawer.poker())
    }

    /// The card's name, when the browser says.
    #[wasm_bindgen(getter)]
    pub fn adapter(&self) -> String {
        self.drawer.adapter().to_owned()
    }

    /// Does what a message says; the answer, if it asks for something. The
    /// pictures come later.
    pub async fn take(&mut self, message: Vec<u32>) -> Result<Option<Vec<u32>>, JsError> {
        let taken = self
            .drawer
            .take(&message)
            .await
            .ok_or_else(|| JsError::new("not a message"))?;
        if self.drawer.is_lost() {
            let why = self.drawer.refused().unwrap_or_else(|| "it went away".to_owned());
            return Err(JsError::new(&format!("the graphics card: {why}")));
        }
        self.changed = self.changed.wrapping_add(taken.pictures.len() as u32);
        for picture in taken.pictures {
            let show = self.show.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let p = picture.await;
                let pixels = js_sys::Uint8ClampedArray::from(&p.pixels[..]);
                let _ = show.call3(
                    &JsValue::NULL,
                    &pixels,
                    &(p.width as u32).into(),
                    &(p.height as u32).into(),
                );
            });
        }
        Ok((!taken.answer.is_empty()).then_some(taken.answer))
    }

    /// Pictures given to `show`, or on their way there.
    #[wasm_bindgen(getter)]
    pub fn changed(&self) -> u32 {
        self.changed
    }

    /// Batches, drawings, those drawn in software, waits for the card.
    pub fn counts(&self) -> Vec<f64> {
        self.drawer.counts.iter().map(|n| *n as f64).collect()
    }
}

/// See `texel_n64_gpu::Poker`.
#[wasm_bindgen]
pub struct RdpPoker(Poker);

#[wasm_bindgen]
impl RdpPoker {
    pub fn poke(&self) {
        self.0.poke();
    }
}
