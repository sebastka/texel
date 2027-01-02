//! The consoles' compiled code, run natively: what the browser does for
//! the web app. The compilers (`texel_ps1::jit`, `texel_ps2::ee::jit`,
//! `texel_ps2::vu_jit`) make small WebAssembly modules working on the
//! emulator's memory through 32-bit addresses; `translate` turns their
//! functions into machine code with Cranelift, `code` holds it, and
//! `window` puts the emulator's memory where 32 bits reach it.
//!
//! The program using it must have `window::Heap` as its global allocator:
//!
//! ```ignore
//! #[global_allocator]
//! static HEAP: texel_native_jit::window::Heap = texel_native_jit::window::Heap;
//! ```
//!
//! and the consoles must live on the heap (boxed), not on a stack.

mod backend;
mod code;
mod translate;
pub mod window;

pub use backend::{Native, attach_n64, attach_ps1, attach_ps2, attach_vu, thread_vu1};
