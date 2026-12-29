//! Discs for the drive: the library's games, read from their files, or any
//! other source of the same files (`open`).

use std::collections::{HashMap, VecDeque};

use texel_disc::{FileReader, Layout, ReadError, Subchannel, parse_cue};
use texel_library::images::Cache;
use texel_library::scan::{Game, GameFile, read_file};

use crate::Disc;

/// The disc made of `files` (names and sizes), laid out by `cue` (or a
/// single image without one). `reader`'s file numbers are positions in
/// `files`; `sbi`: the subchannel data of a protected disc.
pub fn open(
    cue: Option<&str>,
    files: &[(String, u64)],
    reader: impl FileReader + Send + 'static,
    sbi: Option<&[u8]>,
) -> anyhow::Result<Disc> {
    let size = |name: &str| files.iter().find(|(n, _)| n == name).map(|(_, s)| *s);
    let layout = match cue {
        Some(text) => parse_cue(text, size)?,
        None => files
            .first()
            .and_then(|(name, size)| Layout::single_file(name, *size))
            .ok_or_else(|| anyhow::anyhow!("not a disc image"))?,
    };
    let index = layout
        .files
        .iter()
        .map(|f| files.iter().position(|(n, _)| n == f).unwrap_or(0))
        .collect();
    let reader = Kept {
        reader,
        index,
        sizes: files.iter().map(|(_, s)| *s).collect(),
        chunks: HashMap::new(),
        order: VecDeque::new(),
    };
    let mut disc = Disc::new(layout, Box::new(reader));
    if let Some(sbi) = sbi {
        disc = disc.with_subchannel(Subchannel::parse_sbi(sbi)?);
    }
    Ok(disc)
}

/// A game of the library.
pub fn from_library(game: &Game, sbi: Option<&[u8]>) -> anyhow::Result<Disc> {
    if let Some(why) = &game.error {
        anyhow::bail!("{why}");
    }
    let files: Vec<(String, u64)> = game.files.iter().map(|f| (f.name.clone(), f.size)).collect();
    let reader = Files {
        files: game.files.clone(),
        cache: Cache::default(),
    };
    open(game.cue.as_deref(), &files, reader, sbi)
}

struct Files {
    files: Vec<GameFile>,
    cache: Cache,
}

impl FileReader for Files {
    fn read_at(&mut self, file: usize, offset: u64, buf: &mut [u8]) -> Result<(), ReadError> {
        let f = self
            .files
            .get(file)
            .ok_or_else(|| ReadError::Io(format!("no file {file}")))?;
        read_file(&mut self.cache, f, offset, buf).map_err(|e| ReadError::Io(format!("{e:#}")))
    }
}

/// Bytes read at once: 112 raw sectors.
pub const CHUNK: u64 = 2352 * 112;
/// Chunks kept (about 32 MiB).
const CHUNKS: usize = 128;

/// A reader whose last chunks are kept.
struct Kept<R> {
    reader: R,
    /// The layout's files, in the reader's numbers.
    index: Vec<usize>,
    sizes: Vec<u64>,
    chunks: HashMap<(usize, u64), Vec<u8>>,
    order: VecDeque<(usize, u64)>,
}

impl<R: FileReader> FileReader for Kept<R> {
    fn read_at(&mut self, file: usize, offset: u64, buf: &mut [u8]) -> Result<(), ReadError> {
        let file = *self
            .index
            .get(file)
            .ok_or_else(|| ReadError::Io(format!("no file {file}")))?;
        let size = self.sizes.get(file).copied().unwrap_or(0);
        let mut done = 0;
        while done < buf.len() {
            let at = offset + done as u64;
            let key = (file, at / CHUNK);
            if !self.chunks.contains_key(&key) {
                let from = key.1 * CHUNK;
                let mut chunk = vec![0; CHUNK.min(size.saturating_sub(from)) as usize];
                self.reader.read_at(file, from, &mut chunk)?;
                if self.order.len() >= CHUNKS
                    && let Some(old) = self.order.pop_front()
                {
                    self.chunks.remove(&old);
                }
                self.order.push_back(key);
                self.chunks.insert(key, chunk);
            }
            let chunk = &self.chunks[&key];
            let start = (at % CHUNK) as usize;
            let n = (buf.len() - done).min(chunk.len().saturating_sub(start));
            if n == 0 {
                return Err(ReadError::Io("read past the end of the file".into()));
            }
            buf[done..done + n].copy_from_slice(&chunk[start..start + n]);
            done += n;
        }
        Ok(())
    }

    fn jumped(&mut self, from_start: bool) {
        self.reader.jumped(from_start);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Counted(Vec<u8>, usize);

    impl FileReader for Counted {
        fn read_at(&mut self, _: usize, offset: u64, buf: &mut [u8]) -> Result<(), ReadError> {
            self.1 += 1;
            let at = offset as usize;
            buf.copy_from_slice(&self.0[at..at + buf.len()]);
            Ok(())
        }
    }

    #[test]
    fn chunks_are_read_once_and_whole_reads_cross_them() {
        let data: Vec<u8> = (0..2 * CHUNK as usize + 100).map(|i| ((i * 7) >> 3) as u8).collect();
        let mut kept = Kept {
            sizes: vec![data.len() as u64],
            reader: Counted(data.clone(), 0),
            index: vec![0],
            chunks: HashMap::new(),
            order: VecDeque::new(),
        };
        let mut buf = vec![0; 5000];
        let at = CHUNK as usize - 1000;
        for _ in 0..3 {
            kept.read_at(0, at as u64, &mut buf).unwrap();
            assert_eq!(buf, data[at..at + 5000]);
        }
        assert_eq!(kept.reader.1, 2);
        // The last chunk is short; past it, an error.
        let mut end = [0; 60];
        kept.read_at(0, 2 * CHUNK + 40, &mut end).unwrap();
        assert_eq!(end[..], data[2 * CHUNK as usize + 40..]);
        assert!(kept.read_at(0, 2 * CHUNK + 41, &mut end).is_err());
        assert!(kept.read_at(1, 0, &mut end).is_err());
    }
}
