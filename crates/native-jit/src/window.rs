//! A 4 GiB window of addresses, aligned to its size, holding the program's
//! heap and the compiled code: the low 32 bits of a pointer in it are its
//! offset, so `pointer as u32`, which the compilers write in the code they
//! make, is all compiled code needs besides the window's start.
//!
//! From its start: a page of zeros (compiled code reads through the null
//! addresses of empty places, in the browser's memory too, and then ignores
//! what it read; a write there faults), the compiled code, the heap.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, Once, PoisonError};

use dlmalloc::Dlmalloc;

const SIZE: usize = 1 << 32;
/// Where compiled code goes, and its room.
pub(crate) const CODE_AT: usize = 1 << 20;
pub(crate) const CODE_SIZE: usize = (512 << 20) - CODE_AT;
const HEAP_AT: usize = CODE_AT + CODE_SIZE;

static BASE: AtomicUsize = AtomicUsize::new(0);
static RESERVED: Once = Once::new();

/// The window's start (reserved on first use).
pub fn base() -> usize {
    match BASE.load(Ordering::Acquire) {
        0 => {
            // Allocates nothing: the global allocator's first call comes here.
            RESERVED.call_once(|| BASE.store(reserve(), Ordering::Release));
            BASE.load(Ordering::Acquire)
        }
        base => base,
    }
}

/// `p`'s address in the window: its low 32 bits. Panics outside it (an
/// emulator on a stack, or a program without `Heap`).
pub(crate) fn low<T: ?Sized>(p: *const T) -> u32 {
    let at = p.cast::<u8>() as usize;
    assert!(
        at.wrapping_sub(base()) < SIZE,
        "compiled code can only reach the heap: is `window::Heap` the global allocator?"
    );
    at as u32
}

fn reserve() -> usize {
    // SAFETY: new mappings, placed by the system; then the heap's part of
    // the one just made is opened.
    unsafe {
        let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE;
        let at = libc::mmap(std::ptr::null_mut(), 2 * SIZE, libc::PROT_NONE, flags, -1, 0);
        if at == libc::MAP_FAILED {
            libc::abort();
        }
        let start = at as usize;
        let base = start.next_multiple_of(SIZE);
        // What is around the window goes back.
        if base > start {
            libc::munmap(at, base - start);
        }
        let end = base + SIZE;
        if start + 2 * SIZE > end {
            libc::munmap(end as *mut _, start + 2 * SIZE - end);
        }
        let rw = libc::PROT_READ | libc::PROT_WRITE;
        if libc::mprotect((base + HEAP_AT) as *mut _, SIZE - HEAP_AT, rw) != 0 {
            libc::abort();
        }
        if libc::mprotect(base as *mut _, 64 << 10, libc::PROT_READ) != 0 {
            libc::abort();
        }
        base
    }
}

/// The heap's part of the window, handed out from its start; what comes
/// back is dlmalloc's to reuse.
struct Rest(AtomicUsize);

// SAFETY: each region returned is new, readable and writable, and zero (the
// system's pages, never handed out before).
unsafe impl dlmalloc::Allocator for Rest {
    fn alloc(&self, size: usize) -> (*mut u8, usize, u32) {
        let at = self.0.load(Ordering::Relaxed);
        if size > SIZE - HEAP_AT - at {
            return (std::ptr::null_mut(), 0, 0);
        }
        self.0.store(at + size, Ordering::Relaxed);
        ((base() + HEAP_AT + at) as *mut u8, size, 0)
    }
    fn remap(&self, _: *mut u8, _: usize, _: usize, _: bool) -> *mut u8 {
        std::ptr::null_mut()
    }
    fn free_part(&self, _: *mut u8, _: usize, _: usize) -> bool {
        false
    }
    fn free(&self, _: *mut u8, _: usize) -> bool {
        false
    }
    fn can_release_part(&self, _: u32) -> bool {
        false
    }
    fn allocates_zeros(&self) -> bool {
        true
    }
    fn page_size(&self) -> usize {
        // The largest the platforms use (16 KiB on Apple's, 64 KiB on some
        // Linux ones).
        64 << 10
    }
}

static HEAP: Mutex<Dlmalloc<Rest>> = Mutex::new(Dlmalloc::new_with_allocator(Rest(AtomicUsize::new(0))));

fn heap() -> MutexGuard<'static, Dlmalloc<Rest>> {
    HEAP.lock().unwrap_or_else(PoisonError::into_inner)
}

thread_local! {
    /// This thread allocates from the system.
    static OUTSIDE: Cell<bool> = const { Cell::new(false) };
}

/// This thread's allocations come from the system from now on: nothing of
/// its own is for compiled code to reach, and it no longer waits for the
/// window's heap, nor makes others wait.
pub fn leave() {
    OUTSIDE.set(true);
}

fn inside(p: *const u8) -> bool {
    (p as usize).wrapping_sub(BASE.load(Ordering::Relaxed)) < SIZE
}

/// The global allocator that keeps the heap in the window (but what threads
/// that `leave` allocate).
pub struct Heap;

// SAFETY: dlmalloc's own guarantees, one thread at a time, or the system
// allocator's: which one a pointer came from, its address says.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if OUTSIDE.get() {
            // SAFETY: the caller's layout.
            return unsafe { System.alloc(l) };
        }
        // SAFETY: as above.
        unsafe { heap().malloc(l.size(), l.align()) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if OUTSIDE.get() {
            // SAFETY: as above.
            return unsafe { System.alloc_zeroed(l) };
        }
        // SAFETY: as above.
        unsafe { heap().calloc(l.size(), l.align()) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if !inside(p) {
            // SAFETY: allocated by it, with this layout.
            return unsafe { System.dealloc(p, l) };
        }
        // SAFETY: allocated here with this layout.
        unsafe { heap().free(p, l.size(), l.align()) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        if !inside(p) {
            // SAFETY: as above.
            return unsafe { System.realloc(p, l, size) };
        }
        // SAFETY: as above.
        unsafe { heap().realloc(p, l.size(), l.align(), size) }
    }
}
