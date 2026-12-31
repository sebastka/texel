//! Background SHA-1 hashing of game files, to verify them against Redump.
//! Hashes are kept (in the database) by path, size and modification time.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use texel_library::verify::sha1;

use crate::library::GameFile;
use crate::state::AppState;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HashEntry {
    pub size: u64,
    pub mtime: u64,
    pub sha1: String,
}

/// Relative path → hash.
#[derive(Default, Serialize, Deserialize)]
pub struct HashCache {
    pub files: HashMap<String, HashEntry>,
}

impl HashCache {
    pub fn get(&self, rel: &str, size: u64, mtime: u64) -> Option<&str> {
        self.files
            .get(rel)
            .filter(|e| e.size == size && e.mtime == mtime)
            .map(|e| e.sha1.as_str())
    }
}

/// Hashes every file that has no up-to-date hash, one at a time.
pub async fn run(state: &AppState) {
    let todo: Vec<GameFile> = {
        let lib = state.library.read().await;
        let cache = state.hashes.read().await;
        lib.games
            .iter()
            // (Cartridges are told by their CRC-32.)
            .filter(|g| !g.converted() && !g.console.is_cartridge())
            .flat_map(|g| g.files.iter())
            .filter(|f| cache.get(&f.rel, f.size, f.mtime).is_none())
            .cloned()
            .collect()
    };
    if todo.is_empty() {
        return;
    }
    tracing::info!(files = todo.len(), "hashing game files for verification");
    for file in todo {
        let (rel, path, size, mtime) = (file.rel.clone(), file.path.clone(), file.size, file.mtime);
        match tokio::task::spawn_blocking(move || sha1(&file, |_| true)).await {
            Ok(Ok(sha1)) => {
                let entry = HashEntry { size, mtime, sha1 };
                // Saved after each file: hashing a library takes a while.
                if let Err(e) = state.db.put_hash(&rel, &entry).await {
                    tracing::warn!(error = %e, "saving a hash failed");
                }
                state.hashes.write().await.files.insert(rel, entry);
            }
            Ok(Err(e)) => tracing::warn!(file = %path.display(), error = format!("{e:#}"), "hashing failed"),
            Err(e) => tracing::warn!(error = %e, "hashing task failed"),
        }
    }
    tracing::info!("hashing done");
}
