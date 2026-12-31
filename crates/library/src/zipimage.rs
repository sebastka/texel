//! Disc images inside zip files, read without unpacking them (see
//! `texel_images::zip`). The server keeps each deflated image's seek index
//! in its cache directory, named after the zip and the entry; the library
//! scan only names them, and they are built after it, in the background,
//! or when an image is read before its index is there (`ensure_index`).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use texel_images::zip::{SeekIndex, ZipReader};

/// A disc image inside a zip, and where its seek index is kept (deflated
/// ones; built later, `ensure_index`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZipEntry {
    pub entry: texel_images::zip::ZipEntry,
    pub index: Option<PathBuf>,
}

impl std::ops::Deref for ZipEntry {
    type Target = texel_images::zip::ZipEntry;
    fn deref(&self) -> &Self::Target {
        &self.entry
    }
}

/// What a zip holds: its disc images (name, entry), its CUE sheets (name,
/// text), and its SBI files (name, the entry's full name). Names are
/// without the directories inside the zip.
#[derive(Serialize, Deserialize)]
pub struct Listing {
    pub images: Vec<(String, ZipEntry)>,
    /// Images of consoles without an emulator (not indexed).
    #[serde(default)]
    pub others: Vec<(String, ZipEntry)>,
    pub cues: Vec<(String, String)>,
    pub sbis: Vec<(String, String)>,
}

/// Lists a zip's images, CUE sheets and SBI files, naming each deflated
/// image's seek index in `index_dir` (built later: `ensure_index`).
pub fn list(path: &Path, index_dir: &Path) -> anyhow::Result<Listing> {
    let meta = path.metadata()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let listing = texel_images::zip::list(File::open(path)?)?;
    for (name, method) in &listing.unsupported {
        tracing::warn!(zip = %path.display(), entry = %name, method = %method, "unsupported compression, ignored");
    }
    let images = listing
        .images
        .into_iter()
        .map(|(name, entry)| {
            let index = entry.deflated.then(|| {
                let key = format!(
                    "{}\n{}\n{}\n{mtime}\n{name}\n{:08x}",
                    path.display(),
                    meta.len(),
                    entry.position,
                    entry.crc
                );
                index_dir.join(format!("{}.idx", crate::cache_key(&key)))
            });
            (name, ZipEntry { entry, index })
        })
        .collect();
    let others = listing.others.into_iter();
    Ok(Listing {
        images,
        others: others
            .map(|(name, entry)| (name, ZipEntry { entry, index: None }))
            .collect(),
        cues: listing.cues,
        sbis: listing.sbis,
    })
}

/// A file read once from start to end, kept out of the page cache as it
/// goes.
struct Unpaged {
    file: File,
    read: u64,
}

impl Read for Unpaged {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.file.read(buf)?;
        self.read += n as u64;
        if self.read >= crate::pagecache::STEP {
            crate::pagecache::drop(&self.file);
            self.read = 0;
        }
        Ok(n)
    }
}

impl Seek for Unpaged {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.file.seek(to)
    }
}

/// Builds a deflated image's seek index if it is not there yet (a few
/// seconds per GB). Blocking. Two callers for the same index (the
/// background builder, a player's read) build it once: the second waits.
/// Returns whether it built it.
pub fn ensure_index(zip: &Path, entry: &ZipEntry) -> anyhow::Result<bool> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock, PoisonError};
    static BUILDING: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let Some(index) = &entry.index else {
        return Ok(false);
    };
    if index.is_file() {
        return Ok(false);
    }
    let lock = BUILDING
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(index.clone())
        .or_default()
        .clone();
    let _building = lock.lock().unwrap_or_else(PoisonError::into_inner);
    if index.is_file() {
        return Ok(false);
    }
    tracing::info!(zip = %zip.display(), "building a zipped image's seek index (once)");
    let started = std::time::Instant::now();
    let mut file = Unpaged {
        file: File::open(zip)?,
        read: 0,
    };
    let built = SeekIndex::build(&mut file, entry, &mut |_, _| {});
    // Read once: not kept in the page cache.
    crate::pagecache::drop(&file.file);
    let built = built.with_context(|| format!("indexing {}", zip.display()))?;
    if let Some(dir) = index.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = index.with_extension("tmp");
    let mut out = File::create(&tmp)?;
    out.write_all(built.as_bytes())?;
    out.sync_all()?;
    std::fs::rename(&tmp, index)?;
    tracing::info!(zip = %zip.display(), seconds = started.elapsed().as_secs(), "seek index built");
    Ok(true)
}

/// A zip's file, and per deflated entry its index and decompressor.
pub struct ZipHandle {
    path: PathBuf,
    /// Whether a missing seek index is built before reading (else the
    /// stream is read from its start).
    indexing: bool,
    reader: ZipReader<File>,
    /// Entries whose index was looked for (by their data's offset).
    looked: std::collections::HashSet<u64>,
}

impl ZipHandle {
    /// `indexing`: build a missing seek index before reading; else read
    /// from the stream's start (a few reads near the start, as the library
    /// scan's).
    pub fn open(path: &Path, indexing: bool) -> anyhow::Result<Self> {
        Ok(Self {
            path: path.to_owned(),
            indexing,
            reader: ZipReader::new(File::open(path)?),
            looked: std::collections::HashSet::new(),
        })
    }

    pub fn read(&mut self, entry: &ZipEntry, offset: u64, buf: &mut [u8]) -> anyhow::Result<()> {
        if let Some(index) = &entry.index
            && self.looked.insert(entry.data_start)
            && (self.indexing || index.is_file())
        {
            // Not built yet (the background builder has not got to it):
            // now, the read waits.
            ensure_index(&self.path, entry)?;
            let bytes = std::fs::read(index)?;
            self.reader
                .set_index(entry, Arc::new(SeekIndex::from_bytes(bytes, entry.size)?));
        }
        self.reader.read(entry, offset, buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_zip(path: &Path, files: &[(&str, &[u8], bool)]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, content, deflate) in files {
            let method = if *deflate {
                zip::CompressionMethod::Deflated
            } else {
                zip::CompressionMethod::Stored
            };
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(method)
                .large_file(true);
            zip.start_file(*name, options).unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap();
    }

    /// The server's side: indexes named by the listing, built by the first
    /// read, found by the next listing. (Reading anywhere is tested in
    /// `texel_images::zip`.)
    #[test]
    fn indexes_in_the_cache() {
        let dir = std::env::temp_dir().join(format!("texel-zip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("game.zip");
        let image: Vec<u8> = (0..(9u32 << 20))
            .map(|i| (i / 4096 % 251) as u8 ^ (i % 3) as u8)
            .collect();
        write_zip(
            &path,
            &[("Game/game.bin", &image, true), ("stored.iso", &image[..5000], false)],
        );
        let listing = list(&path, &dir.join("index")).unwrap();
        let (deflated, stored) = (&listing.images[0].1, &listing.images[1].1);
        assert!(deflated.index.as_ref().is_some_and(|p| !p.exists()));
        assert!(stored.index.is_none());

        // Not indexing (as the library scan reads): no index built.
        let mut scan = ZipHandle::open(&path, false).unwrap();
        let mut buf = vec![0u8; 4096];
        scan.read(deflated, 3 << 20, &mut buf).unwrap();
        assert!(buf[..] == image[3 << 20..(3 << 20) + 4096]);
        assert!(deflated.index.as_ref().is_some_and(|p| !p.exists()));

        let mut h = ZipHandle::open(&path, true).unwrap();
        h.read(deflated, (9 << 20) - 100, &mut buf[..100]).unwrap();
        assert!(buf[..100] == image[(9 << 20) - 100..]);
        assert!(
            deflated.index.as_ref().is_some_and(|p| p.is_file()),
            "built by the first read"
        );
        let again = list(&path, &dir.join("index")).unwrap();
        assert_eq!(again.images[0].1, *deflated);
        // A second handle loads it.
        let mut other = ZipHandle::open(&path, false).unwrap();
        other.read(deflated, 6 << 20, &mut buf).unwrap();
        assert!(buf[..] == image[6 << 20..(6 << 20) + 4096]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod real {
    use super::*;

    #[test]
    #[ignore = "needs a zipped image: TEXEL_ZIP and TEXEL_ZIP_IMAGE"]
    fn real_zip() {
        let (Ok(zip), Ok(image)) = (std::env::var("TEXEL_ZIP"), std::env::var("TEXEL_ZIP_IMAGE")) else {
            panic!("set TEXEL_ZIP and TEXEL_ZIP_IMAGE");
        };
        let dir = std::env::temp_dir().join(format!("texel-real-zip-{}", std::process::id()));
        let started = std::time::Instant::now();
        let listing = list(Path::new(&zip), &dir).unwrap();
        println!("listed in {:.2} s", started.elapsed().as_secs_f64());
        let started = std::time::Instant::now();
        assert!(ensure_index(Path::new(&zip), &listing.images[0].1).unwrap());
        assert!(!ensure_index(Path::new(&zip), &listing.images[0].1).unwrap());
        println!("indexed in {:.1} s", started.elapsed().as_secs_f64());
        let (name, entry) = &listing.images[0];
        let index_size = entry
            .index
            .as_ref()
            .and_then(|p| p.metadata().ok())
            .map_or(0, |m| m.len());
        println!("{name}: {} MB, index {} KB", entry.size >> 20, index_size >> 10);
        let mut original = File::open(&image).unwrap();
        let mut h = ZipHandle::open(Path::new(&zip), true).unwrap();
        // Random 64 KiB reads, then a sequential stretch.
        let mut x = 0x9E37_79B9u64;
        let mut reads = Vec::new();
        for _ in 0..200 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            reads.push((x % (entry.size - 65536)) & !2047);
        }
        let start = reads[0];
        reads.extend((0..400).map(|k| start + k * 65536).filter(|&o| o + 65536 <= entry.size));
        let (mut got, mut want) = (vec![0u8; 65536], vec![0u8; 65536]);
        let mut times = Vec::new();
        for (k, &offset) in reads.iter().enumerate() {
            let t = std::time::Instant::now();
            h.read(entry, offset, &mut got).unwrap();
            times.push((k < 200, t.elapsed().as_secs_f64() * 1000.0));
            original.seek(SeekFrom::Start(offset)).unwrap();
            original.read_exact(&mut want).unwrap();
            assert!(got == want, "differs at {offset}");
        }
        let avg = |random: bool| {
            let t: Vec<f64> = times.iter().filter(|(r, _)| *r == random).map(|(_, t)| *t).collect();
            (
                t.iter().sum::<f64>() / t.len() as f64,
                t.iter().copied().fold(0.0, f64::max),
            )
        };
        let (ra, rm) = avg(true);
        let (sa, sm) = avg(false);
        println!(
            "random 64 KiB reads: {ra:.2} ms on average, {rm:.1} at most; sequential: {sa:.3} ms, {sm:.1} at most"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
