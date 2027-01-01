//! Where the player is in the world, for cartridges' clocks.
#![allow(unsafe_code)] // SDL is a C library.

use sdl3_sys::time::{SDL_DateTime, SDL_GetCurrentTime, SDL_TimeToDateTime};

/// In seconds east of Greenwich (0 when the system does not know).
pub fn zone() -> i32 {
    let (mut ticks, mut there) = (0, SDL_DateTime::default());
    // SAFETY: both write to what they are given only, and need nothing
    // started before.
    let known = unsafe { SDL_GetCurrentTime(&raw mut ticks) && SDL_TimeToDateTime(ticks, &raw mut there, true) };
    if known { there.utc_offset } else { 0 }
}
