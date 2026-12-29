//! The server's discs, read over the network a block at a time as the game
//! asks, the likely next ones ahead of it (`reads.rs`), and kept on this computer: what was
//! read once is not asked for again.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

use anyhow::Context;
use texel_disc::{FileReader, ReadError};
use texel_player::disc::CHUNK;

use crate::lock;
use crate::reads::{self, Block, Learnt, Reads};
use crate::server::{self, Link, RemoteFile, plain};

/// Had ahead at once: requests, blocks in all, and blocks in one request.
/// The game's own reads share the line with them.
const REQUESTS: u32 = 4;
const UNDER_WAY: u64 = 8;
const TOGETHER: u64 = 4;
/// How often the server is told what was read.
const TELL_EVERY: Duration = Duration::from_secs(20);
/// A read waits this long for a server that does not answer.
const PATIENCE: Duration = Duration::from_secs(60);
/// A read that takes longer is worth telling.
const LONG: Duration = Duration::from_secs(3);
/// Discs kept: the oldest go past this. (Those downloaded do not count.)
const KEPT: u64 = 40 << 30;
/// In a disc's directory, when it is downloaded: it stays until removed.
pub(crate) const KEEP: &str = "keep.json";

/// Games being played from the server, and reads of theirs that wait now:
/// downloads let them pass.
pub(crate) static PLAYING: AtomicUsize = AtomicUsize::new(0);
pub(crate) static WAITING: AtomicUsize = AtomicUsize::new(0);

/// Counts one, for as long as it is held.
struct Counted(&'static AtomicUsize);

impl Counted {
    fn new(n: &'static AtomicUsize) -> Self {
        n.fetch_add(1, Ordering::Relaxed);
        Self(n)
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A file's name in its disc's directory, without its extension.
fn block_file(index: usize, f: &RemoteFile) -> String {
    format!("{index}-{}", plain(&f.version))
}

/// What a directory has of a disc's files, and all there is, in bytes.
pub(crate) fn on_disk(dir: &Path, files: &[RemoteFile]) -> (u64, u64) {
    let have = files.iter().enumerate().map(|(i, f)| {
        let map = std::fs::read(dir.join(format!("{}.map", block_file(i, f)))).unwrap_or_default();
        bytes_here(&map, f.size)
    });
    (have.sum(), files.iter().map(|f| f.size).sum())
}

fn bytes_here(map: &[u8], size: u64) -> u64 {
    let blocks = map.iter().filter(|b| **b != 0).count() as u64;
    if blocks >= size.div_ceil(CHUNK) {
        size
    } else {
        blocks * CHUNK
    }
}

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
        let name = block_file(index, f);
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
        // (Removed meanwhile.)
        if !self.map.parent().is_some_and(Path::is_dir) {
            return Ok(());
        }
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

/// A disc of the server's: one for all who read it, the game and the
/// download.
pub(crate) struct Disc {
    link: Arc<Link>,
    game: String,
    versions: Vec<String>,
    files: Vec<Mutex<Blocks>>,
    /// File and block being asked for.
    coming: Mutex<HashSet<(usize, u64)>>,
    came: Condvar,
}

/// The discs open now, by game.
pub(crate) type Discs = Mutex<HashMap<String, Weak<Disc>>>;

/// What a game reads of a disc.
struct Shared {
    disc: Arc<Disc>,
    plan: Mutex<Plan>,
    reads: Mutex<Reads>,
}

/// Blocks to have ahead.
#[derive(Default)]
struct Plan {
    queue: VecDeque<Block>,
    /// Under way.
    requests: u32,
    blocks: u64,
}

impl Disc {
    /// The disc, its files as the server has them now.
    pub fn open(
        discs: &Discs,
        link: Arc<Link>,
        dir: &Path,
        game: &str,
        files: &[RemoteFile],
    ) -> anyhow::Result<Arc<Self>> {
        let versions: Vec<String> = files.iter().map(|f| f.version.clone()).collect();
        let mut discs = lock(discs);
        if let Some(d) = discs.get(game).and_then(Weak::upgrade)
            && d.versions == versions
        {
            return Ok(d);
        }
        std::fs::create_dir_all(dir)?;
        // Other versions' blocks are of no use.
        let names: HashSet<String> = files.iter().enumerate().map(|(i, f)| block_file(i, f)).collect();
        for f in std::fs::read_dir(dir)?.flatten().map(|e| e.path()) {
            let blocks = f.extension().is_some_and(|e| e == "data" || e == "map");
            if blocks && !f.file_stem().is_some_and(|s| names.contains(&*s.to_string_lossy())) {
                let _ = std::fs::remove_file(f);
            }
        }
        let disc = Arc::new(Self {
            link,
            game: game.to_owned(),
            versions,
            files: files
                .iter()
                .enumerate()
                .map(|(i, f)| Blocks::open(dir, i, f).map(Mutex::new))
                .collect::<anyhow::Result<_>>()?,
            coming: Mutex::default(),
            came: Condvar::new(),
        });
        discs.retain(|_, d| d.strong_count() > 0);
        discs.insert(game.to_owned(), Arc::downgrade(&disc));
        Ok(disc)
    }

    /// What is here of it, and all there is, in bytes.
    pub fn progress(&self) -> (u64, u64) {
        self.files.iter().fold((0, 0), |(have, all), f| {
            let f = lock(f);
            (have + bytes_here(&f.have, f.size), all + f.size)
        })
    }

    /// The next blocks not here nor coming, `most` at once at most: they
    /// are to be fetched. `from`: a file and a block to look from, moved on.
    pub fn claim(&self, from: &mut (usize, u64), most: u64) -> Option<(usize, u64, u64)> {
        while let Some(f) = self.files.get(from.0) {
            // (In this order, as everywhere.)
            let mut coming = lock(&self.coming);
            let f = lock(f);
            let blocks = f.have.len() as u64;
            let wanting = |b: u64, coming: &HashSet<_>| !f.has(b) && !coming.contains(&(from.0, b));
            if let Some(first) = (from.1..blocks).find(|b| wanting(*b, &coming)) {
                let n = (first..blocks.min(first + most))
                    .take_while(|b| wanting(*b, &coming))
                    .count() as u64;
                coming.extend((first..first + n).map(|b| (from.0, b)));
                from.1 = first + n;
                return Some((from.0, first, n));
            }
            *from = (from.0 + 1, 0);
        }
        None
    }

    fn has(&self, file: usize, block: u64) -> bool {
        lock(&self.files[file]).has(block)
    }

    /// Asks for `n` blocks, already in `coming`, and keeps each as it comes.
    pub async fn fetch(&self, file: usize, block: u64, n: u64) -> anyhow::Result<()> {
        let done = self.receive(file, block, n).await;
        let mut coming = lock(&self.coming);
        for b in block..block + n {
            coming.remove(&(file, b));
        }
        self.came.notify_all();
        done
    }

    async fn receive(&self, file: usize, block: u64, n: u64) -> anyhow::Result<()> {
        let path = format!(
            "games/{}/files/{file}/blocks/{block}?v={}&n={n}",
            self.game, self.versions[file]
        );
        let size = lock(&self.files[file]).size;
        let mut answer = self.link.open(&path).await?;
        let mut bytes = Vec::with_capacity(CHUNK as usize);
        let mut next = block;
        while next < block + n {
            let expected = CHUNK.min(size.saturating_sub(next * CHUNK)) as usize;
            while bytes.len() < expected {
                let part = answer.chunk().await.map_err(reqwest::Error::without_url)?;
                bytes.extend_from_slice(&part.context("a block came short")?);
            }
            lock(&self.files[file])
                .put(next, &bytes[..expected])
                .context("keeping a disc's blocks")?;
            bytes.drain(..expected);
            lock(&self.coming).remove(&(file, next));
            self.came.notify_all();
            next += 1;
        }
        Ok(())
    }
}

impl Shared {
    /// Asks for the next blocks of the plan, those not here nor coming.
    fn pump(self: &Arc<Self>, runtime: &tokio::runtime::Handle) {
        let mut plan = lock(&self.plan);
        while plan.requests < REQUESTS && plan.blocks < UNDER_WAY {
            let Some(b) = plan.queue.pop_front() else {
                return;
            };
            let (file, first) = reads::place(b);
            // (Blocks past the end count as here.)
            if file >= self.disc.files.len() || self.disc.has(file, first) {
                continue;
            }
            let mut coming = lock(&self.disc.coming);
            if !coming.insert((file, first)) {
                continue;
            }
            // Those after it, in the same request.
            let mut n = 1;
            while n < TOGETHER && plan.blocks + n < UNDER_WAY {
                let Some(at) = plan.queue.iter().position(|q| *q == b + n as u32) else {
                    break;
                };
                if self.disc.has(file, first + n) || !coming.insert((file, first + n)) {
                    break;
                }
                plan.queue.remove(at);
                n += 1;
            }
            drop(coming);
            plan.requests += 1;
            plan.blocks += n;
            let (s, on) = (self.clone(), runtime.clone());
            runtime.spawn(async move {
                if let Err(e) = s.disc.fetch(file, first, n).await {
                    // The game asks for it when it needs it.
                    tracing::debug!(error = format!("{e:#}"), "reading ahead failed");
                }
                let mut plan = lock(&s.plan);
                plan.requests -= 1;
                plan.blocks -= n;
                drop(plan);
                s.pump(&on);
            });
        }
    }

    /// Tells the server what the game read, since last told.
    async fn tell(&self) {
        let Some(told) = lock(&self.reads).tell() else {
            return;
        };
        if let Err(e) = self.disc.link.tell_reads(&self.disc.game, &told).await {
            tracing::debug!(error = format!("{e:#}"), "telling what the game read failed");
            if server::refused(&e) {
                lock(&self.reads).stop_telling();
            }
        }
    }
}

pub(crate) type Waits = Box<dyn Fn(Option<Duration>) + Send + Sync>;

pub(crate) struct Stream {
    shared: Arc<Shared>,
    runtime: tokio::runtime::Handle,
    /// Told when a read waits long, and once it came: after how long.
    waits: Waits,
    _playing: Counted,
}

impl Stream {
    /// `learnt`: what the server knows of the disc's reads, if it learns.
    pub fn open(
        disc: Arc<Disc>,
        runtime: tokio::runtime::Handle,
        dir: &Path,
        learnt: Option<Learnt>,
        waits: Waits,
    ) -> Self {
        // Used now: the last to go.
        let _ = File::open(dir).and_then(|d| d.set_modified(SystemTime::now()));
        if let Some(discs) = dir.parent() {
            make_room(discs, dir, KEPT);
        }
        let stream = Self {
            shared: Arc::new(Shared {
                disc,
                plan: Mutex::default(),
                reads: Mutex::new(Reads::new(learnt)),
            }),
            runtime,
            waits,
            _playing: Counted::new(&PLAYING),
        };
        let shared = Arc::downgrade(&stream.shared);
        stream.runtime.spawn(async move {
            loop {
                tokio::time::sleep(TELL_EVERY).await;
                let Some(s) = shared.upgrade() else { return };
                s.tell().await;
            }
        });
        stream.look_ahead();
        stream
    }

    /// Asks for the blocks likely to come next, rather than those expected
    /// before.
    fn look_ahead(&self) {
        let next = lock(&self.shared.reads).plan();
        lock(&self.shared.plan).queue = next.into();
        self.shared.pump(&self.runtime);
    }

    fn need(&self, file: usize, block: u64) -> anyhow::Result<()> {
        if self.shared.disc.has(file, block) {
            return Ok(());
        }
        let (asked, mut told) = (Instant::now(), false);
        let came = self.wait_for(file, block, || {
            if !told && asked.elapsed() > LONG {
                told = true;
                (self.waits)(None);
            }
        });
        if told && came.is_ok() {
            (self.waits)(Some(asked.elapsed()));
        }
        came
    }

    /// `still`: called now and then meanwhile.
    fn wait_for(&self, file: usize, block: u64, mut still: impl FnMut()) -> anyhow::Result<()> {
        let s = &self.shared.disc;
        let _waiting = Counted::new(&WAITING);
        let until = Instant::now() + PATIENCE;
        let mut pause = Duration::from_millis(250);
        loop {
            still();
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

impl Drop for Stream {
    /// What is left to tell, on its way while the application runs on.
    fn drop(&mut self) {
        let s = self.shared.clone();
        lock(&s.plan).queue.clear();
        self.runtime.spawn(async move { s.tell().await });
    }
}

impl FileReader for Stream {
    /// (The player reads whole blocks, and keeps the last ones.)
    fn read_at(&mut self, file: usize, offset: u64, buf: &mut [u8]) -> Result<(), ReadError> {
        if file >= self.shared.disc.files.len() {
            return Err(ReadError::Io(format!("no file {file}")));
        }
        if buf.is_empty() {
            return Ok(());
        }
        let blocks = offset / CHUNK..=(offset + buf.len() as u64 - 1) / CHUNK;
        for b in blocks {
            let asked = Instant::now();
            self.need(file, b).map_err(|e| ReadError::Io(format!("{e:#}")))?;
            let waited = asked.elapsed();
            if waited > Duration::from_millis(1) {
                tracing::debug!(
                    ms = waited.as_millis() as u64,
                    file,
                    block = b,
                    "the game waited for the server"
                );
            }
            lock(&self.shared.reads).read(reads::block(file, b));
            self.look_ahead();
        }
        let mut f = lock(&self.shared.disc.files[file]);
        f.data
            .seek(SeekFrom::Start(offset))
            .and_then(|_| f.data.read_exact(buf))
            .map_err(|e| ReadError::Io(e.to_string()))
    }

    fn jumped(&mut self, from_start: bool) {
        lock(&self.shared.reads).jumped(from_start);
    }
}

/// Deletes the discs used longest ago while they take more than `most`,
/// but for `used`.
fn make_room(discs: &Path, used: &Path, most: u64) {
    let mut kept: Vec<(SystemTime, u64, PathBuf)> = std::fs::read_dir(discs)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| !e.path().join(KEEP).exists())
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
        std::fs::write(new.join(KEEP), "{}").unwrap();
        make_room(discs.path(), &used, 0);
        assert!(used.exists() && new.exists());
        std::fs::remove_file(new.join(KEEP)).unwrap();
        make_room(discs.path(), &used, 0);
        assert!(used.exists() && !new.exists());
    }
}
