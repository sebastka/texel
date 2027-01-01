//! The pictures, in a thread of their own: it draws what the console's
//! thread recorded, on the graphics card, and shows it in the application's
//! window. The PlayStation 2's GS lives here whole (the console's side only
//! forwards what it is sent); the PlayStation's GPU too, its drawing
//! deferred. A console of cartridges draws by itself: its pictures are only
//! shown.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle, WindowHandle,
};
use texel_library::platform::Platform;
use texel_ps1::gpu_record::{Command, Display, Replay};
use texel_ps2::Ps2;
use texel_ps2::gif::Gif;
use texel_ps2::gs::{Gs, Privileged, Rendering};
use texel_ps2::vu1q::{FromVu1, ToGs};

use crate::{Shape, lock};

/// The PlayStation's video memory, in 16-bit words.
const VRAM_WIDTH: u32 = 1024;
const VRAM_HEIGHT: u32 = 512;

/// A window of the application's (or a part of one) to show pictures in.
#[derive(Clone, Copy, Debug)]
pub struct Window {
    display: RawDisplayHandle,
    window: RawWindowHandle,
}

impl Window {
    /// # Safety
    ///
    /// The window and its display must stay until `Player::hide` (or the
    /// player's end) returns.
    #[allow(unsafe_code)]
    pub unsafe fn new(display: RawDisplayHandle, window: RawWindowHandle) -> Self {
        Self { display, window }
    }
}

// SAFETY: only handed to the graphics driver, whose surfaces work from any
// thread (Wayland, X11, Windows; on macOS the application gives a layer).
#[allow(unsafe_code)]
unsafe impl Send for Window {}
// SAFETY: as above.
#[allow(unsafe_code)]
unsafe impl Sync for Window {}

impl HasWindowHandle for Window {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: there until hidden (`Window::new`).
        #[allow(unsafe_code)]
        Ok(unsafe { WindowHandle::borrow_raw(self.window) })
    }
}

impl HasDisplayHandle for Window {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        // SAFETY: as above.
        #[allow(unsafe_code)]
        Ok(unsafe { DisplayHandle::borrow_raw(self.display) })
    }
}

/// The GS's memory, its CLUT, and the rest of its state (`Ps2::gs_state`).
pub struct GsState {
    pub state: Vec<u8>,
    pub memory: Vec<u32>,
    pub clut: Vec<u32>,
}

/// How pictures are shown.
#[derive(Clone, Copy, Debug, Default)]
pub struct Look {
    pub smooth: bool,
    pub shape: Shape,
    /// The half of the screen not shown, in a room (0: none; 1 to 4: top,
    /// bottom, left, right).
    pub hidden: u32,
}

pub enum Draw {
    /// The PlayStation 2's display registers, what its GIF received, and
    /// whether this ends a frame to show.
    Ps2(Privileged, Vec<u8>, bool),
    /// The PlayStation's drawing, and the picture's place when it is to be
    /// shown.
    Ps1(Vec<Command>, Option<Display>),
    /// A picture to show: its width, its height, how wide a pixel is (its
    /// height being 1), and the pixels (RGBA).
    Pixels(u32, u32, f32, Vec<u8>),
    /// Words of the GS's memory, from one on.
    Memory(u32, u32, Sender<Vec<u32>>),
    /// The PlayStation's VRAM.
    Vram(Sender<Vec<u16>>),
    State(Sender<GsState>),
    Restore(Box<GsState>),
    Clear,
    /// The last picture, as PNG.
    Picture(Sender<Result<Vec<u8>, String>>),
    Look(Look),
    Show(Option<Window>, (u32, u32), Sender<()>),
    Resize((u32, u32)),
    Stop,
}

/// Frames given and not drawn yet that hold the console back: the picture
/// would lag behind the controllers.
const BEHIND: usize = 2;

type Ready = Option<Result<String, String>>;

/// The drawing thread, for those who give it work.
#[derive(Clone)]
pub struct Handle {
    to: Sender<Draw>,
    /// VU1's GIF data, from its thread.
    pub vu1: ToGs,
    waiting: Arc<(Mutex<usize>, Condvar)>,
    /// The picture's own size, width in the high half.
    size: Arc<AtomicUsize>,
    /// What draws, or why nothing does, once known.
    ready: Arc<(Mutex<Ready>, Condvar)>,
}

impl Handle {
    pub fn spawn(console: Platform) -> Self {
        let (to, from) = channel();
        let (vu1, vu1_data) = ToGs::new();
        let handle = Self {
            to,
            vu1,
            waiting: Arc::default(),
            size: Arc::default(),
            ready: Arc::default(),
        };
        let h = handle.clone();
        let started = std::thread::Builder::new().name("drawing".into()).spawn(move || {
            let result = match console {
                Platform::Ps1 => texel_ps1_gpu::GpuRenderer::new_blocking().map(|gpu| {
                    (
                        gpu.adapter.clone(),
                        Renderer::Ps1 {
                            gpu: Box::new(gpu),
                            replay: Box::new(Replay::for_gpu()),
                            display: None,
                        },
                    )
                }),
                Platform::Ps2 => texel_ps2_gpu::GpuGs::new_blocking().map(|gpu| {
                    (
                        gpu.adapter.clone(),
                        Renderer::Ps2 {
                            gpu: Box::new(gpu),
                            gif: Box::default(),
                            gs: recording(),
                            privileged: Privileged::default(),
                            vu1: vu1_data,
                        },
                    )
                }),
                _ => texel_ps1_gpu::GpuRenderer::new_blocking().map(|gpu| {
                    (
                        gpu.adapter.clone(),
                        Renderer::Pixels {
                            gpu: Box::new(gpu),
                            vram: vec![0; (VRAM_WIDTH * VRAM_HEIGHT) as usize],
                            size: (0, 0),
                            pixel: 1.0,
                        },
                    )
                }),
            };
            match result {
                Ok((name, renderer)) => {
                    h.is_ready(Ok(name));
                    run(renderer, &from, &h);
                }
                Err(e) => h.is_ready(Err(e)),
            }
            // Whoever waits for room goes on.
            *lock(&h.waiting.0) = 0;
            h.waiting.1.notify_all();
        });
        if let Err(e) = started {
            handle.is_ready(Err(e.to_string()));
        }
        handle
    }

    fn is_ready(&self, r: Result<String, String>) {
        *lock(&self.ready.0) = Some(r);
        self.ready.1.notify_all();
    }

    /// Waits for the graphics card to be set up: its name.
    pub fn ready(&self) -> Result<String, String> {
        let mut ready = lock(&self.ready.0);
        loop {
            match &*ready {
                Some(r) => return r.clone(),
                None => {
                    ready = self
                        .ready
                        .1
                        .wait(ready)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            }
        }
    }

    pub fn send(&self, d: Draw) {
        // (Gone only when it could not start, or at the end.)
        let _ = self.to.send(d);
    }

    /// Gives a frame's last work, once there is room for it: how long that
    /// took to come is not the console's.
    pub fn frame(&self, d: Draw) {
        let mut n = lock(&self.waiting.0);
        while *n >= BEHIND {
            n = self
                .waiting
                .1
                .wait(n)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *n += 1;
        drop(n);
        if self.to.send(d).is_err() {
            self.drawn();
        }
    }

    fn drawn(&self) {
        let mut n = lock(&self.waiting.0);
        *n = n.saturating_sub(1);
        self.waiting.1.notify_all();
    }

    /// Asks for something of the drawing's, after what was given before.
    pub fn ask<T>(&self, what: impl FnOnce(Sender<T>) -> Draw) -> Option<T> {
        let (to, from) = channel();
        self.to.send(what(to)).ok()?;
        from.recv().ok()
    }

    pub fn show(&self, window: Option<Window>, size: (u32, u32)) {
        self.ask(|done| Draw::Show(window, size, done));
    }

    pub fn resize(&self, size: (u32, u32)) {
        self.send(Draw::Resize(size));
    }

    pub fn stop(&self) {
        self.send(Draw::Stop);
    }

    /// The picture's own size.
    pub fn size(&self) -> (u32, u32) {
        let s = self.size.load(Ordering::Relaxed);
        ((s >> 16) as u32, (s & 0xffff) as u32)
    }
}

enum Renderer {
    Ps1 {
        gpu: Box<texel_ps1_gpu::GpuRenderer>,
        replay: Box<Replay>,
        display: Option<Display>,
    },
    Ps2 {
        gpu: Box<texel_ps2_gpu::GpuGs>,
        gif: Box<Gif>,
        /// Recording what it is sent, for the card.
        gs: Box<Gs>,
        privileged: Privileged,
        vu1: FromVu1,
    },
    /// Pictures made elsewhere: shown as the PlayStation's 24-bit ones, from
    /// its memory.
    Pixels {
        gpu: Box<texel_ps1_gpu::GpuRenderer>,
        vram: Vec<u16>,
        size: (u32, u32),
        pixel: f32,
    },
}

/// The picture in the PlayStation's memory (`Renderer::Pixels`).
fn whole((w, h): (u32, u32)) -> Option<Display> {
    (w > 0 && h > 0).then_some(Display {
        x: 0,
        y: 0,
        w,
        h,
        depth24: true,
        off: false,
    })
}

/// The shape pictures are shown in (None: the window's).
pub fn ratio(shape: Shape, own: f32) -> Option<f32> {
    match shape {
        Shape::Own => Some(own),
        Shape::Ratio(r) => Some(r),
        Shape::Fill => None,
    }
}

/// A television's.
pub const TELEVISION: f32 = 4.0 / 3.0;

fn recording() -> Box<Gs> {
    let mut gs = Box::<Gs>::default();
    gs.rendering = Rendering::Stream;
    gs
}

/// Draws gathered before they are prepared for the card (about 130 bytes
/// each, for a processor's second-level cache), and pieces of so many it is
/// given at a time: it draws them while the next ones are prepared.
const DRAWS_AT_ONCE: usize = 1024;
const PIECES_AT_ONCE: u32 = 4;

impl Renderer {
    /// The PlayStation's drawing.
    fn ps1(&mut self, commands: &[Command]) {
        if let Self::Ps1 { gpu, replay, .. } = self {
            replay.apply(commands);
            gpu.submit(&replay.take_forwarded());
        }
    }

    /// What the PlayStation 2's GIF received.
    fn ps2(&mut self, regs: Privileged, stream: &[u8]) {
        let Self::Ps2 {
            gpu,
            gif,
            gs,
            privileged,
            vu1,
        } = self
        else {
            return;
        };
        *privileged = regs;
        let mut fed = 0;
        let mut after = |gs: &mut Gs| {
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
        let mut direct = |first, upto| vu1.take(first, upto);
        if let Err(e) = texel_ps2::vu1q::replay_forwarded(stream, gif, gs, &mut direct, &mut after) {
            tracing::error!(error = e, "drawing");
        }
        gpu.submit(gs.recorded());
        gs.clear_commands();
    }

    /// A picture made elsewhere.
    fn pixels(&mut self, w: u32, h: u32, wide: f32, rgba: &[u8]) {
        let Self::Pixels { vram, size, pixel, .. } = self else {
            return;
        };
        // (None is larger: 682 by 512.)
        if w == 0 || w * 3 > VRAM_WIDTH * 2 || h > VRAM_HEIGHT {
            tracing::error!(w, h, "a picture too large");
            return;
        }
        (*size, *pixel) = ((w, h), wide);
        let lines = vram.as_chunks_mut::<{ VRAM_WIDTH as usize }>().0.iter_mut();
        for (line, from) in lines.zip(rgba.chunks_exact(4 * w as usize)) {
            let mut bytes = from.as_chunks::<4>().0.iter().flat_map(|[r, g, b, _]| [*r, *g, *b]);
            for word in line.iter_mut().take((3 * w as usize).div_ceil(2)) {
                *word = u16::from_le_bytes([bytes.next().unwrap_or(0), bytes.next().unwrap_or(0)]);
            }
        }
    }

    fn present(&mut self, size: (u32, u32), look: Look) {
        match self {
            Self::Ps1 { gpu, replay, display } => {
                if let Some(d) = *display {
                    gpu.ratio = ratio(look.shape, TELEVISION);
                    gpu.present(d, replay.native(), size.0, size.1, look.smooth, look.hidden);
                }
            }
            Self::Ps2 { gpu, privileged, .. } => {
                gpu.ratio = ratio(look.shape, TELEVISION);
                gpu.present(privileged, size.0, size.1, look.smooth, look.hidden);
            }
            Self::Pixels {
                gpu,
                vram,
                size: own,
                pixel,
            } => {
                if let Some(d) = whole(*own) {
                    gpu.ratio = ratio(look.shape, own.0 as f32 * *pixel / own.1 as f32);
                    gpu.present(d, vram, size.0, size.1, look.smooth, look.hidden);
                }
            }
        }
    }

    fn picture_size(&self) -> (u32, u32) {
        match self {
            Self::Ps1 { gpu, display, .. } => display.map_or((0, 0), |d| gpu.display_size(d)),
            Self::Ps2 { privileged, .. } => texel_ps2_gpu::GpuGs::display_size(privileged),
            Self::Pixels { size, .. } => *size,
        }
    }

    fn picture(&self) -> Result<Vec<u8>, String> {
        let picture = match self {
            Self::Ps1 { gpu, replay, display } => display.and_then(|d| gpu.display(d, replay.native())),
            Self::Ps2 { gpu, privileged, .. } => gpu.display(privileged),
            Self::Pixels { gpu, vram, size, .. } => whole(*size).and_then(|d| gpu.display(d, vram)),
        };
        let (w, h, mut pixels) = picture.ok_or("the display is off")?;
        // (The PlayStation 2's alpha is not one.)
        pixels.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
        let mut out = Vec::new();
        let mut png = png::Encoder::new(&mut out, w as u32, h as u32);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.set_compression(png::Compression::Fast);
        png.write_header()
            .and_then(|mut w| w.write_image_data(&pixels))
            .map_err(|e| e.to_string())?;
        Ok(out)
    }

    fn attach(&mut self, window: Option<Window>) -> Result<(), String> {
        match (self, window) {
            (Self::Ps1 { gpu, .. } | Self::Pixels { gpu, .. }, Some(w)) => gpu.attach(w),
            (Self::Ps2 { gpu, .. }, Some(w)) => gpu.attach(w),
            (Self::Ps1 { gpu, .. } | Self::Pixels { gpu, .. }, None) => {
                gpu.detach();
                Ok(())
            }
            (Self::Ps2 { gpu, .. }, None) => {
                gpu.detach();
                Ok(())
            }
        }
    }
}

fn run(mut renderer: Renderer, from: &Receiver<Draw>, handle: &Handle) {
    let mut look = Look {
        smooth: true,
        shape: Shape::Own,
        hidden: 0,
    };
    let mut size = (0, 0);
    let mut shown = false;
    while let Ok(d) = from.recv() {
        let mut again = false;
        match d {
            Draw::Ps2(regs, stream, show) => {
                renderer.ps2(regs, &stream);
                if show {
                    renderer.present(size, look);
                    handle.drawn();
                }
            }
            Draw::Ps1(commands, show) => {
                renderer.ps1(&commands);
                if let Some(d) = show {
                    if let Renderer::Ps1 { display, .. } = &mut renderer {
                        *display = Some(d);
                    }
                    renderer.present(size, look);
                    handle.drawn();
                }
            }
            Draw::Pixels(w, h, pixel, rgba) => {
                renderer.pixels(w, h, pixel, &rgba);
                renderer.present(size, look);
                handle.drawn();
            }
            Draw::Memory(first, words, reply) => {
                if let Renderer::Ps2 { gpu, .. } = &renderer {
                    let _ = reply.send(pollster::block_on(gpu.read_memory(first, words)));
                }
            }
            Draw::Vram(reply) => {
                if let Renderer::Ps1 { replay, .. } = &renderer {
                    let _ = reply.send(replay.native().to_vec());
                }
            }
            Draw::State(reply) => {
                if let Renderer::Ps2 { gpu, gif, gs, .. } = &renderer {
                    let (memory, clut) = pollster::block_on(gpu.read_state());
                    let _ = reply.send(GsState {
                        state: Ps2::gs_state(gif, gs),
                        memory,
                        clut,
                    });
                }
            }
            Draw::Restore(s) => {
                if let Renderer::Ps2 { gpu, gif, gs, .. } = &mut renderer {
                    match Ps2::read_gs_state(&s.state) {
                        Ok((g, mut new)) => {
                            new.set_clut(&s.clut);
                            **gif = g;
                            **gs = new;
                            gpu.restore(&s.memory, &s.clut);
                        }
                        Err(e) => tracing::error!(error = e, "the GS's state"),
                    }
                }
            }
            Draw::Clear => {
                if let Renderer::Ps2 { gpu, gif, gs, .. } = &mut renderer {
                    **gif = Gif::default();
                    *gs = recording();
                    gpu.clear();
                }
            }
            Draw::Picture(reply) => {
                let _ = reply.send(renderer.picture());
            }
            Draw::Look(l) => {
                look = l;
                again = true;
            }
            Draw::Show(window, s, done) => {
                size = s;
                if let Err(e) = renderer.attach(window) {
                    tracing::error!(error = e, "showing pictures");
                }
                shown = window.is_some();
                again = true;
                if window.is_some() {
                    renderer.present(size, look);
                    again = false;
                }
                let _ = done.send(());
            }
            Draw::Resize(s) => {
                again = s != size;
                size = s;
            }
            Draw::Stop => break,
        }
        // While nothing runs, the last picture in its new shape.
        if again && shown {
            renderer.present(size, look);
        }
        let (w, h) = renderer.picture_size();
        handle.size.store((w as usize) << 16 | h as usize, Ordering::Relaxed);
    }
    let _ = renderer.attach(None);
}
