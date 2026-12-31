//! Checks games' images against Redump: their SHA-1s, track by track.

use std::io::Read;

use serde::{Deserialize, Serialize};
use sha1::Digest;

use crate::dat::Dats;
use crate::images::Cache;
use crate::scan::{Game, GameFile, read_file};

/// An image file checked against Redump.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileCheck {
    pub name: String,
    pub size: u64,
    /// Changes with the file (see `GameFile::version`).
    pub version: String,
    /// `None` until hashed.
    pub sha1: Option<String>,
    /// The Redump track at the same position.
    pub redump_name: Option<String>,
    pub redump_sha1: Option<String>,
    /// A cartridge's CRC-32: what No-Intro's list is compared by.
    #[serde(default)]
    pub crc: Option<String>,
    /// `None` when unknown (not hashed yet, or no Redump entry).
    pub matches: Option<bool>,
}

/// Each image file of a game, checked against the matching Redump track (by
/// position: CUE sheets list tracks in Redump's order). `hash_of`: its
/// files' SHA-1s, those known.
pub fn file_checks(
    dats: &Dats,
    game: &Game,
    redump_name: Option<&str>,
    hash_of: impl Fn(&GameFile) -> Option<String>,
) -> Vec<FileCheck> {
    if let Some((crc, size)) = game.rom() {
        let known = dats.by_crc(crc, size).map(|(_, rom)| rom);
        return game
            .files
            .iter()
            .map(|f| FileCheck {
                name: f.name.clone(),
                size: f.size,
                version: f.version(),
                sha1: None,
                redump_name: known.map(|r| r.name.clone()),
                redump_sha1: known.map(|r| r.sha1.clone()),
                crc: Some(format!("{crc:08x}")),
                matches: known.is_some().then_some(true),
            })
            .collect();
    }
    let bins: Vec<_> = redump_name
        .and_then(|n| dats.game(n))
        .map(|g| g.bins().collect())
        .unwrap_or_default();
    game.files
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let sha1 = hash_of(f);
            let expected = bins.get(i);
            FileCheck {
                name: f.name.clone(),
                size: f.size,
                version: f.version(),
                matches: match (&sha1, expected) {
                    (Some(h), Some(e)) => Some(*h == e.sha1 && f.size == e.size),
                    (None, Some(e)) if f.size != e.size => Some(false),
                    (Some(_), None) if !dats.games.is_empty() => Some(false),
                    _ => None,
                },
                sha1,
                crc: None,
                redump_name: expected.map(|e| e.name.clone()),
                redump_sha1: expected.map(|e| e.sha1.clone()),
            }
        })
        .collect()
}

/// A file's SHA-1, read once: what it read is not kept in the page cache.
/// `read` is told how much was, as it goes; false stops. Blocking.
pub fn sha1(f: &GameFile, mut read: impl FnMut(u64) -> bool) -> anyhow::Result<String> {
    let hash = hash_file(f, &mut read);
    crate::pagecache::drop_path(&f.path);
    hash
}

fn hash_file(f: &GameFile, read: &mut dyn FnMut(u64) -> bool) -> anyhow::Result<String> {
    let mut hasher = sha1::Sha1::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut unpaged = 0u64;
    if f.virt.is_none() {
        let mut file = std::fs::File::open(&f.path)?;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            anyhow::ensure!(read(n as u64), "stopped");
            unpaged += n as u64;
            if unpaged >= crate::pagecache::STEP {
                crate::pagecache::drop(&file);
                unpaged = 0;
            }
        }
    } else {
        // Tracks inside CHD/PBP containers: hash the decompressed data.
        let mut cache = Cache::default();
        let mut offset = 0;
        while offset < f.size {
            let n = (f.size - offset).min(buf.len() as u64) as usize;
            read_file(&mut cache, f, offset, &mut buf[..n])?;
            hasher.update(&buf[..n]);
            anyhow::ensure!(read(n as u64), "stopped");
            offset += n as u64;
            unpaged += n as u64;
            if unpaged >= crate::pagecache::STEP {
                crate::pagecache::drop_path(&f.path);
                unpaged = 0;
            }
        }
    }
    Ok(hex::encode(hasher.finalize()))
}
