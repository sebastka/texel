//! The PlayStation 2's Graphics Synthesizer on the GPU, with wgpu: Vulkan,
//! Metal or DX12 natively, WebGPU in browsers.
//!
//! The GS's 4 MiB local memory is a storage buffer, in the GS's own layouts
//! (as the software GS keeps it), and compute shaders write it: the
//! commands the software GS records (draws, transfers, copies, CLUT loads)
//! run in their order. Draws are batched: each batch is one dispatch over
//! the area it covers, where every thread owns a pixel and goes through the
//! batch's primitives in order. A batch ends at a transfer, a copy, a CLUT
//! load, or a primitive whose texture is memory the batch writes.

pub mod prims;

/// For surface targets (a browser's canvas, say).
pub use wgpu;

use texel_ps2::gs::{Command, DrawRegs, Privileged, Recorded, Shown, StripTriangle, Vertex};
use wgpu::util::DeviceExt;

use std::sync::{Arc, Mutex};

use prims::{BODY_WORDS, HEAD_WORDS, PAGE_WORDS, Pages, Prim, REG_WORDS, Read, Written};

/// GS local memory, in 32-bit words.
const VRAM_WORDS: u64 = 1024 * 1024;
/// CLUT slots (256 entries each): every load writes the next one, and
/// draws use the slot current when they were recorded.
const CLUT_SLOTS: u32 = 1024;
/// Primitives per batch, at most (the shader's `NEAR_WORDS` has a bit for
/// each).
const BATCH: usize = 1024;
/// CLUT loads per batch, at most (well under `CLUT_SLOTS`).
const CLUT_BATCH: usize = 256;
/// Uniform slots are 256 bytes apart (WebGPU's minimum offset alignment).
const JOB_STRIDE: u64 = 256;

/// One dispatch's parameters (the shader's `Job`).
#[derive(Clone, Copy, Default)]
struct Job {
    words: [u32; 16],
}

enum Kernel {
    Draw,
    Pixels,
    Copy,
    Clut,
    /// GS memory copied to the snapshot (see `prims::feedback`).
    Snapshot,
}

struct Dispatch {
    kernel: Kernel,
    job: Job,
    groups: (u32, u32),
}

pub struct GpuGs {
    device: wgpu::Device,
    queue: wgpu::Queue,
    layout: wgpu::BindGroupLayout,
    draw: wgpu::ComputePipeline,
    pixels: wgpu::ComputePipeline,
    copy: wgpu::ComputePipeline,
    clut: wgpu::ComputePipeline,
    display: wgpu::ComputePipeline,
    snapshot: wgpu::ComputePipeline,
    vram: wgpu::Buffer,
    cluts: wgpu::Buffer,
    screen: wgpu::Buffer,
    /// GS memory as a batch began, for the primitives that read what they
    /// draw (`prims::PRIM_SNAPSHOT`).
    snap: wgpu::Buffer,
    /// The CLUT slot draws use now.
    clut_slot: u32,
    loaded: Loaded,
    /// Batches and primitives submitted, for diagnostics.
    pub batches: u64,
    pub primitives: u64,
    /// `submit`'s lists, kept for their room: primitives' heads, their
    /// bodies (with room for one more past `Open::bodies`), their register
    /// sets, transfers' pixels and CLUT loads, dispatches.
    prims: Vec<u32>,
    bodies: Vec<u32>,
    sets: Vec<u32>,
    data: Vec<u32>,
    dispatches: Vec<Dispatch>,
    jobs: Vec<u32>,
    /// What `feed` goes on with: the batch being gathered, its registers.
    open: Open,
    /// Upload buffers kept from run to run: primitives, data, jobs, bodies.
    uploads: [Option<wgpu::Buffer>; 4],
    /// Writes go through buffers mapped already (`Staging`), not
    /// `write_buffer`: for Firefox.
    pub staged: bool,
    staging: Staging,
    /// Batches ended by a primitive reading what the batch writes, writing
    /// what it reads, or writing what it writes through another layout; and
    /// by size (diagnostics).
    pub ended: [u64; 4],
    /// The adapter's name and backend (empty in browsers).
    pub adapter: String,
    /// Where pictures are shown, if anywhere.
    output: Option<Output>,
    /// The shape pictures are shown in (width over height), centred on the
    /// surface; None: they fill it.
    pub ratio: Option<f32>,
    /// To show pictures elsewhere (`attach`).
    #[cfg(not(target_arch = "wasm32"))]
    kept: Option<(wgpu::Instance, wgpu::Adapter)>,
}

/// A list of commands being taken in pieces (`GpuGs::feed`).
#[derive(Default)]
struct Open {
    batch: Batch,
    /// The registers of the last draws, a few of them: games go back and
    /// forth between textures. Replaced in turn.
    known: KnownSets,
    /// Words of `GpuGs::bodies` used.
    bodies: usize,
}

/// Registers draws had, with the CLUT slot they were drawn with, and what
/// they come to.
struct Known {
    regs: DrawRegs,
    clut: u32,
    context: prims::Context,
    /// PRIM of their register set stored last, and which it is of the list's.
    stored: Option<(u32, u32)>,
    /// Where the batch numbered so has draws of theirs.
    seen: (u64, Seen),
}

/// How many are kept.
const KNOWN: usize = 8;

#[derive(Default)]
struct KnownSets {
    sets: Vec<Known>,
    turn: usize,
}

impl KnownSets {
    /// Where these registers are, with this CLUT slot: worked out if they
    /// were not, for batch `number`.
    fn find(&mut self, set: &DrawRegs, clut: u32, number: u64) -> usize {
        if let Some(at) = self.sets.iter().position(|k| k.clut == clut && k.regs == *set) {
            return at;
        }
        let new = Known {
            regs: *set,
            clut,
            context: prims::Context::new(set, clut),
            stored: None,
            seen: (number, Seen::default()),
        };
        if self.sets.len() < KNOWN {
            self.sets.push(new);
            return self.sets.len() - 1;
        }
        self.turn = (self.turn + 1) % KNOWN;
        self.sets[self.turn] = new;
        self.turn
    }
}

impl Known {
    /// The register set for primitives whose PRIM is `prim`: after the
    /// primitives, each stored once while its registers are known.
    #[inline]
    fn store(&mut self, prim: u32, sets: &mut Vec<u32>) -> u32 {
        match self.stored {
            Some((p, at)) if p == prim => at,
            _ => {
                let at = (sets.len() / REG_WORDS) as u32;
                sets.extend_from_slice(&self.context.set(prim));
                self.stored = Some((prim, at));
                at
            }
        }
    }
}

/// Room for a primitive's body in `bodies`, `used` words of them in use.
#[inline]
fn room(bodies: &mut Vec<u32>, used: usize) -> &mut prims::Body {
    if bodies.len() < used + BODY_WORDS {
        bodies.resize((2 * bodies.len()).max(1 << 16), 0);
    }
    (&mut bodies[used..used + BODY_WORDS])
        .try_into()
        .expect("BODY_WORDS words")
}

/// Where a batch goes when a primitive ends it, and what for.
struct Lists<'a> {
    /// The primitive's number in the list: the next batch's first.
    first: u32,
    dispatches: &'a mut Vec<Dispatch>,
    data: &'a mut Vec<u32>,
    batches: &'a mut u64,
    ended: &'a mut [u64; 4],
}

/// Buffers to write through, mapped again once the GPU has read them: in
/// Firefox, `write_buffer` took a fifth of the GS worker's time.
#[derive(Default)]
struct Staging {
    /// Those mapped.
    ready: Arc<Mutex<Vec<wgpu::Buffer>>>,
    /// The one the commands being encoded read.
    used: Option<wgpu::Buffer>,
    /// The size new ones have: enough for all asked so far (made to measure,
    /// small ones were made only to be thrown away at the next large list).
    size: u64,
}

impl Staging {
    /// A mapped buffer of `size` bytes at least.
    fn take(&mut self, device: &wgpu::Device, size: u64) -> wgpu::Buffer {
        self.size = self.size.max(size.next_power_of_two()).max(1 << 20);
        let mut ready = self.ready.lock().expect("not poisoned");
        while let Some(b) = ready.pop() {
            if b.size() >= size {
                return b;
            }
            // Too small by now: a larger one in its place.
            b.destroy();
        }
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("staging"),
            size: self.size,
            usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: true,
        })
    }

    /// Once its commands are submitted: mapped again when they are done.
    fn give_back(&mut self) {
        let Some(buffer) = self.used.take() else { return };
        let (ready, b) = (self.ready.clone(), buffer.clone());
        buffer.map_async(wgpu::MapMode::Write, .., move |mapped| {
            if mapped.is_ok() {
                ready.lock().expect("not poisoned").push(b);
            }
        });
    }
}

impl GpuGs {
    /// Sets up on the best adapter of this machine (native).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new_blocking() -> Result<Self, String> {
        pollster::block_on(Self::new())
    }

    /// Sets up on the best adapter, without a surface: pictures are read
    /// back (`display`).
    pub async fn new() -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        Self::setup(&instance, None).await
    }

    /// Sets up to show pictures on `target` (a canvas, in browsers): see
    /// `present`.
    /// `format`: the surface's, instead of the one it prefers.
    pub async fn with_surface(
        target: impl Into<wgpu::SurfaceTarget<'static>>,
        format: Option<wgpu::TextureFormat>,
    ) -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let surface = instance
            .create_surface(target)
            .map_err(|e| format!("no GPU surface: {e}"))?;
        Self::setup(&instance, Some((surface, format))).await
    }

    async fn setup(
        instance: &wgpu::Instance,
        surface: Option<(wgpu::Surface<'static>, Option<wgpu::TextureFormat>)>,
    ) -> Result<Self, String> {
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: surface.as_ref().map(|s| &s.0),
                ..Default::default()
            })
            .await
            .map_err(|e| format!("no GPU adapter: {e}"))?;
        let info = adapter.get_info();
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("gs"),
                required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
                ..Default::default()
            })
            .await
            .map_err(|e| format!("no GPU device: {e}"))?;
        // Browsers keep the adapter's name to themselves.
        let name = if info.name.is_empty() {
            String::new()
        } else {
            format!("{} ({:?})", info.name, info.backend)
        };
        let mut gs = Self::with_device(device, queue, name);
        if let Some((surface, format)) = surface {
            gs.output = Some(Output::new(&gs.device, surface, &adapter, format));
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            gs.kept = Some((instance.clone(), adapter));
        }
        Ok(gs)
    }

    fn with_device(device: wgpu::Device, queue: wgpu::Queue, adapter: String) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gs.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("gs.wgsl").into()),
        });
        let storage = |binding: u32, read_only: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gs"),
            entries: &[
                storage(0, false),
                storage(1, true),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(64),
                    },
                    count: None,
                },
                storage(3, false),
                storage(4, true),
                storage(5, false),
                storage(6, false),
                storage(7, true),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gs"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let buffer = |label: &str, size: u64, usage: wgpu::BufferUsages| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let copyable = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST;
        Self {
            draw: pipeline("draw"),
            pixels: pipeline("pixels"),
            copy: pipeline("copy"),
            clut: pipeline("clut"),
            display: pipeline("display"),
            snapshot: pipeline("snapshot"),
            vram: buffer("vram", VRAM_WORDS * 4, copyable),
            cluts: buffer("cluts", u64::from(CLUT_SLOTS) * 256 * 4, copyable),
            screen: buffer("screen", 1024 * 1024 * 4, copyable),
            snap: buffer("snap", VRAM_WORDS * 4, wgpu::BufferUsages::STORAGE),
            layout,
            device,
            queue,
            clut_slot: 0,
            loaded: Loaded::default(),
            batches: 0,
            primitives: 0,
            ended: [0; 4],
            prims: Vec::new(),
            bodies: Vec::new(),
            sets: Vec::new(),
            data: Vec::new(),
            dispatches: Vec::new(),
            jobs: Vec::new(),
            open: Open::default(),
            uploads: [None, None, None, None],
            staged: false,
            staging: Staging::default(),
            adapter,
            output: None,
            ratio: None,
            #[cfg(not(target_arch = "wasm32"))]
            kept: None,
        }
    }

    /// Runs commands recorded by the software GS, in order.
    pub fn submit(&mut self, recorded: Recorded) {
        self.feed(recorded);
        self.finish();
    }

    /// Takes a piece of a list of commands: `finish` draws them all. Commands
    /// taken a few at a time stay in the processor's cache; a frame's are
    /// megabytes.
    pub fn feed(&mut self, recorded: Recorded) {
        let mut prims = std::mem::take(&mut self.prims);
        let mut sets = std::mem::take(&mut self.sets);
        let mut data = std::mem::take(&mut self.data);
        let mut dispatches = std::mem::take(&mut self.dispatches);
        let mut bodies = std::mem::take(&mut self.bodies);
        let Open {
            mut batch,
            mut known,
            bodies: mut used,
        } = std::mem::take(&mut self.open);
        // The register set last looked up in this piece, and where it is of
        // those known.
        let mut current: Option<(u32, u32)> = None;
        let mut now = 0;
        for command in recorded.commands {
            // The registers' context, again only when they change.
            if let Command::Draw { regs, .. } | Command::Strip { regs, .. } = command
                && current != Some((*regs, self.clut_slot))
            {
                let Some(set) = recorded.sets.get(*regs as usize) else {
                    continue;
                };
                now = known.find(set, self.clut_slot, batch.number);
                current = Some((*regs, self.clut_slot));
            }
            match command {
                Command::Draw { kind, vertices, .. } => {
                    let k = &mut known.sets[now];
                    // The record's body straight into the list, which counts
                    // it only when something is covered.
                    let body = room(&mut bodies, used);
                    let Some(shape) = prims::shape(*kind, &k.context, vertices, body) else {
                        continue;
                    };
                    let mut to = Lists {
                        first: (prims.len() / HEAD_WORDS) as u32,
                        dispatches: &mut dispatches,
                        data: &mut data,
                        batches: &mut self.batches,
                        ended: &mut self.ended,
                    };
                    let prim = batch.place(*kind, k, vertices, &shape, &mut to);
                    let set = k.store(prim, &mut sets);
                    // A strip's triangle starts with the last two vertices of
                    // the one before: only the third is added then.
                    // (Word by word, and a copy of one size: browsers do the
                    // others by a call.)
                    let (mut at, mut end) = (used, used + shape.len);
                    let shared = 2 * shape.corner;
                    if shared != 0
                        && used >= shared
                        && let (before, new) = bodies[used - shared..used + shared].split_at(shared)
                        && before.iter().zip(new).all(|(a, b)| a == b)
                    {
                        let third: [u32; prims::CORNER_WORDS] = bodies[used + shared..][..prims::CORNER_WORDS]
                            .try_into()
                            .expect("CORNER_WORDS words");
                        bodies[used..used + prims::CORNER_WORDS].copy_from_slice(&third);
                        (at, end) = (used - shared, end - shared);
                    }
                    prims.extend_from_slice(&shape.head(set, at as u32));
                    used = end;
                    self.primitives += 1;
                }
                Command::Strip { first, count, .. } => {
                    let k = &mut known.sets[now];
                    if k.context.idle() {
                        continue;
                    }
                    let all = &recorded.strips.triangles;
                    let Some(triangles) = all.get(*first as usize..(first + count) as usize) else {
                        continue;
                    };
                    let size = k.context.corner();
                    // The last vertex written, at the end of the bodies after
                    // the two before it; and the register set of triangles
                    // the batch only counts, once known.
                    let mut written = None;
                    let mut plain = None;
                    for t in triangles {
                        let last = (t.last & !(StripTriangle::FEW | StripTriangle::FAR)) as usize;
                        let Some(v) = (recorded.strips.vertices.get(last - 2..)).and_then(|v| v.first_chunk::<3>())
                        else {
                            continue;
                        };
                        let bbox = t.bbox();
                        if t.last & StripTriangle::FEW != 0 && !k.context.meets_pixels(v, bbox) {
                            continue;
                        }
                        let near = t.last & StripTriangle::FAR == 0;
                        if bodies.len() < used + BODY_WORDS + prims::STRIP_ROOM {
                            bodies.resize((2 * bodies.len()).max(1 << 16), 0);
                        }
                        let set = match plain {
                            Some(set) if near && batch.has(k, &bbox) => {
                                batch.count(&bbox);
                                set
                            }
                            _ => {
                                let vertices = v.each_ref().map(Vertex::from);
                                let shape = if near {
                                    k.context.strip(bbox)
                                } else {
                                    let Some(shape) = prims::shape(4, &k.context, &vertices, room(&mut bodies, used))
                                    else {
                                        continue;
                                    };
                                    shape
                                };
                                let mut to = Lists {
                                    first: (prims.len() / HEAD_WORDS) as u32,
                                    dispatches: &mut dispatches,
                                    data: &mut data,
                                    batches: &mut self.batches,
                                    ended: &mut self.ended,
                                };
                                let prim = batch.place(4, k, &vertices, &shape, &mut to);
                                let set = k.store(prim, &mut sets);
                                if !near {
                                    prims.extend_from_slice(&shape.head(set, used as u32));
                                    used += shape.len;
                                    self.primitives += 1;
                                    (written, plain) = (None, None);
                                    continue;
                                }
                                plain = (prim == shape.prim).then_some(set);
                                set
                            }
                        };
                        // The vertices not there yet: one, or two after one
                        // that draws nothing.
                        let mut new = match written {
                            Some(w) if w + 1 == last => 1,
                            Some(w) if w + 2 == last => 2,
                            _ => 3,
                        };
                        if new == 3 && used >= 2 * size {
                            // A strip going on in another command, perhaps.
                            let mut two = [0; 2 * prims::STRIP_WORDS];
                            k.context.write_corner(&v[0], &mut two, 0);
                            k.context.write_corner(&v[1], &mut two, size);
                            if bodies[used - 2 * size..used] == two[..2 * size] {
                                new = 1;
                            }
                        }
                        for v in &v[3 - new..] {
                            k.context.write_corner(v, &mut bodies, used);
                            used += size;
                        }
                        written = Some(last);
                        prims.extend_from_slice(&prims::strip_head(t, set, (used - 3 * size) as u32));
                        self.primitives += 1;
                    }
                }
                Command::Pixels {
                    bp,
                    bw,
                    psm,
                    x,
                    y,
                    w,
                    first,
                    count,
                    data: pixels,
                } => {
                    let row = (*w).max(1);
                    let (top, last) = (first / row, (first + count.saturating_sub(1)) / row);
                    let mut to = Pages::default();
                    to.transfer(*psm, *bp, *bw, [*x, *y + top], [row, last - top + 1]);
                    if !batch.lets_ahead(&Pages::default(), &to) {
                        batch.flush(&mut dispatches, &mut data, &mut self.batches);
                    } else if batch.clut_sources.overlaps(&to) {
                        batch.load_cluts(&mut dispatches, &mut data);
                    }
                    batch.written.join(&to);
                    let offset = data.len() as u32;
                    data.extend_from_slice(pixels);
                    let bits = texel_ps2::gs::mem::bits(*psm);
                    // (A dispatch takes 65,536 groups of 64 pixels of one: a
                    // whole 2048×2048 pixels.)
                    let words = [offset, *count, *first, *w, *bp, *bw, *psm, bits, *x, *y];
                    let area = [*x, *y + top, row, last - top + 1];
                    if !batch.uploads.takes(&words, area) {
                        batch.uploads.flush(&mut dispatches, &mut data);
                        batch.uploads.takes(&words, area);
                    }
                }
                Command::Copy {
                    sbp,
                    sbw,
                    spsm,
                    sx,
                    sy,
                    dbp,
                    dbw,
                    dpsm,
                    dx,
                    dy,
                    w,
                    h,
                } => {
                    let (mut from, mut to) = (Pages::default(), Pages::default());
                    from.transfer(*spsm, *sbp, *sbw, [*sx, *sy], [*w, *h]);
                    to.transfer(*dpsm, *dbp, *dbw, [*dx, *dy], [*w, *h]);
                    if !batch.lets_ahead(&from, &to) {
                        batch.flush(&mut dispatches, &mut data, &mut self.batches);
                    } else if batch.clut_sources.overlaps(&to) {
                        batch.load_cluts(&mut dispatches, &mut data);
                    }
                    batch.written.join(&to);
                    batch.uploads.flush(&mut dispatches, &mut data);
                    let mut job = Job::default();
                    job.words[..12]
                        .copy_from_slice(&[*sbp, *sbw, *spsm, *w, *dbp, *dbw, *dpsm, *h, *sx, *sy, *dx, *dy]);
                    dispatches.push(Dispatch {
                        kernel: Kernel::Copy,
                        job,
                        groups: (w.div_ceil(8), h.div_ceil(8)),
                    });
                }
                Command::Clut { tex0 } => {
                    // A load waits for the batch's draw (it goes just
                    // before it, into a slot of its own: the draws before
                    // it keep theirs), unless the batch draws into the
                    // CLUT's memory (whole pages; a CLUT is at most 256
                    // words).
                    let block = (*tex0 >> 37) as u32 & 0x3FFF;
                    let mut source = Pages::default();
                    source.add(block / 32);
                    source.add(block / 32 + 1);
                    if batch.writes(&source) {
                        batch.flush(&mut dispatches, &mut data, &mut self.batches);
                    }
                    self.loaded.forget(&std::mem::take(&mut batch.written));
                    // The same load again, its memory as it was: the slot has
                    // it (Colin McRae Rally 2005 goes back and forth between
                    // two CLUTs, 10,000 loads a frame, 58 of them different).
                    let key = Loaded::key(*tex0, self.clut_slot);
                    if let Some(slot) = self.loaded.find(key) {
                        self.clut_slot = slot;
                        continue;
                    }
                    if batch.loads == CLUT_BATCH {
                        batch.flush(&mut dispatches, &mut data, &mut self.batches);
                    }
                    let previous = self.clut_slot;
                    self.clut_slot = self.loaded.add(key, source);
                    batch.clut_sources.join(&source);
                    batch.loads += 1;
                    batch
                        .cluts
                        .push([self.clut_slot, previous, *tex0 as u32, (*tex0 >> 32) as u32]);
                }
            }
        }
        (self.prims, self.sets, self.data, self.dispatches) = (prims, sets, data, dispatches);
        self.bodies = bodies;
        self.open = Open {
            batch,
            known,
            bodies: used,
        };
    }

    /// Draws what `feed` took since the last time.
    pub fn finish(&mut self) {
        let mut prims = std::mem::take(&mut self.prims);
        let mut data = std::mem::take(&mut self.data);
        let mut dispatches = std::mem::take(&mut self.dispatches);
        let mut open = std::mem::take(&mut self.open);
        open.batch.flush(&mut dispatches, &mut data, &mut self.batches);
        // The registers stay known, not where the list had them.
        open.known.sets.iter_mut().for_each(|k| k.stored = None);
        self.open = Open {
            batch: Batch {
                written: open.batch.written,
                number: open.batch.number,
                ..Default::default()
            },
            known: open.known,
            bodies: 0,
        };
        if !dispatches.is_empty() {
            // The register sets go after the primitives (draws find them
            // from job.b.x).
            let first_set = prims.len() as u32;
            prims.extend_from_slice(&self.sets);
            let bodies = std::mem::take(&mut self.bodies);
            self.run(&prims, &bodies[..open.bodies], &data, &dispatches, first_set);
            self.bodies = bodies;
        }
        prims.clear();
        data.clear();
        dispatches.clear();
        self.sets.clear();
        (self.prims, self.data, self.dispatches) = (prims, data, dispatches);
    }

    /// Encodes and submits dispatches, with their primitives and data.
    fn run(&mut self, prims: &[u32], bodies: &[u32], data: &[u32], dispatches: &[Dispatch], first_set: u32) {
        let stride = JOB_STRIDE as usize / 4;
        let mut jobs = std::mem::take(&mut self.jobs);
        jobs.clear();
        jobs.resize(dispatches.len() * stride, 0);
        for (k, d) in dispatches.iter().enumerate() {
            jobs[k * stride..k * stride + d.job.words.len()].copy_from_slice(&d.job.words);
            if let Kernel::Draw = d.kernel {
                jobs[k * stride + 4] = first_set;
            }
        }
        let storage = wgpu::BufferUsages::STORAGE;
        let prims_buffer = self.upload(0, "prims", storage, prims);
        let data_buffer = self.upload(1, "data", storage, data);
        let jobs_buffer = self.upload(2, "jobs", wgpu::BufferUsages::UNIFORM, &jobs);
        let bodies_buffer = self.upload(3, "bodies", storage, bodies);
        let bind = self.bind_group(&prims_buffer, &bodies_buffer, &jobs_buffer, &data_buffer);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("gs") });
        self.write(
            &mut encoder,
            &[
                (&prims_buffer, prims),
                (&bodies_buffer, bodies),
                (&data_buffer, data),
                (&jobs_buffer, &jobs),
            ],
        );
        self.jobs = jobs;
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("gs"),
                timestamp_writes: None,
            });
            for (k, d) in dispatches.iter().enumerate() {
                pass.set_pipeline(match d.kernel {
                    Kernel::Draw => &self.draw,
                    Kernel::Pixels => &self.pixels,
                    Kernel::Copy => &self.copy,
                    Kernel::Clut => &self.clut,
                    Kernel::Snapshot => &self.snapshot,
                });
                pass.set_bind_group(0, &bind, &[(k as u64 * JOB_STRIDE) as u32]);
                pass.dispatch_workgroups(d.groups.0.max(1), d.groups.1.max(1), 1);
            }
        }
        self.queue.submit([encoder.finish()]);
        self.staging.give_back();
    }

    /// Upload buffer `slot`, for `words` (kept from run to run, grown when
    /// too small: no buffer made each frame).
    fn upload(&mut self, slot: usize, label: &str, usage: wgpu::BufferUsages, words: &[u32]) -> wgpu::Buffer {
        // Bindings may not be empty. (The GPU's words are little-endian, as
        // WebAssembly's and the hosts'.)
        let size = (words.len().max(1) * 4) as u64;
        if self.uploads[slot].as_ref().is_none_or(|b| b.size() < size) {
            self.uploads[slot] = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size.next_power_of_two().max(JOB_STRIDE),
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        self.uploads[slot].clone().expect("made above")
    }

    /// Writes each buffer's words, before what `encoder` does next; when
    /// `staged`, through a buffer mapped already, copied on the GPU from
    /// there.
    fn write(&mut self, encoder: &mut wgpu::CommandEncoder, writes: &[(&wgpu::Buffer, &[u32])]) {
        if !self.staged {
            for (buffer, words) in writes.iter().filter(|w| !w.1.is_empty()) {
                self.queue.write_buffer(buffer, 0, bytemuck::cast_slice(words));
            }
            return;
        }
        let size: u64 = writes.iter().map(|w| 4 * w.1.len() as u64).sum();
        let staging = self.staging.take(&self.device, size);
        fill(&staging, writes);
        staging.unmap();
        let mut at = 0;
        for (buffer, words) in writes.iter().filter(|w| !w.1.is_empty()) {
            let n = 4 * words.len() as u64;
            encoder.copy_buffer_to_buffer(&staging, at, buffer, 0, n);
            at += n;
        }
        self.staging.used = Some(staging);
    }

    fn bind_group(
        &self,
        prims: &wgpu::Buffer,
        bodies: &wgpu::Buffer,
        jobs: &wgpu::Buffer,
        data: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gs"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.vram.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: prims.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: jobs,
                        offset: 0,
                        size: wgpu::BufferSize::new(64),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.cluts.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: data.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: self.screen.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: self.snap.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: bodies.as_entire_binding(),
                },
            ],
        })
    }

    /// The displayed picture's read circuit (as `Gs::display`): base, width,
    /// format, position and size, then the background and the alpha over it
    /// (`Shown`); `None` when the display is off.
    fn display_area(p: &Privileged) -> Option<[u32; 9]> {
        let field = |v: u64, lo: u32, n: u32| ((v >> lo) & ((1 << n) - 1)) as u32;
        let Shown {
            dispfb,
            display,
            alpha,
            background,
        } = p.shown()?;
        let magh = field(display, 23, 4) + 1;
        let w = ((field(display, 32, 12) + 1) / magh).clamp(1, 1024);
        let h = p.display_height(display);
        Some([
            field(dispfb, 0, 9) * 32,
            field(dispfb, 9, 6),
            field(dispfb, 15, 5),
            w,
            field(dispfb, 32, 11),
            field(dispfb, 43, 11),
            h,
            background,
            alpha,
        ])
    }

    /// Reads the displayed picture into `screen` (RGBA, one u32 a pixel)
    /// and returns its size.
    fn render_display(&self, p: &Privileged) -> Option<(u32, u32)> {
        let area @ [_, _, _, w, _, _, h, ..] = Self::display_area(p)?;
        if w == 0 || h == 0 {
            return None;
        }
        let mut job = Job::default();
        job.words[..area.len()].copy_from_slice(&area);
        let empty = |label: &str| {
            self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: &[0; 4],
                usage: wgpu::BufferUsages::STORAGE,
            })
        };
        let mut jobs = vec![0u8; JOB_STRIDE as usize];
        for (i, v) in job.words.iter().enumerate() {
            jobs[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        let jobs = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("jobs"),
            contents: &jobs,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind = self.bind_group(&empty("prims"), &empty("bodies"), &jobs, &empty("data"));
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("display") });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("display"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.display);
            pass.set_bind_group(0, &bind, &[0]);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        self.queue.submit([encoder.finish()]);
        Some((w, h))
    }

    /// The displayed picture's size, (0, 0) when the display is off.
    pub fn display_size(p: &Privileged) -> (u32, u32) {
        Self::display_area(p).map_or((0, 0), |a| (a[3], a[6]))
    }

    /// Clears the GS memory (a console reset).
    pub fn clear(&mut self) {
        self.loaded = Loaded::default();
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("clear") });
        encoder.clear_buffer(&self.vram, 0, None);
        self.queue.submit([encoder.finish()]);
    }

    /// Shows the displayed picture on the surface, `width`×`height` pixels,
    /// scaled to fill it (`smooth`: bilinear, else nearest), with a half
    /// hidden (netplay's split screen: 1 top, 2 bottom, 3 left, 4 right; 0
    /// none). Without a surface, or with the display off, it shows nothing.
    pub fn present(&mut self, p: &Privileged, width: u32, height: u32, smooth: bool, hidden: u32) {
        let Some((w, h)) = (if self.output.is_some() {
            self.render_display(p)
        } else {
            None
        }) else {
            return;
        };
        let Some(output) = self.output.as_mut() else {
            return;
        };
        output.show(
            &self.device,
            &self.queue,
            &self.screen,
            (w, h),
            (width, height),
            (smooth, hidden, self.ratio),
        );
    }

    /// The GS memory and the CLUT draws use now, for a save state: copied
    /// when called (later commands do not change them), ready when the
    /// future is (natively, at once).
    pub fn read_state(&self) -> impl std::future::Future<Output = (Vec<u32>, Vec<u32>)> + 'static {
        let cluts = u64::from(self.clut_slot) * 256 * 4;
        let read = self.copy_out(&[(&self.vram, 0, VRAM_WORDS), (&self.cluts, cluts, 256)]);
        async move {
            let mut out = read.await;
            let clut = out.split_off(VRAM_WORDS as usize);
            (out, clut)
        }
    }

    /// `words` words of the GS memory from `first` on, as `read_state`.
    pub fn read_memory(&self, first: u32, words: u32) -> impl std::future::Future<Output = Vec<u32>> + 'static {
        self.copy_out(&[(&self.vram, u64::from(first) * 4, u64::from(words))])
    }

    /// An empty submission: Firefox looks whether the GPU is done with what
    /// it was given when more comes, else every now and then only (a
    /// readback alone took 50 ms).
    pub fn poke(&self) {
        self.queue.submit([]);
    }

    /// Parts of buffers (from which byte, how many words) one after another,
    /// copied when called.
    fn copy_out(&self, parts: &[(&wgpu::Buffer, u64, u64)]) -> impl std::future::Future<Output = Vec<u32>> + use<> {
        let words: u64 = parts.iter().map(|p| p.2).sum();
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("state"),
            size: words * 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut at = 0;
        for &(buffer, from, n) in parts {
            encoder.copy_buffer_to_buffer(buffer, from, &staging, at, n * 4);
            at += n * 4;
        }
        self.queue.submit([encoder.finish()]);
        let mapped = Mapped::default();
        let signal = mapped.0.clone();
        staging.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let mut s = signal.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.0 = Some(r.is_ok());
            if let Some(w) = s.1.take() {
                w.wake();
            }
        });
        #[cfg(not(target_arch = "wasm32"))]
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        async move {
            let ok = mapped.await;
            let out = match staging.slice(..).get_mapped_range() {
                Ok(view) if ok => view.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).collect(),
                _ => vec![0; words as usize],
            };
            staging.unmap();
            out
        }
    }

    /// Everything submitted so far, done by the GPU: a future to await (in
    /// browsers; natively, something else must poll the device).
    pub fn work_done(&self) -> impl std::future::Future<Output = ()> + 'static {
        let done = Mapped::default();
        let signal = done.0.clone();
        self.queue.on_submitted_work_done(move || {
            let mut s = signal.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.0 = Some(true);
            if let Some(w) = s.1.take() {
                w.wake();
            }
        });
        async move {
            done.await;
        }
    }

    /// Restores the GS memory and the CLUT draws use (from a save state).
    pub fn restore(&mut self, vram: &[u32], clut: &[u32]) {
        let bytes = |w: &[u32]| w.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let n = vram.len().min(VRAM_WORDS as usize);
        self.queue.write_buffer(&self.vram, 0, &bytes(&vram[..n]));
        self.clut_slot = 0;
        self.loaded = Loaded::default();
        self.queue
            .write_buffer(&self.cluts, 0, &bytes(&clut[..clut.len().min(256)]));
        self.queue.submit([]);
    }

    /// Waits for the card to have done all it was given (natively).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn wait(&self) {
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }

    /// Copies `words` 32-bit words of a buffer back (native: blocking).
    #[cfg(not(target_arch = "wasm32"))]
    fn read_back(&self, buffer: &wgpu::Buffer, words: u64) -> Vec<u32> {
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: words * 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(buffer, 0, &staging, 0, words * 4);
        self.queue.submit([encoder.finish()]);
        let slice = staging.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let out = match slice.get_mapped_range() {
            Ok(view) => view.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).collect(),
            Err(_) => vec![0; words as usize],
        };
        staging.unmap();
        out
    }

    /// The GS memory (native: for tests and comparisons).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_vram(&self) -> Vec<u32> {
        self.read_back(&self.vram, VRAM_WORDS)
    }

    /// Shows pictures on `target` from now on (native: windows come and go).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn attach(&mut self, target: impl Into<wgpu::SurfaceTarget<'static>>) -> Result<(), String> {
        self.detach();
        let (instance, adapter) = self.kept.as_ref().ok_or("no GPU instance kept")?;
        let surface = instance
            .create_surface(target)
            .map_err(|e| format!("no GPU surface: {e}"))?;
        if surface.get_capabilities(adapter).formats.is_empty() {
            return Err("the graphics card cannot show pictures in this window".into());
        }
        self.output = Some(Output::new(&self.device, surface, adapter, None));
        Ok(())
    }

    /// Shows pictures nowhere, before the window goes.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn detach(&mut self) {
        if self.output.take().is_some() {
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        }
    }

    /// The displayed picture, as RGBA8888, and its size (native).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn display(&self, p: &Privileged) -> Option<(usize, usize, Vec<u8>)> {
        let (w, h) = self.render_display(p)?;
        let words = self.read_back(&self.screen, u64::from(w * h));
        Some((
            w as usize,
            h as usize,
            words.iter().flat_map(|v| v.to_le_bytes()).collect(),
        ))
    }
}

/// Writes each list's words into a mapped buffer, one after the other.
#[cfg(not(target_arch = "wasm32"))]
fn fill(mapped: &wgpu::Buffer, writes: &[(&wgpu::Buffer, &[u32])]) {
    let mut view = mapped.get_mapped_range_mut(..).expect("mapped");
    let mut at = 0;
    for (_, words) in writes {
        let n = 4 * words.len();
        view.slice(at..at + n).copy_from_slice(bytemuck::cast_slice(words));
        at += n;
    }
}

/// Writes each list's words into a mapped buffer, one after the other:
/// straight into the browser's own mapping (wgpu's view of it would be
/// copied here first, then back).
#[cfg(target_arch = "wasm32")]
fn fill(mapped: &wgpu::Buffer, writes: &[(&wgpu::Buffer, &[u32])]) {
    let buffer = mapped.as_webgpu().expect("WebGPU");
    let range = js_sys::Uint32Array::new(&buffer.get_mapped_range().expect("mapped"));
    let mut at = 0;
    for (_, words) in writes {
        let n = words.len() as u32;
        range.subarray(at, at + n).copy_from(words);
        at += n;
    }
}

/// A buffer's mapping: done (and whether it worked), and who waits.
#[derive(Default)]
struct Mapped(Arc<Mutex<(Option<bool>, Option<std::task::Waker>)>>);

impl std::future::Future for Mapped {
    type Output = bool;

    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<bool> {
        let mut s = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match s.0 {
            Some(ok) => std::task::Poll::Ready(ok),
            None => {
                s.1 = Some(cx.waker().clone());
                std::task::Poll::Pending
            }
        }
    }
}

/// Draws gathered for one dispatch.
#[derive(Default)]
struct Batch {
    first: u32,
    count: usize,
    tiles: Tiles,
    /// The memory it draws into, by layout, and reads.
    writes: Vec<Written>,
    reads: Vec<Read>,
    /// CLUT loads before its draw: slot, the slot it starts from, TEX0.
    cluts: Vec<[u32; 4]>,
    /// The transfers that go before them all.
    uploads: Uploads,
    /// The memory they read.
    clut_sources: Pages,
    /// How many there were, those done already (`load_cluts`) too.
    loads: usize,
    /// What its primitives read of the snapshot: GS memory copied before
    /// the draw.
    snapshot: Pages,
    /// Which batch this is (`Known::seen`).
    number: u64,
    /// The memory written by the batches before it, and transfers, since CLUT
    /// loads last looked (`Loaded::forget`).
    written: Pages,
}

/// What the CLUT slots hold: a load done already is not done again.
#[derive(Default)]
struct Loaded {
    /// The last slot written; they are written in turn.
    head: u32,
    /// Those found last first, more or less: `KEPT` at most.
    slots: Vec<Slot>,
}

struct Slot {
    key: ClutKey,
    slot: u32,
    /// The memory it was loaded from.
    source: Pages,
}

/// All that makes a load's outcome but the memory it reads: the fields of
/// TEX0 that count, and for 16 entries, the slot the others come from.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ClutKey {
    fields: u32,
    previous: Option<u32>,
}

impl Loaded {
    const KEPT: usize = 64;

    fn key(tex0: u64, previous: u32) -> ClutKey {
        let field = |at: u32, bits: u32| (tex0 >> at) as u32 & ((1 << bits) - 1);
        // (As the shader's `clut_entry`.)
        let format = match field(51, 4) {
            1 => 0,
            f => f,
        };
        let memory = field(37, 14) | format << 14;
        if texel_ps2::gs::mem::bits(field(20, 6)) == 8 {
            ClutKey {
                fields: memory,
                previous: None,
            }
        } else {
            ClutKey {
                fields: memory | field(56, 4) << 18,
                previous: Some(previous),
            }
        }
    }

    /// The slot that holds this load. Not one written long ago: its turn to
    /// be written again could come within the batch that would draw with it
    /// (loads go before the batch's draw).
    fn find(&mut self, key: ClutKey) -> Option<u32> {
        let at = self.slots.iter().position(|s| s.key == key)?;
        let slot = self.slots[at].slot;
        if (self.head + CLUT_SLOTS - slot) % CLUT_SLOTS >= CLUT_SLOTS / 2 {
            self.slots.swap_remove(at);
            return None;
        }
        self.slots.swap(0, at);
        Some(slot)
    }

    /// The next slot, for a load not found.
    fn add(&mut self, key: ClutKey, source: Pages) -> u32 {
        self.head = (self.head + 1) % CLUT_SLOTS;
        let slot = self.head;
        self.slots.retain(|s| s.slot != slot && s.key.previous != Some(slot));
        self.slots.truncate(Self::KEPT - 1);
        self.slots.insert(0, Slot { key, slot, source });
        slot
    }

    /// Those loaded from memory written since.
    fn forget(&mut self, written: &Pages) {
        if *written != Pages::default() {
            self.slots.retain(|s| !s.source.overlaps(written));
        }
    }
}

/// How a batch's draws of some registers read their texture.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reads {
    /// None of its pages are drawn into.
    Apart,
    /// Some are, harmlessly: these bytes, through this layout when each
    /// pixel reads its own word (`prims::harmless`).
    Itself((u8, Option<u32>)),
}

/// Where a batch has draws of some registers that read all of their
/// texture, all in the same way: cells of 64×32 pixels, the smallest page. A
/// later one with the same registers that reads so too, within those, writes
/// and reads nothing the batch does not already: it cannot conflict with it
/// (what came between, with these registers or others, would have ended the
/// batch, conflicting with those before).
struct Seen {
    reads: Reads,
    /// The cells' rows, a bit a column (the GS draws within 2048 pixels).
    rows: [u32; 64],
    any: bool,
}

impl Default for Seen {
    fn default() -> Self {
        Self {
            reads: Reads::Apart,
            rows: [0; 64],
            any: false,
        }
    }
}

/// The cell of 64×32 pixels an area is in (its row and column), if in one.
#[inline]
fn one_cell(bbox: &[i32; 4]) -> Option<(usize, usize)> {
    let [x0, y0, x1, y1] = *bbox;
    ((x0 ^ (x1 - 1)) >> 6 == 0 && (y0 ^ (y1 - 1)) >> 5 == 0).then_some((y0 as usize >> 5 & 63, x0 as usize >> 6 & 31))
}

impl Seen {
    /// A covered area's rows of cells, and its columns' bits.
    fn cells(bbox: &[i32; 4]) -> (std::ops::RangeInclusive<usize>, u32) {
        let [x0, y0, x1, y1] = *bbox;
        let (first, last) = (x0 as u32 >> 6 & 31, (x1 - 1) as u32 >> 6 & 31);
        let columns = (u32::MAX << first) & (u32::MAX >> (31 - last));
        ((y0 as usize >> 5 & 63)..=((y1 - 1) as usize >> 5 & 63), columns)
    }

    #[inline]
    fn has(&self, bbox: &[i32; 4]) -> bool {
        if !self.any {
            return false;
        }
        if let Some((row, column)) = one_cell(bbox) {
            return self.rows[row] >> column & 1 != 0;
        }
        let (rows, columns) = Self::cells(bbox);
        self.rows[rows].iter().all(|r| r & columns == columns)
    }

    fn add(&mut self, bbox: &[i32; 4], reads: Reads) {
        if self.any && self.reads != reads {
            return;
        }
        self.reads = reads;
        let (rows, columns) = Self::cells(bbox);
        for r in &mut self.rows[rows] {
            *r |= columns;
        }
        self.any = true;
    }
}

impl Batch {
    /// Whether `p` must wait for the batch: a thread per pixel runs the
    /// batch's primitives in order, but threads run in no order, so `p` may
    /// not read what the batch writes, write what it reads, or write what it
    /// writes through another layout (another thread's pixel). Reading other
    /// bytes of a word than those written is fine, or a pixel's own; writing
    /// them is not (a thread stores a 32-bit pixel's whole word, its masked
    /// bytes as they were).
    fn conflicts(&self, p: &Prim) -> Option<usize> {
        let raw = p.reads.as_ref().is_some_and(|r| self.writes.iter().any(|w| w.meets(r)));
        let war = p.writes.iter().flatten().any(|w| self.reads.iter().any(|r| w.meets(r)));
        let waw = p.writes.iter().flatten().any(|w| {
            self.writes
                .iter()
                .any(|o| (o.layout != w.layout || o.wide || w.wide) && o.pages.overlaps(&w.pages))
        });
        if raw {
            Some(0)
        } else if war {
            Some(1)
        } else if waw {
            Some(2)
        } else {
            None
        }
    }

    /// Whether the batch has draws of these registers over all of `bbox`,
    /// apart from what they read: one more does nothing they did not, and is
    /// only counted.
    #[inline]
    fn has(&self, k: &Known, bbox: &[i32; 4]) -> bool {
        let (number, seen) = &k.seen;
        self.count < BATCH && *number == self.number && seen.reads == Reads::Apart && seen.has(bbox)
    }

    /// A primitive more: the batch ends first if it must wait for it. Its
    /// PRIM, as `prims::memory` leaves it.
    fn place(&mut self, kind: u32, k: &mut Known, v: &[Vertex], shape: &prims::Shape, to: &mut Lists) -> u32 {
        let c = &k.context;
        // Where the batch has the same registers' draws already, it can do
        // nothing they did not: only counted.
        let (seen_in, seen) = &mut k.seen;
        if self.count < BATCH
            && *seen_in == self.number
            && seen.has(&shape.bbox)
            && match seen.reads {
                Reads::Apart => true,
                Reads::Itself(r) => prims::harmless(c, shape) == Some(r),
            }
        {
            self.count(&shape.bbox);
            return shape.prim;
        }
        let mut p = prims::memory(kind, c, v, shape);
        let mut why = if self.count == BATCH {
            Some(3)
        } else {
            self.conflicts(&p)
        };
        // (Past the buffer's width, it conflicts with its like.)
        let mut whole = !p.writes.iter().flatten().any(|w| w.wide);
        if matches!(why, Some(0 | 1)) {
            // Its texture's memory is in the way: what it samples may not be.
            p.reads = p.reads.and_then(|r| prims::sampled(c, v, shape, &r));
            whole = false;
            why = self.conflicts(&p);
        }
        if let Some(why) = why {
            to.ended[why] += 1;
            self.flush(to.dispatches, to.data, to.batches);
        }
        if self.count == 0 {
            self.first = to.first;
        }
        self.add(&p);
        if whole {
            let reads = if p.touches_itself() {
                prims::harmless(c, shape).map(Reads::Itself)
            } else {
                Some(Reads::Apart)
            };
            if let Some(reads) = reads {
                if *seen_in != self.number {
                    *seen = Seen::default();
                    *seen_in = self.number;
                }
                seen.add(&p.bbox, reads);
            }
        }
        p.prim
    }

    fn writes(&self, pages: &Pages) -> bool {
        self.writes.iter().any(|w| w.pages.overlaps(pages))
    }

    /// Whether a transfer reading `from` and writing `to` may go before the
    /// batch, which then goes on: none of its primitives so far writes what
    /// it reads, nor reads or writes what it writes. (Games upload a texture
    /// or a CLUT just before the few triangles that use it.) The batch's CLUT
    /// loads from `to` go before it (`load_cluts`).
    fn lets_ahead(&self, from: &Pages, to: &Pages) -> bool {
        !self.writes(from) && !self.writes(to) && !self.reads.iter().any(|r| r.pages.overlaps(to))
    }

    /// Dispatches the CLUT loads so far (in one dispatch): before the
    /// batch's draw, each into a slot no primitive before it uses.
    fn load_cluts(&mut self, dispatches: &mut Vec<Dispatch>, data: &mut Vec<u32>) {
        if !self.cluts.is_empty() {
            self.uploads.flush(dispatches, data);
            let mut job = Job::default();
            job.words[..2].copy_from_slice(&[data.len() as u32, self.cluts.len() as u32]);
            data.extend(self.cluts.drain(..).flatten());
            dispatches.push(Dispatch {
                kernel: Kernel::Clut,
                job,
                groups: (4, 1),
            });
        }
        self.clut_sources = Pages::default();
    }

    /// A primitive more, over `bbox`.
    fn count(&mut self, bbox: &[i32; 4]) {
        self.tiles.add(bbox, self.count);
        self.count += 1;
    }

    fn add(&mut self, p: &Prim) {
        self.count(&p.bbox);
        if let (true, Some(r)) = (p.prim & prims::PRIM_SNAPSHOT != 0, &p.reads) {
            self.snapshot.join(&r.pages);
        }
        for w in p.writes.iter().flatten() {
            match self
                .writes
                .iter_mut()
                .find(|o| (o.layout, o.lanes, o.wide) == (w.layout, w.lanes, w.wide))
            {
                Some(o) => o.pages.join(&w.pages),
                None => self.writes.push(*w),
            }
        }
        if let Some(r) = &p.reads {
            match self.reads.iter_mut().find(|o| (o.lanes, o.own) == (r.lanes, r.own)) {
                Some(o) => o.pages.join(&r.pages),
                None => self.reads.push(*r),
            }
        }
    }

    /// Dispatches the batch: its CLUT loads (in one dispatch), then its
    /// draw.
    fn flush(&mut self, dispatches: &mut Vec<Dispatch>, data: &mut Vec<u32>, batches: &mut u64) {
        self.uploads.flush(dispatches, data);
        // The snapshot is GS memory as the batch begins: as before its
        // primitives that read it (none reads what one before it in the
        // batch writes: see `conflicts`).
        // Only the pages they can read: all 4 MB each time was most of the
        // GPU's work in some games. (A few pages more cost less than another
        // dispatch.)
        for (first, count) in self.snapshot.runs(32) {
            let mut job = Job::default();
            job.words[..2].copy_from_slice(&[first * PAGE_WORDS, count * PAGE_WORDS]);
            dispatches.push(Dispatch {
                kernel: Kernel::Snapshot,
                job,
                groups: (count * PAGE_WORDS / 64, 1),
            });
        }
        self.load_cluts(dispatches, data);
        for w in &self.writes {
            self.written.join(&w.pages);
        }
        let mut tiles = std::mem::take(&mut self.tiles);
        let uploads = std::mem::take(&mut self.uploads);
        if self.count > 0 {
            let mut job = Job::default();
            job.words[..3].copy_from_slice(&[self.first, self.count as u32, data.len() as u32]);
            let count = tiles.drain(data);
            dispatches.push(Dispatch {
                kernel: Kernel::Draw,
                job,
                // The groups of 8×8 pixels in a tile, and the tiles.
                groups: (32, count),
            });
            *batches += 1;
        }
        *self = Batch {
            tiles,
            uploads,
            written: self.written,
            number: self.number + 1,
            ..Default::default()
        };
    }
}

/// Transfers from the console's memory one after the other, to different
/// blocks (of 64 words): one dispatch does them all, in any order. (Games
/// send a texture's levels and its CLUT each by itself, thousands a frame,
/// and the card takes as long between two dispatches as for one.)
#[derive(Default)]
struct Uploads {
    /// Ten words each, as the shader reads them.
    transfers: Vec<[u32; 10]>,
    /// Groups of 64 pixels: the transfer, and which of its groups.
    groups: Vec<u32>,
    /// The blocks they write, a bit each.
    blocks: Vec<u64>,
    /// Those of the transfer looked at.
    new: Vec<u32>,
}

impl Uploads {
    /// Groups a dispatch has, from which on it takes no more transfers.
    const FULL: usize = 16384;

    /// A transfer more, over `area` (x, y, width, height), unless it may
    /// write a pixel another does.
    fn takes(&mut self, words: &[u32; 10], area: [u32; 4]) -> bool {
        let [_, count, _, _, bp, bw, psm, ..] = *words;
        if count == 0 {
            return true;
        }
        if self.groups.len() >= Self::FULL {
            return false;
        }
        self.blocks.resize(256, 0);
        self.new.clear();
        // (A block is 8×8 pixels, or a multiple.)
        let [x, y, w, h] = area;
        for row in y >> 3..=(y + h.max(1) - 1) >> 3 {
            for column in x >> 3..=(x + w.max(1) - 1) >> 3 {
                let word = texel_ps2::gs::mem::word_of(psm, bp, bw, column * 8 % 2048, row * 8 % 2048);
                let block = word >> 6 & 0x3FFF;
                if self.blocks[block as usize / 64] >> (block % 64) & 1 != 0 {
                    return false;
                }
                if self.new.last() != Some(&block) {
                    self.new.push(block);
                }
            }
        }
        for block in &self.new {
            self.blocks[*block as usize / 64] |= 1 << (block % 64);
        }
        let n = self.transfers.len() as u32;
        self.transfers.push(*words);
        self.groups.extend((0..count.div_ceil(64)).map(|k| n | k << 16));
        true
    }

    fn flush(&mut self, dispatches: &mut Vec<Dispatch>, data: &mut Vec<u32>) {
        if self.transfers.is_empty() {
            return;
        }
        let groups = self.groups.len() as u32;
        if groups != 0 {
            let mut job = Job::default();
            job.words[..2].copy_from_slice(&[data.len() as u32, groups]);
            data.append(&mut self.groups);
            data.extend(self.transfers.iter().flatten());
            // Up to 65535 groups along x, then rows of them.
            dispatches.push(Dispatch {
                kernel: Kernel::Pixels,
                job,
                groups: (groups.min(65535), groups.div_ceil(65535)),
            });
        }
        self.transfers.clear();
        self.blocks.fill(0);
    }
}

/// The tiles of 64×32 pixels a batch draws in, each with which of the batch's
/// primitives meet it, by runs of 32 (a bit each, `BATCH` / 32 of them): the
/// card looks at no others. (Every group of pixels in the area a batch covers
/// looking at all of its primitives was most of the card's work.)
#[derive(Default)]
struct Tiles {
    /// Each tile's runs, `Seen`'s rows of columns; empty until one is used.
    runs: Vec<u32>,
    /// Those with any.
    used: Vec<u32>,
}

impl Tiles {
    /// The batch's primitive `n` covers `bbox`.
    #[inline]
    fn add(&mut self, bbox: &[i32; 4], n: usize) {
        if self.runs.is_empty() {
            self.runs.resize(64 * 32, 0);
        }
        // Most are in one.
        if let Some((row, column)) = one_cell(bbox)
            && let Some(runs) = self.runs.get_mut(row << 5 | column)
        {
            if *runs == 0 {
                self.used.push((row << 5 | column) as u32);
            }
            *runs |= 1 << (n / 32);
            return;
        }
        let [x0, y0, x1, y1] = bbox.map(|v| v as usize);
        let bit = 1 << (n / 32);
        for row in y0 >> 5..=(y1 - 1) >> 5 {
            for column in x0 >> 6..=(x1 - 1) >> 6 {
                let tile = (row & 63) << 5 | (column & 31);
                let runs = &mut self.runs[tile];
                if *runs == 0 {
                    self.used.push(tile as u32);
                }
                *runs |= bit;
            }
        }
    }

    /// Writes them for the card, two words each (the tile, its runs), and
    /// forgets them: how many.
    fn drain(&mut self, data: &mut Vec<u32>) -> u32 {
        for &tile in &self.used {
            data.extend([tile, std::mem::take(&mut self.runs[tile as usize])]);
        }
        let count = self.used.len();
        self.used.clear();
        count as u32
    }
}

/// A surface the picture is shown on, and the pipeline scaling it there.
struct Output {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
}

impl Output {
    fn new(
        device: &wgpu::Device,
        surface: wgpu::Surface<'static>,
        adapter: &wgpu::Adapter,
        wanted: Option<wgpu::TextureFormat>,
    ) -> Self {
        let caps = surface.get_capabilities(adapter);
        // Colours as they are (as a 2D canvas shows them): not sRGB-encoded.
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| wanted.map_or(!f.has_srgb_suffix(), |w| *f == w))
            .unwrap_or(caps.formats[0]);
        let alpha_mode = if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
            wgpu::CompositeAlphaMode::Opaque
        } else {
            caps.alpha_modes[0]
        };
        // Natively, a picture never waits for the display: the next one
        // takes its place (`Mailbox`), where that is possible.
        let present_mode =
            if cfg!(not(target_arch = "wasm32")) && caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
                wgpu::PresentMode::Mailbox
            } else {
                wgpu::PresentMode::Fifo
            };
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: 0,
            height: 0,
            present_mode,
            desired_maximum_frame_latency: 1,
            alpha_mode,
            view_formats: Vec::new(),
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("present.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("present.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("present"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("present"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("present"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            surface,
            config,
            layout,
            pipeline,
        }
    }

    fn show(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &wgpu::Buffer,
        picture: (u32, u32),
        size: (u32, u32),
        (smooth, hidden, ratio): (bool, u32, Option<f32>),
    ) {
        let size = (size.0.max(1), size.1.max(1));
        if (self.config.width, self.config.height) != size {
            self.config.width = size.0;
            self.config.height = size.1;
            self.surface.configure(device, &self.config);
        }
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            _ => {
                // Lost or outdated (resized): set up again, show the next one.
                self.surface.configure(device, &self.config);
                return;
            }
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut uniform = [0u8; 16];
        for (i, v) in [picture.0, picture.1, u32::from(smooth), hidden].iter().enumerate() {
            uniform[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("view"),
            contents: &uniform,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("present"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: screen.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: uniform.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("present") });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("present"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind, &[]);
            if let Some(ratio) = ratio {
                let (w, h) = (size.0 as f32, size.1 as f32);
                let (vw, vh) = ((h * ratio).min(w).round(), (w / ratio).min(h).round());
                pass.set_viewport(
                    ((w - vw) / 2.0).floor(),
                    ((h - vh) / 2.0).floor(),
                    vw.max(1.0),
                    vh.max(1.0),
                    0.0,
                    1.0,
                );
            }
            pass.draw(0..3, 0..1);
        }
        queue.submit([encoder.finish()]);
        queue.present(frame);
    }
}
