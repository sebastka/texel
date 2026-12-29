//! Compressed disc images: CHD (MAME; CDs and DVDs), PBP (PS1 games
//! converted for the PSP), and images in zips (`zipimage`), read by
//! `texel_images`. The server presents their tracks as plain BIN files (a
//! DVD as one ISO file) with a CUE sheet, so the browser handles every
//! format the same way.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};

use anyhow::bail;
use serde::{Deserialize, Serialize};
pub use texel_images::Refused;
#[cfg(test)]
pub use texel_images::STORE_PBP;
use texel_images::chd::ChdReader;
pub use texel_images::chd::ChdTrack;
pub use texel_images::pbp::PbpDisc;
use texel_images::pbp::PbpReader;

/// A track (CHD), disc (PBP) or zipped image presented as a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Virtual {
    Chd(ChdTrack),
    Pbp(PbpDisc),
    Zip(crate::zipimage::ZipEntry),
}

impl Virtual {
    pub fn size(&self) -> u64 {
        match self {
            Self::Chd(t) => u64::from(t.frames) * u64::from(t.data_size),
            Self::Pbp(d) => u64::from(d.sectors) * 2352,
            Self::Zip(e) => e.size,
        }
    }
}

/// An image container, opened: its virtual files and its CUE sheet.
#[derive(Serialize, Deserialize)]
pub struct Opened {
    pub files: Vec<(String, Virtual)>,
    pub cue: String,
}

fn map<T>(o: texel_images::Opened<T>, f: impl Fn(T) -> Virtual) -> Opened {
    Opened {
        files: o.files.into_iter().map(|(n, t)| (n, f(t))).collect(),
        cue: o.cue,
    }
}

pub fn open_chd(path: &Path) -> anyhow::Result<Opened> {
    Ok(map(texel_images::chd::open(File::open(path)?)?, Virtual::Chd))
}

pub fn open_pbp(path: &Path) -> anyhow::Result<Vec<Opened>> {
    Ok(texel_images::pbp::open(File::open(path)?)?
        .into_iter()
        .map(|o| map(o, Virtual::Pbp))
        .collect())
}

// --- Reading ----------------------------------------------------------------

enum Handle {
    Chd(Box<ChdReader<File>>),
    Pbp(PbpReader<File>),
    Zip(crate::zipimage::ZipHandle),
}

/// Open containers, reused across reads (opening a CHD reads its whole map;
/// a zip's decompressor goes on from one read to the next).
#[derive(Default)]
pub struct Cache {
    open: HashMap<PathBuf, Handle>,
    /// Zipped images without a seek index are read from their stream's
    /// start, not indexed first: the library scan's few reads near a disc's
    /// start (see `zipimage`).
    pub no_indexing: bool,
}

impl Cache {
    /// For the library scan: see `no_indexing`.
    pub fn scanning() -> Self {
        Self {
            no_indexing: true,
            ..Self::default()
        }
    }
}

/// Containers kept open.
const MAX_OPEN: usize = 8;

impl Cache {
    pub fn read(&mut self, path: &Path, v: &Virtual, offset: u64, buf: &mut [u8]) -> anyhow::Result<()> {
        if !self.open.contains_key(path) {
            if self.open.len() >= MAX_OPEN {
                self.open.clear();
            }
            let handle = match v {
                Virtual::Chd(_) => Handle::Chd(Box::new(ChdReader::new(File::open(path)?)?)),
                Virtual::Pbp(_) => Handle::Pbp(PbpReader::new(File::open(path)?)),
                Virtual::Zip(_) => Handle::Zip(crate::zipimage::ZipHandle::open(path, !self.no_indexing)?),
            };
            self.open.insert(path.to_owned(), handle);
        }
        match (self.open.get_mut(path), v) {
            (Some(Handle::Chd(h)), Virtual::Chd(t)) => h.read(t, offset, buf),
            (Some(Handle::Pbp(h)), Virtual::Pbp(d)) => h.read(d, offset, buf),
            (Some(Handle::Zip(h)), Virtual::Zip(e)) => h.read(e, offset, buf),
            _ => bail!("{} changed format", path.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A PBP through the server's cache (its format is tested in
    /// `texel_images::pbp`): one data track, deflated.
    #[test]
    fn pbp_through_the_cache() {
        let dir = std::env::temp_dir().join(format!("texel-pbp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("game.pbp");
        let sector = |n: u32| (0..2352).map(|i| (n as usize * 7 + i) as u8).collect::<Vec<u8>>();
        let sectors = 40u32;
        let psar = 0x28u32;
        let mut f = File::create(&path).unwrap();
        let mut header = vec![0u8; 0x28];
        header[..4].copy_from_slice(b"\0PBP");
        header[36..40].copy_from_slice(&psar.to_le_bytes());
        f.write_all(&header).unwrap();
        let mut img = vec![0u8; 0x10_0000];
        img[..12].copy_from_slice(b"PSISOIMG0000");
        let to_bcd = |v: u32| ((v / 10) << 4 | (v % 10)) as u8;
        let entry = |point: u8, lba: u32| {
            let a = lba + 150;
            [
                0x41,
                0,
                point,
                0,
                0,
                0,
                0,
                to_bcd(a / 4500),
                to_bcd(a / 75 % 60),
                to_bcd(a % 75),
            ]
        };
        for (i, e) in [entry(0xa0, 0), entry(0xa1, 0), entry(0xa2, sectors), entry(1, 0)]
            .iter()
            .enumerate()
        {
            img[0x800 + i * 10..0x800 + i * 10 + 10].copy_from_slice(e);
        }
        let mut data = Vec::new();
        for b in 0..sectors.div_ceil(16) {
            let raw: Vec<u8> = (b * 16..(b + 1) * 16).flat_map(sector).collect();
            let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(&raw).unwrap();
            let comp = z.finish().unwrap();
            let e = 0x4000 + b as usize * 32;
            img[e..e + 4].copy_from_slice(&(data.len() as u32).to_le_bytes());
            img[e + 4..e + 6].copy_from_slice(&(comp.len() as u16).to_le_bytes());
            data.extend(comp);
        }
        f.write_all(&img).unwrap();
        f.write_all(&data).unwrap();
        drop(f);
        let discs = open_pbp(&path).unwrap();
        let (_, v) = &discs[0].files[0];
        assert_eq!(v.size(), 40 * 2352);
        let mut cache = Cache::default();
        let mut buf = vec![0u8; 2352 * 3];
        cache.read(&path, v, 17 * 2352, &mut buf).unwrap();
        assert_eq!(&buf[..2352], &sector(17)[..]);
        assert_eq!(&buf[2352 * 2..], &sector(19)[..]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
