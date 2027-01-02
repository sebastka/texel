//! What is asked of the graphics card, in order, and its buffers.

use crate::{NINTHS, WORDS};
use std::future::Future;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// Words between two jobs: where a uniform may begin.
const JOB: usize = 64;

pub type Job = [u32; 8];

pub enum Op {
    /// Words to memory (or its ninth bits): from where in `sent`, to where,
    /// how many.
    Send {
        ninths: bool,
        from: u32,
        to: u32,
        count: u32,
    },
    Patch {
        job: Job,
        groups: u32,
    },
    Draw {
        job: Job,
        groups: u32,
    },
}

/// Lists the shader reads, in this order in its bindings.
const LISTS: usize = 5;

pub struct Card {
    pub adapter: String,
    device: wgpu::Device,
    queue: wgpu::Queue,
    lost: Arc<AtomicBool>,
    /// What it refused first.
    refused: Arc<Mutex<Option<String>>>,
    layout: wgpu::BindGroupLayout,
    draw: wgpu::ComputePipeline,
    patch: wgpu::ComputePipeline,
    ram: wgpu::Buffer,
    ninth: wgpu::Buffer,
    /// Primitives, states, texture memories, tiles' lists, jobs.
    lists: [wgpu::Buffer; LISTS],
    group: Option<wgpu::BindGroup>,
    staging: Staging,
    reading: Arc<Mutex<Vec<wgpu::Buffer>>>,
    /// What waits to be sent.
    pub ops: Vec<Op>,
    pub sent: Vec<u32>,
    pub prims: Vec<u32>,
    pub states: Vec<u32>,
    pub textures: Vec<u32>,
    pub bins: Vec<u32>,
}

fn buffer(device: &wgpu::Device, label: &str, size: u64, usage: wgpu::BufferUsages) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: usage | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    })
}

fn usage(list: usize) -> wgpu::BufferUsages {
    if list + 1 == LISTS {
        wgpu::BufferUsages::UNIFORM
    } else {
        wgpu::BufferUsages::STORAGE
    }
}

impl Card {
    pub async fn new() -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                ..Default::default()
            })
            .await
            .map_err(|e| format!("no GPU adapter: {e}"))?;
        let info = adapter.get_info();
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("rdp"),
                ..Default::default()
            })
            .await
            .map_err(|e| format!("no GPU device: {e}"))?;
        let lost = Arc::new(AtomicBool::new(false));
        let refused = Arc::new(Mutex::new(None));
        let (gone, said, why) = (lost.clone(), lost.clone(), refused.clone());
        device.set_device_lost_callback(move |_, _| gone.store(true, Ordering::Relaxed));
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
            said.store(true, Ordering::Relaxed);
            why.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_or_insert(e.to_string());
        }));
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rdp.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("rdp.wgsl").into()),
        });
        let entry = |binding: u32, ty: wgpu::BufferBindingType| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: ty == wgpu::BufferBindingType::Uniform,
                min_binding_size: None,
            },
            count: None,
        };
        let storage = |read_only| wgpu::BufferBindingType::Storage { read_only };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rdp"),
            entries: &[
                entry(0, storage(false)),
                entry(1, storage(false)),
                entry(2, storage(true)),
                entry(3, storage(true)),
                entry(4, storage(true)),
                entry(5, storage(true)),
                entry(6, wgpu::BufferBindingType::Uniform),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rdp"),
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
        // Browsers keep the card's name to themselves.
        let name = if info.name.is_empty() {
            String::new()
        } else {
            format!("{} ({:?})", info.name, info.backend)
        };
        Ok(Self {
            adapter: name,
            draw: pipeline("draw"),
            patch: pipeline("patch_words"),
            ram: buffer(&device, "ram", 4096, wgpu::BufferUsages::STORAGE),
            ninth: buffer(&device, "ninth", 4096, wgpu::BufferUsages::STORAGE),
            lists: std::array::from_fn(|k| buffer(&device, "list", 1 << 16, usage(k))),
            group: None,
            staging: Staging::default(),
            reading: Arc::default(),
            layout,
            lost,
            refused,
            device,
            queue,
            ops: Vec::new(),
            sent: Vec::new(),
            prims: Vec::new(),
            states: Vec::new(),
            textures: Vec::new(),
            bins: Vec::new(),
        })
    }

    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }

    /// Why, if it said.
    pub fn refused(&self) -> Option<String> {
        self.refused.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn poker(&self) -> Poker {
        Poker(self.queue.clone())
    }

    /// Starts over, with a memory of so many bytes.
    pub fn start(&mut self, memory: usize) {
        self.ops.clear();
        for list in [
            &mut self.sent,
            &mut self.prims,
            &mut self.states,
            &mut self.textures,
            &mut self.bins,
        ] {
            list.clear();
        }
        let size = (memory as u64).max(4096);
        if self.ram.size() != size {
            self.ram = buffer(&self.device, "ram", size, wgpu::BufferUsages::STORAGE);
            self.ninth = buffer(&self.device, "ninth", size / 8, wgpu::BufferUsages::STORAGE);
            self.group = None;
        }
    }

    /// Words to memory, or to its ninth bits, in their turn.
    pub fn send(&mut self, ninths: bool, to: u32, words: impl Iterator<Item = u32>) {
        let from = self.sent.len() as u32;
        self.sent.extend(words);
        let count = self.sent.len() as u32 - from;
        self.ops.push(Op::Send {
            ninths,
            from,
            to,
            count,
        });
    }

    /// Gives the card all that waits.
    pub fn submit(&mut self) {
        if self.ops.is_empty() {
            return;
        }
        let ops = std::mem::take(&mut self.ops);
        let mut jobs = Vec::with_capacity(ops.len() * JOB);
        for op in &ops {
            if let Op::Patch { job, .. } | Op::Draw { job, .. } = op {
                jobs.extend(job);
                jobs.resize(jobs.len().next_multiple_of(JOB), 0);
            }
        }
        let lists = [&self.prims, &self.states, &self.textures, &self.bins, &jobs];
        for (k, list) in lists.iter().enumerate() {
            let size = (4 * list.len() as u64).next_power_of_two();
            if self.lists[k].size() < size {
                self.lists[k] = buffer(&self.device, "list", size, usage(k));
                self.group = None;
            }
        }
        let group = self.group.get_or_insert_with(|| {
            let all = [&self.ram, &self.ninth].into_iter().chain(&self.lists).enumerate();
            let entries: Vec<_> = all
                .map(|(k, b)| wgpu::BindGroupEntry {
                    binding: k as u32,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: b,
                        offset: 0,
                        // (A job, of many.)
                        size: if k == 1 + LISTS {
                            wgpu::BufferSize::new(32)
                        } else {
                            None
                        },
                    }),
                })
                .collect();
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rdp"),
                layout: &self.layout,
                entries: &entries,
            })
        });
        let all: [&[u32]; 1 + LISTS] = [&self.sent, &self.prims, &self.states, &self.textures, &self.bins, &jobs];
        let size = 4 * all.iter().map(|l| l.len() as u64).sum::<u64>();
        let staging = self.staging.take(&self.device, size);
        fill(&staging, &all);
        staging.unmap();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut at = 4 * self.sent.len() as u64;
        for (list, to) in all[1..].iter().zip(&self.lists) {
            let n = 4 * list.len() as u64;
            if n != 0 {
                encoder.copy_buffer_to_buffer(&staging, at, to, 0, n);
            }
            at += n;
        }
        let mut number = 0;
        let mut ops = ops.iter().peekable();
        while let Some(op) = ops.peek() {
            if let Op::Send {
                ninths,
                from,
                to,
                count,
            } = op
            {
                let buffer = if *ninths { &self.ninth } else { &self.ram };
                let bytes = |v: &u32| 4 * u64::from(*v);
                encoder.copy_buffer_to_buffer(&staging, bytes(from), buffer, bytes(to), bytes(count));
                ops.next();
                continue;
            }
            let mut pass = encoder.begin_compute_pass(&Default::default());
            while let Some(Op::Patch { groups, .. } | Op::Draw { groups, .. }) = ops.peek() {
                let draws = matches!(ops.next(), Some(Op::Draw { .. }));
                pass.set_pipeline(if draws { &self.draw } else { &self.patch });
                pass.set_bind_group(0, &*group, &[number * 4 * JOB as u32]);
                pass.dispatch_workgroups(*groups, 1, 1);
                number += 1;
            }
        }
        self.queue.submit([encoder.finish()]);
        self.staging.give_back(staging);
        for list in [
            &mut self.sent,
            &mut self.prims,
            &mut self.states,
            &mut self.textures,
            &mut self.bins,
        ] {
            list.clear();
        }
    }

    /// Pages as they are once all submitted is done: their words, then their
    /// ninth bits.
    pub fn copy_out(&self, runs: &[Range<u32>]) -> impl Future<Output = Vec<u32>> + use<> {
        let pages: u32 = runs.iter().map(|r| r.end - r.start).sum();
        let words = pages * (WORDS + NINTHS);
        let size = 4 * u64::from(words);
        let kept = {
            let mut reading = self.reading.lock().unwrap_or_else(PoisonError::into_inner);
            reading
                .iter()
                .position(|b| b.size() >= size)
                .map(|k| reading.swap_remove(k))
        };
        let staging = kept.unwrap_or_else(|| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("read"),
                size: size.next_power_of_two().max(1 << 18),
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut at = 0;
        for (buffer, each) in [(&self.ram, WORDS), (&self.ninth, NINTHS)] {
            for run in runs {
                let (from, n) = (
                    4 * u64::from(run.start * each),
                    4 * u64::from((run.end - run.start) * each),
                );
                encoder.copy_buffer_to_buffer(buffer, from, &staging, at, n);
                at += n;
            }
        }
        self.queue.submit([encoder.finish()]);
        let mapped = Mapped::default();
        let signal = mapped.0.clone();
        staging.slice(..size).map_async(wgpu::MapMode::Read, move |r| {
            let mut s = signal.lock().unwrap_or_else(PoisonError::into_inner);
            s.0 = Some(r.is_ok());
            if let Some(w) = s.1.take() {
                w.wake();
            }
        });
        let device = self.device.clone();
        let (reading, lost) = (self.reading.clone(), self.lost.clone());
        async move {
            #[cfg(not(target_arch = "wasm32"))]
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            #[cfg(target_arch = "wasm32")]
            let _ = device;
            if !mapped.await {
                lost.store(true, Ordering::Relaxed);
                return vec![0; words as usize];
            }
            let out = read(&staging, size);
            staging.unmap();
            reading.lock().unwrap_or_else(PoisonError::into_inner).push(staging);
            out
        }
    }
}

/// Firefox looks whether the card is done when it is given more, else every
/// now and then only: to be poked while something is awaited.
pub struct Poker(wgpu::Queue);

impl Poker {
    /// Gives the card nothing.
    pub fn poke(&self) {
        self.0.submit([]);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn read(mapped: &wgpu::Buffer, size: u64) -> Vec<u32> {
    let view = mapped.slice(..size).get_mapped_range().expect("mapped");
    view.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).collect()
}

#[cfg(target_arch = "wasm32")]
fn read(mapped: &wgpu::Buffer, size: u64) -> Vec<u32> {
    let buffer = mapped.as_webgpu().expect("WebGPU");
    let range = buffer.get_mapped_range_with_f64_and_f64(0.0, size as f64);
    js_sys::Uint32Array::new(&range.expect("mapped")).to_vec()
}

/// Writes each list's words into a mapped buffer, one after the other.
#[cfg(not(target_arch = "wasm32"))]
fn fill(mapped: &wgpu::Buffer, lists: &[&[u32]]) {
    let mut view = mapped.get_mapped_range_mut(..).expect("mapped");
    let mut at = 0;
    for words in lists {
        let n = 4 * words.len();
        view.slice(at..at + n).copy_from_slice(bytemuck::cast_slice(words));
        at += n;
    }
}

/// Writes each list's words into a mapped buffer, one after the other:
/// straight into the browser's own mapping (wgpu's view of it would be
/// copied here first, then back).
#[cfg(target_arch = "wasm32")]
fn fill(mapped: &wgpu::Buffer, lists: &[&[u32]]) {
    let buffer = mapped.as_webgpu().expect("WebGPU");
    let range = js_sys::Uint32Array::new(&buffer.get_mapped_range().expect("mapped"));
    let mut at = 0;
    for words in lists {
        let n = words.len() as u32;
        range.subarray(at, at + n).copy_from(words);
        at += n;
    }
}

/// Buffers to write through, mapped again once the card has read them (in
/// Firefox, `write_buffer` takes far longer).
#[derive(Default)]
struct Staging {
    ready: Arc<Mutex<Vec<wgpu::Buffer>>>,
    /// The size new ones have: enough for all asked so far.
    size: u64,
}

impl Staging {
    /// A mapped buffer of `size` bytes at least.
    fn take(&mut self, device: &wgpu::Device, size: u64) -> wgpu::Buffer {
        // (Natively, those the card is done with are only told when asked.)
        #[cfg(not(target_arch = "wasm32"))]
        let _ = device.poll(wgpu::PollType::Poll);
        self.size = self.size.max(size.next_power_of_two()).max(1 << 20);
        let mut ready = self.ready.lock().unwrap_or_else(PoisonError::into_inner);
        while let Some(b) = ready.pop() {
            if b.size() >= size {
                return b;
            }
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
    fn give_back(&mut self, buffer: wgpu::Buffer) {
        let (ready, b) = (self.ready.clone(), buffer.clone());
        buffer.map_async(wgpu::MapMode::Write, .., move |mapped| {
            if mapped.is_ok() {
                ready.lock().unwrap_or_else(PoisonError::into_inner).push(b);
            }
        });
    }
}

/// A buffer's mapping: done (and whether it worked), and who waits.
#[derive(Default)]
struct Mapped(Arc<Mutex<(Option<bool>, Option<std::task::Waker>)>>);

impl Future for Mapped {
    type Output = bool;

    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<bool> {
        let mut s = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match s.0 {
            Some(ok) => std::task::Poll::Ready(ok),
            None => {
                s.1 = Some(cx.waker().clone());
                std::task::Poll::Pending
            }
        }
    }
}
