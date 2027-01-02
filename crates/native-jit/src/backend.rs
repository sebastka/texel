//! The compilers' `Backend`s: modules compiled by a few threads in the
//! background, or here at once, and their functions called.
//!
//! A function's handle is its window address: compiled code going on in
//! another block (a tail call through its `Slot`) needs nothing else.
#![allow(unsafe_code)]

use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Once, OnceLock, PoisonError};

use texel_n64::bus::Bus as N64Bus;
use texel_n64::cpu::Cpu as N64Cpu;
use texel_n64::jit::Helper as N64Helper;
use texel_ps1::bus::Bus as Ps1Bus;
use texel_ps1::cpu::Cpu;
use texel_ps2::Ps2;
use texel_ps2::bus::Bus;
use texel_ps2::ee::Ee;
use texel_ps2::gif::Gif;
use texel_ps2::gs::Gs;
use texel_ps2::iop::IopBus;
use texel_ps2::vu::Vu;

use crate::code::{self, Place};
use crate::translate::{self, Function, Helpers, Module, Translator};
use crate::window::{base, low};

type Call2 = extern "C" fn(usize, u32, u32) -> u32;
type Call4 = extern "C" fn(usize, u32, u32, u32, u32) -> u32;
type Exec = extern "C" fn(u32, u32, u32, u32, u32) -> u32;
type Rsp = extern "C" fn(u32, u32, u32, u32) -> u32;
type Alone = extern "C" fn(u32, u32);
type Lower = extern "C" fn(u32, u32, u32, u32, u32);
type Quotient = extern "C" fn(u32, u32, u32) -> u32;

/// The table indexes the compilers are given for the functions compiled code
/// calls back: none is a window address (nothing is there).
const EE_EXEC: u32 = 1;
const IOP_EXEC: u32 = 2;
const PS1_EXEC: u32 = 3;
const VU_LOWER: u32 = 4;
const VU_QUOTIENT: u32 = 5;
const EE_ALONE: u32 = 6;
const N64_EXEC: u32 = 7;
const N64_RSP: u32 = 8;

fn helpers() -> Helpers {
    vec![
        (EE_EXEC, ee_exec as Exec as usize),
        (EE_ALONE, ee_alone as Alone as usize),
        (N64_EXEC, n64_exec as Exec as usize),
        (N64_RSP, n64_rsp as Rsp as usize),
        (IOP_EXEC, iop_exec as Exec as usize),
        (PS1_EXEC, ps1_exec as Exec as usize),
        (VU_LOWER, vu_lower as Lower as usize),
        (VU_QUOTIENT, vu_quotient as Quotient as usize),
    ]
}

/// How Rust enters compiled code, by its number of arguments.
struct Doors {
    two: Call2,
    four: Call4,
}

fn doors() -> Result<&'static Doors, String> {
    static DOORS: OnceLock<Result<Doors, String>> = OnceLock::new();
    DOORS
        .get_or_init(|| {
            let mut t = Translator::new(Helpers::new())?;
            let (two, four) = (t.trampoline(2)?, t.trampoline(4)?);
            // SAFETY: `trampoline` made them with these types, for good.
            unsafe {
                Ok(Doors {
                    two: std::mem::transmute::<usize, Call2>(two.address()),
                    four: std::mem::transmute::<usize, Call4>(four.address()),
                })
            }
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// A module being compiled, by several threads when it is large.
struct Work {
    number: u32,
    bytes: Vec<u8>,
    state: Mutex<State>,
    to: Sender<(u32, Option<Module>)>,
}

struct State {
    /// The functions' machine code, as each part ends.
    parts: Vec<Option<Vec<Function>>>,
    left: usize,
    failed: Option<String>,
}

/// Some of a module's functions, for a thread to compile.
struct Part {
    work: Arc<Work>,
    index: usize,
    range: Range<usize>,
}

/// WebAssembly to a part, about (some 10 ms to compile).
const PART: usize = 32 << 10;

/// The parts waiting for a thread, those waited for first.
struct Queue {
    parts: Mutex<VecDeque<Part>>,
    more: Condvar,
}

fn queue() -> &'static Queue {
    static QUEUE: Queue = Queue {
        parts: Mutex::new(VecDeque::new()),
        more: Condvar::new(),
    };
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        for _ in 0..(cores / 2).clamp(1, 6) {
            // (One that does not start: the others do its work.)
            let _ = std::thread::Builder::new().name("compiler".into()).spawn(compile_parts);
        }
    });
    &QUEUE
}

fn compile_parts() {
    crate::window::leave();
    let mut translator = Translator::new(helpers());
    let queue = queue();
    loop {
        let mut parts = lock(&queue.parts);
        let part = loop {
            match parts.pop_front() {
                Some(p) => break p,
                None => parts = queue.more.wait(parts).unwrap_or_else(PoisonError::into_inner),
            }
        };
        drop(parts);
        let done = match &mut translator {
            Ok(t) => t.functions(&part.work.bytes, part.range.clone()),
            Err(e) => Err(e.clone()),
        };
        part.done(done);
    }
}

impl Part {
    fn done(self, functions: Result<Vec<Function>, String>) {
        let work = &self.work;
        let mut state = lock(&work.state);
        match functions {
            Ok(f) => state.parts[self.index] = Some(f),
            Err(e) => state.failed = Some(e),
        }
        state.left -= 1;
        if state.left > 0 {
            return;
        }
        let module = match state.failed.take() {
            Some(e) => Err(e),
            None => {
                let all = state.parts.iter_mut().filter_map(Option::take).flatten().collect();
                translate::place(&work.bytes, all)
            }
        };
        drop(state);
        if let Err(unread) = work.to.send((work.number, report(module)))
            && let Some(m) = unread.0.1
        {
            // Its console is gone.
            m.release();
        }
    }
}

/// Compiles a module in the background; before all others when `urgent`.
fn compile_later(number: u32, module: &[u8], to: Sender<(u32, Option<Module>)>, urgent: bool) {
    let sizes = match translate::sizes(module) {
        Ok(s) => s,
        Err(e) => {
            let _ = to.send((number, report(Err(e))));
            return;
        }
    };
    let mut ranges = Vec::new();
    let (mut from, mut size) = (0, 0);
    for (k, s) in sizes.iter().enumerate() {
        size += s;
        if size >= PART || k + 1 == sizes.len() {
            ranges.push(from..k + 1);
            (from, size) = (k + 1, 0);
        }
    }
    let work = Arc::new(Work {
        number,
        bytes: module.to_vec(),
        state: Mutex::new(State {
            parts: ranges.iter().map(|_| None).collect(),
            left: ranges.len(),
            failed: None,
        }),
        to,
    });
    let queue = queue();
    let mut parts = lock(&queue.parts);
    for (index, range) in ranges.into_iter().enumerate() {
        let work = work.clone();
        let part = Part { work, index, range };
        if urgent {
            parts.push_front(part);
        } else {
            parts.push_back(part);
        }
    }
    drop(parts);
    queue.more.notify_all();
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Code that could not be compiled stays interpreted: slow, so said (once
/// for each reason) where a developer looks.
fn report(module: Result<Module, String>) -> Option<Module> {
    match module {
        Ok(m) => Some(m),
        Err(e) => {
            static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
            let mut said = lock(&SAID);
            if !said.contains(&e) {
                eprintln!("compiled code: {e}");
                said.push(e);
            }
            None
        }
    }
}

/// The functions a module's own call, given back with the last of its own.
struct Inner(Vec<Place>);

impl Drop for Inner {
    fn drop(&mut self) {
        self.0.drain(..).for_each(code::release);
    }
}

/// Compiles for one processor, and calls what it compiled.
pub struct Native {
    doors: &'static Doors,
    /// For what is compiled at once.
    translator: Translator,
    next: u32,
    done: Receiver<(u32, Option<Module>)>,
    to: Sender<(u32, Option<Module>)>,
    /// By handle.
    functions: HashMap<u32, (Place, Rc<Inner>)>,
}

impl Native {
    pub fn new() -> Result<Self, String> {
        let (to, done) = channel();
        Ok(Self {
            doors: doors()?,
            translator: Translator::new(helpers())?,
            next: 0,
            done,
            to,
            functions: HashMap::new(),
        })
    }

    fn keep(&mut self, module: Module) -> Vec<u32> {
        let inner = Rc::new(Inner(module.inner));
        let keep = |p: Place| {
            let func = p.address() as u32;
            self.functions.insert(func, (p, inner.clone()));
            func
        };
        module.entries.into_iter().map(keep).collect()
    }

    fn compile_here(&mut self, module: &[u8]) -> Option<Vec<u32>> {
        // A small one here, a large one by all the threads.
        let (to, done) = channel();
        let compiled = if module.len() < PART {
            let n = translate::sizes(module).map_or(0, |s| s.len());
            let functions = self.translator.functions(module, 0..n);
            report(functions.and_then(|f| translate::place(module, f)))
        } else {
            compile_later(0, module, to, true);
            done.recv().ok().and_then(|(_, m)| m)
        };
        Some(self.keep(compiled?))
    }

    fn submit(&mut self, module: &[u8]) -> u32 {
        let number = self.next;
        self.next = self.next.wrapping_add(1);
        compile_later(number, module, self.to.clone(), false);
        number
    }

    fn ready(&mut self) -> Vec<(u32, Option<Vec<u32>>)> {
        let mut all = Vec::new();
        while let Ok((number, module)) = self.done.try_recv() {
            let funcs = module.map(|m| self.keep(m));
            all.push((number, funcs));
        }
        all
    }

    fn release(&mut self, func: u32) {
        if let Some((place, _inner)) = self.functions.remove(&func) {
            code::release(place);
        }
    }

    fn at(func: u32) -> usize {
        base() + func as usize
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        for (_, (place, _inner)) in self.functions.drain() {
            code::release(place);
        }
        while let Ok((_, module)) = self.done.try_recv() {
            module.into_iter().for_each(Module::release);
        }
    }
}

/// What a window address points to.
///
/// # Safety
///
/// `at` must be `low` of a live `T`, borrowed mutably for the call that
/// brought it here.
unsafe fn reach<'a, T>(at: u32) -> &'a mut T {
    // SAFETY: the caller's.
    unsafe { &mut *((base() + at as usize) as *mut T) }
}

impl texel_ps2::ee::jit::Backend for Native {
    fn submit(&mut self, module: &[u8], _count: usize) -> u32 {
        self.submit(module)
    }
    fn ready(&mut self) -> Vec<(u32, Option<Vec<u32>>)> {
        self.ready()
    }
    fn compile_now(&mut self, module: &[u8], _count: usize) -> Option<Vec<u32>> {
        self.compile_here(module)
    }
    fn call(&mut self, func: u32, ee: &mut Ee, bus: &mut Bus, left: u32, start: u32) -> u32 {
        (self.doors.four)(Self::at(func), low(ee), low(bus), left, start)
    }
    fn release(&mut self, func: u32) {
        self.release(func);
    }
    fn exec_index(&self) -> u32 {
        EE_EXEC
    }
    fn alone_index(&self) -> u32 {
        EE_ALONE
    }
    fn tail_calls(&self) -> bool {
        true
    }
}

extern "C" fn ee_exec(ee: u32, bus: u32, instr: u32, pc: u32, flags: u32) -> u32 {
    // SAFETY: blocks are only run by `call`, which gives them the live EE
    // and bus, borrowed for the call; they pass them back here unchanged.
    let (ee, bus) = unsafe { (reach::<Ee>(ee), reach::<Bus>(bus)) };
    texel_ps2::ee::jit::helpers::exec(ee, bus, instr, pc, flags)
}

extern "C" fn ee_alone(ee: u32, instr: u32) {
    // SAFETY: as `ee_exec`'s.
    texel_ps2::ee::jit::helpers::alone(unsafe { reach::<Ee>(ee) }, instr);
}

impl texel_ps1::jit::Backend<IopBus> for Native {
    fn submit(&mut self, module: &[u8], _count: usize) -> u32 {
        self.submit(module)
    }
    fn ready(&mut self) -> Vec<(u32, Option<Vec<u32>>)> {
        self.ready()
    }
    fn call(&mut self, func: u32, cpu: &mut Cpu, bus: &mut IopBus) -> u32 {
        (self.doors.two)(Self::at(func), low(cpu), low(bus))
    }
    fn release(&mut self, func: u32) {
        self.release(func);
    }
    fn exec_index(&self) -> u32 {
        IOP_EXEC
    }
    fn tail_calls(&self) -> bool {
        true
    }
}

extern "C" fn iop_exec(cpu: u32, bus: u32, instr: u32, pc: u32, flags: u32) -> u32 {
    // SAFETY: as `ee_exec`'s.
    let (cpu, bus) = unsafe { (reach::<Cpu>(cpu), reach::<IopBus>(bus)) };
    Ps2::iop_exec(cpu, bus, instr, pc, flags)
}

impl texel_ps1::jit::Backend<Ps1Bus> for Native {
    fn submit(&mut self, module: &[u8], _count: usize) -> u32 {
        self.submit(module)
    }
    fn ready(&mut self) -> Vec<(u32, Option<Vec<u32>>)> {
        self.ready()
    }
    fn call(&mut self, func: u32, cpu: &mut Cpu, bus: &mut Ps1Bus) -> u32 {
        (self.doors.two)(Self::at(func), low(cpu), low(bus))
    }
    fn release(&mut self, func: u32) {
        self.release(func);
    }
    fn exec_index(&self) -> u32 {
        PS1_EXEC
    }
    fn tail_calls(&self) -> bool {
        true
    }
}

extern "C" fn ps1_exec(cpu: u32, bus: u32, instr: u32, pc: u32, flags: u32) -> u32 {
    // SAFETY: as `ee_exec`'s.
    let (cpu, bus) = unsafe { (reach::<Cpu>(cpu), reach::<Ps1Bus>(bus)) };
    texel_ps1::jit::helpers::exec(cpu, bus, instr, pc, flags)
}

impl texel_ps2::vu_jit::VuBackend for Native {
    fn install(&mut self, module: &[u8]) -> Option<u32> {
        self.compile_here(module)?.first().copied()
    }
    fn install_later(&mut self, module: &[u8]) -> Option<u32> {
        Some(self.submit(module))
    }
    fn installed(&mut self) -> Vec<(u32, Option<u32>)> {
        let first = |f: Option<Vec<u32>>| f.and_then(|f| f.first().copied());
        self.ready().into_iter().map(|(n, f)| (n, first(f))).collect()
    }
    fn release(&mut self, func: u32) {
        self.release(func);
    }
    fn call(&mut self, func: u32, vu: &mut Vu, gif: &mut Gif, gs: &mut Gs) -> u32 {
        let data = low(vu.data.as_mut_ptr());
        (self.doors.four)(Self::at(func), low(vu), data, low(gif), low(gs))
    }
    fn helper_index(&self) -> u32 {
        VU_LOWER
    }
    fn quotient_index(&self) -> u32 {
        VU_QUOTIENT
    }
}

extern "C" fn vu_lower(vu: u32, gif: u32, gs: u32, instr: u32, pc: u32) {
    // SAFETY: programs are only run by `call`, which gives them the live VU,
    // GIF and GS, borrowed for the call; they pass them back here unchanged.
    let (vu, gif, gs) = unsafe { (reach::<Vu>(vu), reach::<Gif>(gif), reach::<Gs>(gs)) };
    texel_ps2::vu_jit::helpers::lower(vu, gif, gs, instr, pc);
}

extern "C" fn vu_quotient(op: u32, s: u32, t: u32) -> u32 {
    texel_ps2::vu_jit::helpers::quotient(op, s, t)
}

impl texel_n64::jit::Backend for Native {
    fn submit(&mut self, module: &[u8], _count: usize) -> u32 {
        self.submit(module)
    }
    fn ready(&mut self) -> Vec<(u32, Option<Vec<u32>>)> {
        self.ready()
    }
    fn call_cpu(&mut self, func: u32, cpu: &mut N64Cpu, bus: &mut N64Bus) {
        (self.doors.two)(Self::at(func), low(cpu), low(bus));
    }
    fn call_rsp(&mut self, func: u32, bus: &mut N64Bus) {
        let sp = low(&raw mut *bus.sp);
        (self.doors.two)(Self::at(func), low(bus), sp);
    }
    fn release(&mut self, func: u32) {
        self.release(func);
    }
    fn helper(&self, which: N64Helper) -> u32 {
        match which {
            N64Helper::Exec => N64_EXEC,
            N64Helper::Rsp => N64_RSP,
        }
    }
    fn tail_calls(&self) -> bool {
        true
    }
}

extern "C" fn n64_exec(cpu: u32, bus: u32, instr: u32, pc: u32, delay: u32) -> u32 {
    // SAFETY: as `ee_exec`'s.
    let (cpu, bus) = unsafe { (reach::<N64Cpu>(cpu), reach::<N64Bus>(bus)) };
    texel_n64::jit::helpers::exec(cpu, bus, instr, pc, delay)
}

extern "C" fn n64_rsp(bus: u32, instr: u32, pc: u32, how: u32) -> u32 {
    // SAFETY: as `ee_exec`'s. (The RSP's registers are the bus's.)
    texel_n64::jit::helpers::rsp(unsafe { reach::<N64Bus>(bus) }, instr, pc, how)
}

/// Compiles a Nintendo 64's code from now on. It must be on the heap.
pub fn attach_n64(system: &mut texel_n64::System) -> Result<(), String> {
    system.set_compiler(Box::new(Native::new()?), Box::new(Native::new()?));
    Ok(())
}

/// Compiles a VU's microprograms from now on.
pub fn attach_vu(vu: &mut Vu) -> Result<(), String> {
    vu.jit = Some(Box::new(texel_ps2::vu_jit::VuJit::new(Box::new(Native::new()?))));
    Ok(())
}

/// Compiles all of a PlayStation 2's processors' code from now on, and
/// skips its waits, as the web app does. It must be on the heap.
pub fn attach_ps2(ps2: &mut Ps2) -> Result<(), String> {
    ps2.ee.jit = Some(Box::new(texel_ps2::ee::jit::Jit::new(Box::new(Native::new()?))));
    ps2.ee.waits.on = true;
    ps2.iop_waits.on = true;
    ps2.iop_jit = Some(Box::new(texel_ps1::jit::Jit::new(Box::new(Native::new()?))));
    attach_vu(&mut ps2.bus.vu0)?;
    attach_vu(&mut ps2.bus.vu1)
}

/// Runs VU1 on a thread of its own from now on, compiled; with `direct`, its
/// GIF data goes to whoever draws without waiting for the EE.
pub fn thread_vu1(ps2: &mut Ps2, direct: Option<texel_ps2::vu1q::ToGs>) {
    ps2.settle();
    let bus = &mut ps2.bus;
    bus.vu1q.take_backend();
    let thread = texel_ps2::vu1q::Thread::spawn_with(direct, |engine| {
        if let Err(e) = attach_vu(&mut engine.vu) {
            eprintln!("VU1's compiler: {e}");
        }
    });
    bus.vu1q
        .set_backend(Some(Box::new(thread)), &bus.vu1, &bus.gif, &bus.vif1);
}

/// Compiles a PlayStation's CPU's code from now on. It must be on the heap.
pub fn attach_ps1(system: &mut texel_ps1::System) -> Result<(), String> {
    system.set_compiler(Some(Box::new(Native::new()?)));
    Ok(())
}
