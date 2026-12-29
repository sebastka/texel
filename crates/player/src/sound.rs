//! The sound, through SDL. Frames are paced by the clock, not by the sound
//! card (whose blocks would make pictures uneven): the sound is played a
//! touch faster or slower to keep as much of it ahead as is wanted.

#[allow(clippy::wildcard_imports)]
use sdl3_sys::everything::*;

use crate::pads::{sdl_error, start_sdl};

/// Sound kept ahead: long enough for a frame that takes twice its time.
const AHEAD_MS: f32 = 45.0;
/// Played at most so much faster or slower (a quarter of a hundredth: not
/// heard).
const STRETCH: f32 = 0.0025;

pub struct Sound {
    stream: *mut SDL_AudioStream,
    rate: f32,
    volume: f32,
    /// What is ahead, smoothed (the card takes it in blocks).
    ahead: f32,
}

impl Sound {
    /// None when the computer has no sound.
    #[allow(unsafe_code)]
    pub fn open(rate: u32, volume: f32) -> Option<Self> {
        start_sdl();
        let spec = SDL_AudioSpec {
            format: SDL_AUDIO_S16LE,
            channels: 2,
            freq: rate as i32,
        };
        // SAFETY: the specification outlives the call; no callback.
        let stream = unsafe {
            if SDL_InitSubSystem(SDL_INIT_AUDIO) {
                // Small blocks, for a short delay.
                SDL_SetHint(SDL_HINT_AUDIO_DEVICE_SAMPLE_FRAMES, c"512".as_ptr());
                SDL_OpenAudioDeviceStream(
                    SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK,
                    &raw const spec,
                    None,
                    std::ptr::null_mut(),
                )
            } else {
                std::ptr::null_mut()
            }
        };
        if stream.is_null() {
            tracing::warn!(error = sdl_error(), "no sound");
            return None;
        }
        let mut sound = Self {
            stream,
            rate: rate as f32,
            volume: -1.0,
            ahead: AHEAD_MS,
        };
        sound.set_volume(volume);
        sound.pause(false);
        Some(sound)
    }

    #[allow(unsafe_code)]
    pub fn set_volume(&mut self, volume: f32) {
        if volume.to_bits() != self.volume.to_bits() {
            self.volume = volume;
            // As loudness is heard, not as it is measured.
            // SAFETY: the stream is open until dropped.
            unsafe { SDL_SetAudioStreamGain(self.stream, volume.clamp(0.0, 1.0).powi(2)) };
        }
    }

    #[allow(unsafe_code)]
    pub fn pause(&mut self, on: bool) {
        // SAFETY: as above.
        unsafe {
            if on {
                SDL_PauseAudioStreamDevice(self.stream);
            } else {
                SDL_ResumeAudioStreamDevice(self.stream);
            }
        }
    }

    /// Milliseconds of sound ahead.
    #[allow(unsafe_code)]
    fn queued(&self) -> f32 {
        // SAFETY: as above.
        let bytes = unsafe { SDL_GetAudioStreamQueued(self.stream) };
        bytes as f32 / 4.0 / self.rate * 1000.0
    }

    #[allow(unsafe_code)]
    fn put(&mut self, samples: &[i16]) {
        // SAFETY: as above; the samples are copied.
        unsafe { SDL_PutAudioStreamData(self.stream, samples.as_ptr().cast(), size_of_val(samples) as i32) };
    }

    /// A frame's sound: interleaved stereo.
    #[allow(unsafe_code)]
    pub fn play(&mut self, samples: &[i16]) {
        let queued = self.queued();
        // It ran out (a slow frame, a pause): ahead again at once.
        if queued < 1.0 {
            let silence = (AHEAD_MS / 1000.0 * self.rate) as usize * 2;
            self.put(&vec![0; silence]);
            self.ahead = AHEAD_MS;
        } else if queued > 4.0 * AHEAD_MS {
            // Far too much of it: dropped, rather than heard late.
            return;
        }
        self.put(samples);
        self.ahead += (queued - self.ahead) * 0.05;
        // SAFETY: as above.
        unsafe { SDL_SetAudioStreamFrequencyRatio(self.stream, ratio(self.ahead)) };
    }
}

/// How fast to play with so much ahead.
fn ratio(ahead: f32) -> f32 {
    1.0 + ((ahead - AHEAD_MS) / AHEAD_MS).clamp(-1.0, 1.0) * STRETCH
}

impl Drop for Sound {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: not used after.
        unsafe { SDL_DestroyAudioStream(self.stream) };
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn more_ahead_plays_faster() {
        use super::{AHEAD_MS, ratio};
        assert!((ratio(AHEAD_MS) - 1.0).abs() < 1e-6);
        assert!(ratio(2.0 * AHEAD_MS) > 1.002 && ratio(100.0 * AHEAD_MS) < 1.003);
        assert!(ratio(0.0) < 0.998);
    }
}
