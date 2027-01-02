//! Compiled code in the browser: modules are compiled (in the background)
//! and instantiated with this module's own memory and function table, their
//! functions added to the table, and called from there.
//!
//! As in the PlayStations' modules, the only unsafe code is here, and only
//! on wasm32: compiled blocks get the processor, the bus and the RSP as
//! addresses in this module's memory, and call back into the interpreters
//! with them; Rust calls a block through its function-table index, which is
//! what a function pointer is in WebAssembly.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;

use js_sys::{Object, Reflect, Uint8Array, WebAssembly};
use texel_n64::bus::Bus;
use texel_n64::cpu::Cpu;
use texel_n64::jit::{Backend, Helper, helpers};
use texel_n64::rsp::Rsp;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

type CpuBlock = extern "C" fn(*mut Cpu, *mut Bus) -> u32;
type RspBlock = extern "C" fn(*mut Bus, *mut Rsp) -> u32;
type Exec = extern "C" fn(*mut Cpu, *mut Bus, u32, u32, u32) -> u32;
type RspExec = extern "C" fn(*mut Bus, u32, u32, u32) -> u32;

pub struct WebBackend {
    table: WebAssembly::Table,
    imports: Object,
    /// Shared with the compilations under way.
    shared: Rc<RefCell<Shared>>,
    /// The next module's number.
    next: u32,
    /// Whether this browser takes WebAssembly's tail calls (blocks then go
    /// on in one another).
    tail_calls: bool,
}

/// A module whose one function tail-calls itself.
const TAIL_CALL: [u8; 26] = *b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x03\x02\x01\0\x0A\x06\x01\x04\0\x12\0\x0B";

#[derive(Default)]
struct Shared {
    /// Table slots of blocks dropped, to reuse.
    free: Vec<u32>,
    /// Modules compiled: their numbers and functions (see `Backend::ready`).
    done: Vec<(u32, Option<Vec<u32>>)>,
}

impl WebBackend {
    /// One for the processor, one for the RSP.
    pub fn pair() -> Result<[Self; 2], JsValue> {
        Ok([Self::new()?, Self::new()?])
    }

    fn new() -> Result<Self, JsValue> {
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
            tail_calls: WebAssembly::validate(&Uint8Array::from(&TAIL_CALL[..]).into()).unwrap_or(false),
        })
    }
}

impl Backend for WebBackend {
    fn submit(&mut self, module: &[u8], count: usize) -> u32 {
        let number = self.next;
        self.next = self.next.wrapping_add(1);
        let bytes: JsValue = Uint8Array::from(module).into();
        let (table, imports, shared) = (self.table.clone(), self.imports.clone(), self.shared.clone());
        // Compiled off the emulation's way (WebAssembly.compile), put in
        // the table when ready; `ready` hands the slots over.
        wasm_bindgen_futures::spawn_local(async move {
            let funcs = async {
                let module = JsFuture::from(WebAssembly::compile(&bytes)).await.ok()?;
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

    fn ready(&mut self) -> Vec<(u32, Option<Vec<u32>>)> {
        std::mem::take(&mut self.shared.borrow_mut().done)
    }

    fn release(&mut self, func: u32) {
        self.shared.borrow_mut().free.push(func);
    }

    fn tail_calls(&self) -> bool {
        self.tail_calls
    }

    fn call_cpu(&mut self, func: u32, cpu: &mut Cpu, bus: &mut Bus) {
        // SAFETY: `func` is the table index `submit` gave a block's
        // function, whose type is `CpuBlock`; in WebAssembly a function
        // pointer is its table index.
        let block = unsafe { std::mem::transmute::<usize, CpuBlock>(func as usize) };
        block(cpu, bus);
    }

    fn call_rsp(&mut self, func: u32, bus: &mut Bus) {
        let rsp: *mut Rsp = &raw mut *bus.sp;
        // SAFETY: as above, for a function compiled for the RSP; the RSP is
        // in the bus, where the block reaches it.
        let block = unsafe { std::mem::transmute::<usize, RspBlock>(func as usize) };
        block(bus, rsp);
    }

    fn helper(&self, which: Helper) -> u32 {
        match which {
            Helper::Exec => exec as Exec as usize as u32,
            Helper::Rsp => rsp as RspExec as usize as u32,
        }
    }
}

/// What compiled blocks call for the instructions they leave to the
/// interpreter (see `helpers::exec`).
extern "C" fn exec(cpu: *mut Cpu, bus: *mut Bus, instr: u32, pc: u32, delay: u32) -> u32 {
    // SAFETY: blocks are only run by `call_cpu`, which gives them the live
    // CPU and bus, borrowed for the call; they pass them back unchanged.
    let (cpu, bus) = unsafe { (&mut *cpu, &mut *bus) };
    helpers::exec(cpu, bus, instr, pc, delay)
}

/// The same for the RSP's.
extern "C" fn rsp(bus: *mut Bus, instr: u32, pc: u32, how: u32) -> u32 {
    // SAFETY: as in `exec`, from `call_rsp`.
    helpers::rsp(unsafe { &mut *bus }, instr, pc, how)
}
