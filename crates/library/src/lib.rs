//! The library a server or an application shows: finds BIOSes and games in
//! directories (`scan`), names them after Redump's DATs (`dat`, `names`),
//! reads their images (`images`), and finds their artwork (`artwork`),
//! their details (`details`) and their codes (`codes`); checks their images
//! against Redump's (`verify`).

pub mod artwork;
pub mod cartridge;
pub mod codes;
pub mod dat;
pub mod details;
mod headers;
pub mod images;
mod infobox;
mod known_bios;
pub mod names;
pub mod openbios;
pub mod overrides;
pub mod pagecache;
pub mod platform;
pub mod preview;
pub mod scan;
pub mod seen;
pub mod small;
pub mod verify;
pub mod words;
pub mod zipimage;

use std::path::{Path, PathBuf};

use sha2::Digest;

/// What the lookups on the internet need: a client, where they keep what
/// they found, and whether they may look at all.
#[derive(Clone)]
pub struct Catalog {
    pub http: reqwest::Client,
    /// The cache's directory.
    pub cache: PathBuf,
    /// Artwork and the like may be downloaded.
    pub online: bool,
}

impl Catalog {
    /// Where the DATs are kept.
    pub fn dat_dir(&self) -> PathBuf {
        self.cache.join("dats")
    }
}

/// Writes a file whole, or not at all.
pub async fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let tmp = path.with_extension("tmp");
    tokio::fs::write(&tmp, data).await?;
    tokio::fs::rename(&tmp, path).await
}

/// A stable file name for a cache key.
pub fn cache_key(s: &str) -> String {
    hex::encode(&sha2::Sha256::digest(s.as_bytes())[..16])
}
