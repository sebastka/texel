//! Code compiled to WebAssembly as it runs: the processor's (`cpu`) and the
//! RSP's (`rsp`). In browsers, the module running the console gives what is
//! made here to the browser through a `Backend`, which puts the functions in
//! the console's own table; natively, the same modules become machine code.
//!
//! The interpreters stay the reference: compiled code does what they would,
//! cycle for cycle, so a console runs the same with its code compiled or
//! not, and whenever it is.

mod block;
pub mod cpu;
mod emit;
mod float;
pub mod helpers;
pub mod rsp;
mod vector;

use crate::bus::Bus;
use crate::cpu::Cpu;
use std::hash::{BuildHasherDefault, Hasher};

/// What compiles modules and runs their functions.
pub trait Backend {
    /// Starts compiling `module`, which exports `count` functions (`b0`,
    /// `b1`...), in the background: its number, which `ready` gives back
    /// with the functions.
    fn submit(&mut self, module: &[u8], count: usize) -> u32;

    /// The modules compiled since the last call: their numbers and their
    /// functions' handles, in order (`None`: it failed).
    fn ready(&mut self) -> Vec<(u32, Option<Vec<u32>>)>;

    /// Runs function `func` on the processor, and those it goes on in.
    fn call_cpu(&mut self, func: u32, cpu: &mut Cpu, bus: &mut Bus);

    /// Runs function `func` on the RSP, as `call_cpu`.
    fn call_rsp(&mut self, func: u32, bus: &mut Bus);

    /// Function `func` will not be called again.
    fn release(&mut self, func: u32);

    /// The function-table index of a function of `helpers`.
    fn helper(&self, which: Helper) -> u32;

    /// Whether it takes WebAssembly's tail calls: code then goes on in the
    /// next without coming back.
    fn tail_calls(&self) -> bool;
}

/// The functions compiled code calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Helper {
    /// `helpers::exec`: `(cpu, bus, instr, pc, delay) -> stop`.
    Exec,
    /// `helpers::rsp`: `(bus, instr, pc, how) -> stop`.
    Rsp,
}

/// Counters, for diagnostics.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub compiled: u64,
    pub failed: u64,
    /// Found again as they were, after something else was there.
    pub revived: u64,
    pub dropped: u64,
    /// Times compiled code was entered, and instructions interpreted.
    pub runs: u64,
    pub interpreted: u64,
}

/// Hashes addresses: one multiplication.
#[derive(Default)]
pub(crate) struct AddressHasher(u64);

impl Hasher for AddressHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(8) ^ u64::from(b)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
    }

    fn write_u32(&mut self, v: u32) {
        self.0 = u64::from(v).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

pub(crate) type Map<V> = std::collections::HashMap<u32, V, BuildHasherDefault<AddressHasher>>;
