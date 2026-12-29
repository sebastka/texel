//! What the library's files were found to be, kept from one look through
//! the folders to the next, for as long as a file's size and date stay the
//! same. Finding it out can mean decompressing gigabytes: a zipped disc
//! whose SYSTEM.CNF is far into it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

/// Raised when the same file would now be found to be something else, or
/// what is kept of it changes: everything is then looked at again.
const FORMAT: u32 = 1;
/// Written this often while a look finds new things: one that is cut short
/// is not for nothing.
const SAVE_EVERY: Duration = Duration::from_secs(10);
/// Files not seen for this long are forgotten (a drive may be unplugged, a
/// share out of reach).
const FORGET_DAYS: u64 = 90;

#[derive(Serialize, Deserialize)]
struct Entry {
    /// The file's size and date.
    stamp: String,
    /// The day it was last seen.
    day: u64,
    found: Box<RawValue>,
}

#[derive(Serialize, Deserialize)]
struct Kept {
    format: u32,
    files: HashMap<String, Entry>,
}

#[derive(Default)]
struct State {
    files: HashMap<String, Entry>,
    changed: bool,
    /// When it was last written.
    saved: Option<Instant>,
}

/// Without a file (`default`), kept for as long as it is there itself.
#[derive(Default)]
pub struct Seen {
    file: Option<PathBuf>,
    state: Mutex<State>,
    /// Discs read of this look, and to read in all, as far as is known.
    read: AtomicUsize,
    all: AtomicUsize,
}

fn today() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400)
}

impl Seen {
    /// What `file` kept, if anything.
    pub fn load(file: &Path) -> Self {
        let kept = std::fs::read(file)
            .ok()
            .and_then(|t| serde_json::from_slice::<Kept>(&t).ok())
            .filter(|k| k.format == FORMAT);
        Self {
            file: Some(file.to_owned()),
            state: Mutex::new(State {
                files: kept.map(|k| k.files).unwrap_or_default(),
                changed: false,
                saved: Some(Instant::now()),
            }),
            ..Self::default()
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What `key` was found to be when it had this `stamp`, else what
    /// `find` finds; an error is not kept (the next look may succeed).
    pub fn or_find<T: Serialize + DeserializeOwned, E>(
        &self,
        key: &str,
        stamp: &str,
        find: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        let day = today();
        {
            let mut s = self.state();
            if let Some(e) = s.files.get_mut(key)
                && e.stamp == stamp
                && let Ok(found) = serde_json::from_str(e.found.get())
            {
                if e.day != day {
                    e.day = day;
                    s.changed = true;
                }
                return Ok(found);
            }
        }
        let found = find()?;
        let mut save = false;
        if let Ok(kept) = serde_json::value::to_raw_value(&found) {
            let mut s = self.state();
            let stamp = stamp.to_owned();
            s.files.insert(
                key.to_owned(),
                Entry {
                    stamp,
                    day,
                    found: kept,
                },
            );
            s.changed = true;
            save = s.saved.is_some_and(|t| t.elapsed() > SAVE_EVERY);
            if save {
                s.saved = Some(Instant::now());
            }
        }
        if save {
            self.save();
        }
        Ok(found)
    }

    pub(crate) fn to_read(&self, discs: usize) {
        self.all.fetch_add(discs, Ordering::Relaxed);
    }

    pub(crate) fn one_read(&self) {
        self.read.fetch_add(1, Ordering::Relaxed);
    }

    /// Discs read of this look through the folders, and those to read, as
    /// far as is known by now.
    pub fn progress(&self) -> (usize, usize) {
        (self.read.load(Ordering::Relaxed), self.all.load(Ordering::Relaxed))
    }

    /// Writes what is new to its file. Blocking.
    pub fn save(&self) {
        let Some(file) = &self.file else { return };
        let text = {
            let mut s = self.state();
            if !std::mem::take(&mut s.changed) {
                return;
            }
            let day = today();
            s.files.retain(|_, e| e.day + FORGET_DAYS >= day);
            let kept = Kept {
                format: FORMAT,
                files: std::mem::take(&mut s.files),
            };
            let text = serde_json::to_vec(&kept);
            s.files = kept.files;
            text
        };
        let written = text.map_err(std::io::Error::from).and_then(|t| {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = file.with_extension("tmp");
            std::fs::write(&tmp, t)?;
            std::fs::rename(&tmp, file)
        });
        if let Err(e) = written {
            tracing::warn!(error = %e, file = %file.display(), "keeping what the library's files are failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_looked_at_again_once_it_changes() {
        let dir = std::env::temp_dir().join(format!("texel-seen-{}", std::process::id()));
        let file = dir.join("seen.json");
        let find = |seen: &Seen, stamp: &str, now: Result<u32, ()>| {
            let mut looked = false;
            let found = seen.or_find("a", stamp, || {
                looked = true;
                now
            });
            (found, looked)
        };
        let seen = Seen::load(&file);
        assert_eq!(find(&seen, "1", Err(())), (Err(()), true));
        assert_eq!(find(&seen, "1", Ok(5)), (Ok(5), true));
        assert_eq!(find(&seen, "1", Ok(6)), (Ok(5), false));
        seen.save();
        let seen = Seen::load(&file);
        assert_eq!(find(&seen, "1", Ok(7)), (Ok(5), false));
        assert_eq!(find(&seen, "2", Ok(8)), (Ok(8), true));
        // Not seen for long: forgotten.
        seen.state().files.get_mut("a").unwrap().day -= FORGET_DAYS + 1;
        seen.save();
        assert_eq!(find(&Seen::load(&file), "2", Ok(9)), (Ok(9), true));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
