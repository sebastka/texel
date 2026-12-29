//! The server's discs, read over the network a block at a time as the game
//! asks, the next ones ahead of it, and kept on this computer: what was
//! read once is not asked for again.

use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use anyhow::Context;
use texel_disc::{FileReader, ReadError};
use texel_player::disc::CHUNK;

use crate::lock;
use crate::server::{Link, RemoteFile, plain};

/// Blocks asked for ahead, in one request.
const AHEAD: u64 = 8;
/// A read waits this long for a server that does not answer.
const PATIENCE: Duration = Duration::from_secs(60);
/// Discs kept: the oldest go past this.
const KEPT: u64 = 40 << 30;

/// A file of a disc: its blocks here.
struct Blocks {
    data: File,
    size: u64,
    /// By block: whether it is here. (A byte each: 18,000 for a DVD.)
    have: Vec<u8>,
    map: PathBuf,
    /// Blocks written since the map was.
    news: u32,
}

impl Blocks {
    fn open(dir: &Path, index: usize, f: &RemoteFile) -> anyhow::Result<Self> {
        let name = format!("{index}-{}", plain(&f.version));
        let data = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(format!("{name}.data")))?;
        let map = dir.join(format!("{name}.map"));
        let count = usize::try_from(f.size.div_ceil(CHUNK))?;
        let have = match std::fs::read(&map) {
            Ok(m) if m.len() == count => m,
            _ => vec![0; count],
        };
        Ok(Self {
            data,
            size: f.size,
            have,
            map,
            news: 0,
        })
    }

    fn has(&self, block: u64) -> bool {
        self.have.get(block as usize).is_none_or(|h| *h != 0)
    }

    fn put(&mut self, block: u64, bytes: &[u8]) -> std::io::Result<()> {
        self.data.seek(SeekFrom::Start(block * CHUNK))?;
        self.data.write_all(bytes)?;
        for i in 0..(bytes.len() as u64).div_ceil(CHUNK) {
            if let Some(h) = self.have.get_mut((block + i) as usize) {
                *h = 1;
            }
        }
        self.news += 1;
        if self.news >= 256 {
            self.write_map()?;
        }
        Ok(())
    }

    /// The map says a block is here only once it is on the disk.
    fn write_map(&mut self) -> std::io::Result<()> {
        self.data.sync_data()?;
        crate::write(&self.map, &self.have)?;
        self.news = 0;
        Ok(())
    }
}

impl Drop for Blocks {
    fn drop(&mut self) {
        if self.news > 0
            && let Err(e) = self.write_map()
        {
            tracing::warn!(error = %e, "keeping a disc's blocks failed");
        }
    }
}

struct Shared {
    link: Arc<Link>,
    game: String,
    versions: Vec<String>,
    files: Vec<Mutex<Blocks>>,
    /// File and block being asked for.
    coming: Mutex<HashSet<(usize, u64)>>,
    came: Condvar,
}

impl Shared {
    fn has(&self, file: usize, block: u64) -> bool {
        lock(&self.files[file]).has(block)
    }

    /// Asks for `n` blocks, already in `coming`, and keeps them.
    async fn fetch(&self, file: usize, block: u64, n: u64) -> anyhow::Result<()> {
        let path = format!(
            "games/{}/files/{file}/blocks/{block}?v={}&n={n}",
            self.game, self.versions[file]
        );
        let bytes = self.link.bytes(&path).await;
        let done = bytes.and_then(|b| {
            let mut f = lock(&self.files[file]);
            let expected = (n * CHUNK).min(f.size.saturating_sub(block * CHUNK));
            anyhow::ensure!(b.len() as u64 == expected, "a block came short");
            f.put(block, &b).context("keeping a disc's blocks")
        });
        let mut coming = lock(&self.coming);
        for b in block..block + n {
            coming.remove(&(file, b));
        }
        self.came.notify_all();
        done
    }
}

pub(crate) struct Stream {
    shared: Arc<Shared>,
    runtime: tokio::runtime::Handle,
    /// The last block read, by file.
    last: Vec<Option<u64>>,
}

impl Stream {
    pub fn open(
        link: Arc<Link>,
        runtime: tokio::runtime::Handle,
        discs: &Path,
        game: &str,
        files: &[RemoteFile],
    ) -> anyhow::Result<Self> {
        let dir = discs.join(plain(game));
        std::fs::create_dir_all(&dir)?;
        // Used now: the last to go.
        let _ = File::open(&dir).and_then(|d| d.set_modified(SystemTime::now()));
        make_room(discs, &dir, KEPT);
        Ok(Self {
            last: vec![None; files.len()],
            shared: Arc::new(Shared {
                link,
                game: game.to_owned(),
                versions: files.iter().map(|f| f.version.clone()).collect(),
                files: files
                    .iter()
                    .enumerate()
                    .map(|(i, f)| Blocks::open(&dir, i, f).map(Mutex::new))
                    .collect::<anyhow::Result<_>>()?,
                coming: Mutex::default(),
                came: Condvar::new(),
            }),
            runtime,
        })
    }

    /// Asks for the blocks after `block`, those not here nor coming.
    fn look_ahead(&self, file: usize, block: u64) {
        let s = &self.shared;
        let count = lock(&s.files[file]).have.len() as u64;
        let mut coming = lock(&s.coming);
        let missing = |b: &u64| !s.has(file, *b) && !coming.contains(&(file, *b));
        let Some(first) = (block + 1..count.min(block + 1 + AHEAD)).find(missing) else {
            return;
        };
        // Half the way there at least, not a block at each read.
        if first > block + AHEAD / 2 {
            return;
        }
        let n = (first..count.min(first + AHEAD)).take_while(missing).count() as u64;
        coming.extend((first..first + n).map(|b| (file, b)));
        drop(coming);
        let s = s.clone();
        self.runtime.spawn(async move {
            if let Err(e) = s.fetch(file, first, n).await {
                tracing::debug!(error = format!("{e:#}"), "reading ahead failed");
            }
        });
    }

    fn need(&self, file: usize, block: u64) -> anyhow::Result<()> {
        let s = &self.shared;
        let until = Instant::now() + PATIENCE;
        let mut pause = Duration::from_millis(250);
        loop {
            let mut coming = lock(&s.coming);
            if s.has(file, block) {
                return Ok(());
            }
            if coming.contains(&(file, block)) {
                let _unused = s.came.wait_timeout(coming, Duration::from_secs(1));
                anyhow::ensure!(Instant::now() < until, "the server does not answer");
                continue;
            }
            coming.insert((file, block));
            drop(coming);
            match self.runtime.block_on(s.fetch(file, block, 1)) {
                Ok(()) => return Ok(()),
                Err(e) if Instant::now() + pause > until => return Err(e),
                Err(e) => tracing::warn!(error = format!("{e:#}"), "reading from the server failed, again soon"),
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_secs(5));
        }
    }
}

impl FileReader for Stream {
    /// (The player reads whole blocks.)
    fn read_at(&mut self, file: usize, offset: u64, buf: &mut [u8]) -> Result<(), ReadError> {
        if file >= self.last.len() {
            return Err(ReadError::Io(format!("no file {file}")));
        }
        if buf.is_empty() {
            return Ok(());
        }
        let blocks = offset / CHUNK..=(offset + buf.len() as u64 - 1) / CHUNK;
        for b in blocks {
            // Read in order: more will follow.
            if self.last[file].is_some_and(|l| l == b || l + 1 == b) {
                self.look_ahead(file, b);
            }
            self.need(file, b).map_err(|e| ReadError::Io(format!("{e:#}")))?;
            self.last[file] = Some(b);
        }
        let mut f = lock(&self.shared.files[file]);
        f.data
            .seek(SeekFrom::Start(offset))
            .and_then(|_| f.data.read_exact(buf))
            .map_err(|e| ReadError::Io(e.to_string()))
    }
}

/// Deletes the discs used longest ago while they take more than `most`,
/// but for `used`.
fn make_room(discs: &Path, used: &Path, most: u64) {
    let mut kept: Vec<(SystemTime, u64, PathBuf)> = std::fs::read_dir(discs)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let blocks: usize = std::fs::read_dir(e.path())
                .ok()?
                .flatten()
                .filter(|f| f.path().extension().is_some_and(|x| x == "map"))
                .filter_map(|f| std::fs::read(f.path()).ok())
                .map(|m| m.iter().filter(|b| **b != 0).count())
                .sum();
            Some((e.metadata().ok()?.modified().ok()?, blocks as u64 * CHUNK, e.path()))
        })
        .collect();
    kept.sort();
    let mut total: u64 = kept.iter().map(|(_, n, _)| n).sum();
    for (_, size, dir) in kept {
        if total <= most {
            break;
        }
        if dir == used {
            continue;
        }
        if let Err(e) = std::fs::remove_dir_all(&dir) {
            tracing::warn!(error = %e, dir = %dir.display(), "removing an old disc failed");
        }
        total -= size;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_are_kept_between_runs() {
        let dir = tempfile::tempdir().unwrap();
        let f = RemoteFile {
            name: "a.bin".into(),
            size: 2 * CHUNK + 10,
            version: "1-2".into(),
        };
        let mut b = Blocks::open(dir.path(), 0, &f).unwrap();
        assert!(!b.has(0) && !b.has(2));
        // Past the end: nothing to ask for.
        assert!(b.has(3));
        b.put(1, &vec![7; CHUNK as usize + 10]).unwrap();
        drop(b);
        let b = Blocks::open(dir.path(), 0, &f).unwrap();
        assert!(!b.has(0) && b.has(1) && b.has(2));
        // Another version of the file: from nothing.
        let newer = RemoteFile {
            version: "2-2".into(),
            ..f
        };
        assert!(!Blocks::open(dir.path(), 0, &newer).unwrap().has(1));
    }

    #[test]
    fn the_oldest_discs_make_room() {
        let discs = tempfile::tempdir().unwrap();
        let dir = |name: &str, age: u64| {
            let d = discs.path().join(name);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("0-1.map"), [1, 1, 0]).unwrap();
            let at = SystemTime::now() - Duration::from_secs(age);
            File::open(&d).unwrap().set_modified(at).unwrap();
            d
        };
        let (old, used, new) = (dir("old", 300), dir("used", 200), dir("new", 100));
        make_room(discs.path(), &used, 4 * CHUNK);
        assert!(!old.exists() && used.exists() && new.exists());
        make_room(discs.path(), &used, 0);
        assert!(used.exists() && !new.exists());
    }
}
