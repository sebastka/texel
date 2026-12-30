//! Compiled EE blocks and VU1 programs in the browser: modules are compiled
//! (the EE's in batches, in the background) and instantiated with this
//! module's own memory and function table, their functions added to the
//! table, and called from there.
//!
//! The workspace's only unsafe code is here, and only on wasm32: compiled
//! blocks get the EE and the bus as addresses in this module's memory
//! (they read and write the EE's registers there), and call back into the
//! interpreter with them; Rust calls a block through its function-table
//! index, which is what a function pointer is in WebAssembly.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;

use js_sys::{Function, Object, Promise, Reflect, Uint8Array, WebAssembly};
use texel_ps2::bus::Bus;
use texel_ps2::ee::Ee;
use texel_ps2::ee::jit::{Backend, helpers};
use texel_ps2::gif::Gif;
use texel_ps2::gs::Gs;
use texel_ps2::iop::IopBus;
use texel_ps2::ps1::cpu::Cpu;
use texel_ps2::vu::Vu;
use texel_ps2::vu_jit::{VuBackend, helpers as vu_helpers};
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

type Block = extern "C" fn(*mut Ee, *mut Bus, u32, u32) -> u32;
type IopBlock = extern "C" fn(*mut Cpu, *mut IopBus) -> u32;
type IopExec = extern "C" fn(*mut Cpu, *mut IopBus, u32, u32, u32) -> u32;
type Exec = extern "C" fn(*mut Ee, *mut Bus, u32, u32, u32) -> u32;
type Alone = extern "C" fn(*mut Ee, u32);
type Program = extern "C" fn(*mut Vu, *mut u8, *mut Gif, *mut Gs) -> u32;
type Lower = extern "C" fn(*mut Vu, *mut Gif, *mut Gs, u32, u32);
type Quotient = extern "C" fn(u32, u32, u32) -> u32;

pub struct WebBackend {
    table: WebAssembly::Table,
    imports: Object,
    /// Shared with the compilations under way.
    shared: Rc<RefCell<Shared>>,
    /// The next module's number.
    next: u32,
    /// Modules compiled at once (`new_sync`).
    sync: bool,
    tail_calls: bool,
}

thread_local! {
    /// What compiles groups elsewhere, if anything (`set_warmer`).
    static WARMER: RefCell<Option<Function>> = const { RefCell::new(None) };
    /// What has VU programs optimised elsewhere, if anything
    /// (`set_vu_warmer`).
    static VU_WARMER: RefCell<Option<Function>> = const { RefCell::new(None) };
}

/// Gives each VU program's module, compiled and about to run here, to
/// `optimise(module, its length)`, which has the browser optimise it on another thread
/// (warm-worker.ts): threads share a module's code, so nothing comes back.
/// Of its functions, `g0`, `g1` and so on do nothing when started where the
/// memory is all ones: at a PC they have no block for.
#[wasm_bindgen(js_name = setVuWarmer)]
pub fn set_vu_warmer(optimise: Option<Function>) {
    VU_WARMER.set(optimise);
}

/// Gives the groups of EE blocks that run most to `compile(bytes)`, which
/// promises their module compiled, its functions on their way to being
/// optimised (warm-worker.ts); compiled here when it fails. Without it (or
/// `undefined`), blocks are not grouped: browsers compile a function on the
/// thread that first calls it, which costs more than groups bring back while
/// a game loads.
#[wasm_bindgen(js_name = setWarmer)]
pub fn set_warmer(compile: Option<Function>) {
    WARMER.set(compile);
}

/// A module whose one function tail-calls itself.
const TAIL_CALL: [u8; 26] = *b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x03\x02\x01\0\x0A\x06\x01\x04\0\x12\0\x0B";

#[derive(Default)]
struct Shared {
    /// Table slots of functions dropped, to reuse.
    free: Vec<u32>,
    /// Modules compiled: their numbers and functions (see `Backend::ready`).
    done: Vec<(u32, Option<Vec<u32>>)>,
}

impl WebBackend {
    pub fn new() -> Result<Self, JsValue> {
        let table: WebAssembly::Table = wasm_bindgen::function_table().unchecked_into();
        let env = Object::new();
        Reflect::set(&env, &"memory".into(), &wasm_bindgen::memory())?;
        Reflect::set(&env, &"table".into(), &table)?;
        let imports = Object::new();
        Reflect::set(&imports, &"env".into(), &env)?;
        Ok(Self {
            table,
            imports,
            shared: Rc::default(),
            next: 0,
            sync: false,
            tail_calls: WebAssembly::validate(&Uint8Array::from(&TAIL_CALL[..]).into()).unwrap_or(false),
        })
    }

    /// Compiling each module at once: for a worker that never goes back
    /// to its event loop (the IOP's), where a compilation in the background
    /// would never end.
    pub fn new_sync() -> Result<Self, JsValue> {
        Ok(Self {
            sync: true,
            ..Self::new()?
        })
    }

    /// `submit`'s, at once.
    fn submit_now(&mut self, number: u32, module: &[u8], count: usize) {
        let funcs = self.compile_batch(module, count);
        self.shared.borrow_mut().done.push((number, funcs));
    }

    /// Compiles a module of `count` functions, at once.
    fn compile_batch(&mut self, module: &[u8], count: usize) -> Option<Vec<u32>> {
        let module = WebAssembly::Module::new(&Uint8Array::from(module).into()).ok()?;
        let instance = WebAssembly::Instance::new(&module, &self.imports).ok()?;
        let exports = instance.exports();
        let mut slots = {
            let free = &mut self.shared.borrow_mut().free;
            let reused = count.min(free.len());
            free.split_off(free.len() - reused)
        };
        if slots.len() < count {
            let more = (count - slots.len()) as u32;
            let first = self.table.grow(more).ok()?;
            slots.extend(first..first + more);
        }
        for (k, &slot) in slots.iter().enumerate() {
            let block = Reflect::get(&exports, &format!("b{k}").into()).ok()?;
            self.table.set(slot, block.unchecked_ref()).ok()?;
        }
        Some(slots)
    }

    /// Compiles a module exporting one function, `block`, at once: a VU
    /// program, needed now.
    fn install_now(&mut self, bytes: &[u8]) -> Option<u32> {
        let module = WebAssembly::Module::new(&Uint8Array::from(bytes).into()).ok()?;
        let instance = WebAssembly::Instance::new(&module, &self.imports).ok()?;
        let block = Reflect::get(&instance.exports(), &"block".into()).ok()?;
        let reused = self.shared.borrow_mut().free.pop();
        let index = match reused {
            Some(i) => i,
            None => self.table.grow(1).ok()?,
        };
        self.table.set(index, block.unchecked_ref()).ok()?;
        if let Some(f) = VU_WARMER.with_borrow(Clone::clone) {
            // (Only faster: it runs without.)
            let _ = f.call2(&JsValue::NULL, &module, &(bytes.len() as u32).into());
        }
        Some(index)
    }

    /// `submit`'s, compiled by `warmer` if there is one.
    fn submit_to(&mut self, module: &[u8], count: usize, warmer: Option<Function>) -> u32 {
        let number = self.next;
        self.next = self.next.wrapping_add(1);
        if self.sync {
            self.submit_now(number, module, count);
            return number;
        }
        let bytes: JsValue = Uint8Array::from(module).into();
        let (table, imports, shared) = (self.table.clone(), self.imports.clone(), self.shared.clone());
        // Compiled off the emulation's way (WebAssembly.compile), put in
        // the table when ready; `ready` hands the slots over.
        wasm_bindgen_futures::spawn_local(async move {
            let funcs = async {
                let warmed = match warmer {
                    // (A copy: it gives it to its worker.)
                    Some(f) => match f.call1(&JsValue::NULL, &bytes.unchecked_ref::<Uint8Array>().slice(0, u32::MAX)) {
                        Ok(promise) => JsFuture::from(promise.unchecked_into::<Promise>()).await.ok(),
                        Err(_) => None,
                    },
                    None => None,
                };
                let module = match warmed {
                    Some(module) => module,
                    None => JsFuture::from(WebAssembly::compile(&bytes)).await.ok()?,
                };
                let instance = WebAssembly::Instance::new(module.unchecked_ref(), &imports).ok()?;
                let exports = instance.exports();
                let mut slots = {
                    let free = &mut shared.borrow_mut().free;
                    let reused = count.min(free.len());
                    free.split_off(free.len() - reused)
                };
                if slots.len() < count {
                    // The table grown once for the rest.
                    let more = (count - slots.len()) as u32;
                    let first = table.grow(more).ok()?;
                    slots.extend(first..first + more);
                }
                for (k, &slot) in slots.iter().enumerate() {
                    let block = Reflect::get(&exports, &format!("b{k}").into()).ok()?;
                    table.set(slot, block.unchecked_ref()).ok()?;
                }
                Some(slots)
            }
            .await;
            shared.borrow_mut().done.push((number, funcs));
        });
        number
    }
}

impl Backend for WebBackend {
    fn submit(&mut self, module: &[u8], count: usize) -> u32 {
        self.submit_to(module, count, None)
    }

    fn compile_now(&mut self, module: &[u8], count: usize) -> Option<Vec<u32>> {
        self.compile_batch(module, count)
    }

    fn ready(&mut self) -> Vec<(u32, Option<Vec<u32>>)> {
        std::mem::take(&mut self.shared.borrow_mut().done)
    }

    fn release(&mut self, func: u32) {
        self.shared.borrow_mut().free.push(func);
    }

    fn call(&mut self, func: u32, ee: &mut Ee, bus: &mut Bus, left: u32, start: u32) -> u32 {
        // SAFETY: `func` is the table index `ready` gave a block's
        // function, whose type is `Block`; in WebAssembly a function
        // pointer is its table index.
        let block = unsafe { std::mem::transmute::<usize, Block>(func as usize) };
        block(ee, bus, left, start)
    }

    fn groups(&self) -> bool {
        self.tail_calls && !self.sync && WARMER.with_borrow(Option::is_some)
    }

    fn submit_group(&mut self, module: &[u8], count: usize) -> u32 {
        self.submit_to(module, count, WARMER.with_borrow(Clone::clone))
    }

    fn tail_calls(&self) -> bool {
        self.tail_calls
    }

    fn exec_index(&self) -> u32 {
        exec as Exec as usize as u32
    }

    fn alone_index(&self) -> u32 {
        alone as Alone as usize as u32
    }
}

/// What compiled blocks call for the instructions they leave to the
/// interpreter (see `helpers::exec`).
extern "C" fn exec(ee: *mut Ee, bus: *mut Bus, instr: u32, pc: u32, flags: u32) -> u32 {
    // SAFETY: blocks are only run by `call`, which gives them the live EE
    // and bus, borrowed for the call; they pass them back here unchanged.
    let (ee, bus) = unsafe { (&mut *ee, &mut *bus) };
    helpers::exec(ee, bus, instr, pc, flags)
}

/// What compiled blocks call for the instructions they leave to the
/// interpreter that touch registers only (see `helpers::alone`).
extern "C" fn alone(ee: *mut Ee, instr: u32) {
    // SAFETY: as `exec`'s.
    helpers::alone(unsafe { &mut *ee }, instr);
}

impl VuBackend for WebBackend {
    fn install(&mut self, module: &[u8]) -> Option<u32> {
        self.install_now(module)
    }

    fn release(&mut self, func: u32) {
        self.shared.borrow_mut().free.push(func);
    }

    fn call(&mut self, func: u32, vu: &mut Vu, gif: &mut Gif, gs: &mut Gs) -> u32 {
        // SAFETY: `func` is the table index `install` gave a program's
        // function, whose type is `Program`.
        let program = unsafe { std::mem::transmute::<usize, Program>(func as usize) };
        let data = vu.data.as_mut_ptr();
        program(vu, data, gif, gs)
    }

    fn helper_index(&self) -> u32 {
        lower as Lower as usize as u32
    }

    fn quotient_index(&self) -> u32 {
        quotient as Quotient as usize as u32
    }
}

/// What compiled programs call for DIV's, SQRT's and RSQRT's result (see
/// `vu_helpers::quotient`).
extern "C" fn quotient(op: u32, s: u32, t: u32) -> u32 {
    vu_helpers::quotient(op, s, t)
}

/// What compiled programs call for the lower instructions they leave to
/// the interpreter (see `vu_helpers::lower`).
extern "C" fn lower(vu: *mut Vu, gif: *mut Gif, gs: *mut Gs, instr: u32, pc: u32) {
    // SAFETY: programs are only run by `call`, which gives them the live VU,
    // GIF and GS, borrowed for the call; they pass them back here unchanged.
    let (vu, gif, gs) = unsafe { (&mut *vu, &mut *gif, &mut *gs) };
    vu_helpers::lower(vu, gif, gs, instr, pc);
}

/// The IOP's compiled blocks (the PlayStation's compiler, see
/// `Ps2::iop_jit`): modules made and put in the table as the EE's are.
impl texel_ps2::ps1::jit::Backend<IopBus> for WebBackend {
    fn submit(&mut self, module: &[u8], count: usize) -> u32 {
        Backend::submit(self, module, count)
    }

    fn ready(&mut self) -> Vec<(u32, Option<Vec<u32>>)> {
        Backend::ready(self)
    }

    fn call(&mut self, func: u32, cpu: &mut Cpu, bus: &mut IopBus) -> u32 {
        // SAFETY: `func` is the table index `ready` gave a block's
        // function, whose type is `IopBlock`; in WebAssembly a function
        // pointer is its table index.
        let block = unsafe { std::mem::transmute::<usize, IopBlock>(func as usize) };
        block(cpu, bus)
    }

    fn release(&mut self, func: u32) {
        Backend::release(self, func);
    }

    fn exec_index(&self) -> u32 {
        iop_exec as IopExec as usize as u32
    }

    fn tail_calls(&self) -> bool {
        self.tail_calls
    }
}

/// What compiled IOP blocks call for the instructions they leave to the
/// interpreter (see `Ps2::iop_exec`).
extern "C" fn iop_exec(cpu: *mut Cpu, bus: *mut IopBus, instr: u32, pc: u32, flags: u32) -> u32 {
    // SAFETY: blocks are only run by `call`, which gives them the live CPU
    // and bus, borrowed for the call; they pass them back here unchanged.
    let (cpu, bus) = unsafe { (&mut *cpu, &mut *bus) };
    texel_ps2::Ps2::iop_exec(cpu, bus, instr, pc, flags)
}
