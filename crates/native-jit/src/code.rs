//! Where compiled functions live: a part of the window seen twice, once to
//! run and once, elsewhere, to write, so no address is ever both.
#![allow(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock, PoisonError};

use crate::window::{CODE_AT, CODE_SIZE, base};

/// Functions start on their own cache line.
const LINE: usize = 64;

struct Area {
    /// The mapping written to.
    write: usize,
    room: Mutex<Room>,
}

struct Room {
    /// Handed out up to here.
    used: usize,
    /// Given back, by size.
    free: BTreeMap<usize, Vec<usize>>,
}

/// A function's place: its offset in the area, and its size there.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    at: usize,
    size: usize,
}

impl Place {
    /// Its address, in the window.
    pub fn address(self) -> usize {
        base() + CODE_AT + self.at
    }
}

fn area() -> Option<&'static Area> {
    static AREA: OnceLock<Option<Area>> = OnceLock::new();
    AREA.get_or_init(|| {
        let write = map()?;
        let room = Room {
            used: 0,
            free: BTreeMap::new(),
        };
        Some(Area {
            write,
            room: Mutex::new(room),
        })
    })
    .as_ref()
}

/// Maps the area, to run at its place in the window and to write elsewhere:
/// the latter's address.
fn map() -> Option<usize> {
    // SAFETY: a file of its own in memory, mapped over a part of the window
    // nothing else uses, and wherever the system likes.
    unsafe {
        let file = libc::memfd_create(c"texel-code".as_ptr(), libc::MFD_CLOEXEC);
        if file < 0 {
            return None;
        }
        let sized = libc::ftruncate(file, CODE_SIZE as libc::off_t) == 0;
        let run = libc::mmap(
            (base() + CODE_AT) as *mut _,
            CODE_SIZE,
            libc::PROT_READ | libc::PROT_EXEC,
            libc::MAP_SHARED | libc::MAP_FIXED,
            file,
            0,
        );
        let write = libc::mmap(
            std::ptr::null_mut(),
            CODE_SIZE,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            file,
            0,
        );
        libc::close(file);
        (sized && run != libc::MAP_FAILED && write != libc::MAP_FAILED).then_some(write as usize)
    }
}

/// Room for `len` bytes of code; `None` when there is none left.
pub fn reserve(len: usize) -> Option<Place> {
    let size = len.max(1).next_multiple_of(LINE);
    let mut room = area()?.room.lock().unwrap_or_else(PoisonError::into_inner);
    // The smallest place it fits in, the rest of it given back.
    if let Some((&found, places)) = room.free.range_mut(size..).next() {
        let at = places.pop()?;
        if places.is_empty() {
            room.free.remove(&found);
        }
        if found > size {
            room.free.entry(found - size).or_default().push(at + size);
        }
        return Some(Place { at, size });
    }
    if size > CODE_SIZE - room.used {
        return None;
    }
    let at = room.used;
    room.used += size;
    Some(Place { at, size })
}

/// Puts `code` at `place`.
pub fn write(place: Place, code: &[u8]) {
    assert!(code.len() <= place.size);
    let area = area().expect("a place in it");
    // SAFETY: `place` is this caller's until released, inside the mapping.
    unsafe {
        let to = (area.write + place.at) as *mut u8;
        std::ptr::copy_nonoverlapping(code.as_ptr(), to, code.len());
    }
    #[cfg(target_arch = "aarch64")]
    flush(place, code.len());
}

/// ARM's instruction cache does not follow what is written.
#[cfg(target_arch = "aarch64")]
fn flush(place: Place, len: usize) {
    unsafe extern "C" {
        fn __clear_cache(start: *mut libc::c_void, end: *mut libc::c_void);
    }
    let at = place.address();
    // SAFETY: a range of the mapping.
    unsafe { __clear_cache(at as *mut _, (at + len) as *mut _) }
}

/// Nothing runs or calls `place` any more.
pub fn release(place: Place) {
    if let Some(area) = area() {
        let mut room = area.room.lock().unwrap_or_else(PoisonError::into_inner);
        room.free.entry(place.size).or_default().push(place.at);
    }
}
