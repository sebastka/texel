//! Artwork (libretro-thumbnails), cached on disk.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use crate::dat::AllDats;
use crate::platform::Platform;
use crate::{Catalog, cache_key, write_atomic};

/// libretro-thumbnails, for a console; and the cache directory of its images
/// (PlayStation images keep the one they had before other consoles).
fn thumbnails(console: Platform) -> (&'static str, &'static str) {
    match console {
        Platform::Ps1 => (
            "https://raw.githubusercontent.com/libretro-thumbnails/Sony_-_PlayStation/master",
            "",
        ),
        Platform::Ps2 => (
            "https://raw.githubusercontent.com/libretro-thumbnails/Sony_-_PlayStation_2/master",
            "ps2",
        ),
        Platform::Psp => (
            "https://raw.githubusercontent.com/libretro-thumbnails/Sony_-_PlayStation_Portable/master",
            "psp",
        ),
        Platform::Nes => (
            "https://raw.githubusercontent.com/libretro-thumbnails/Nintendo_-_Nintendo_Entertainment_System/master",
            "nes",
        ),
        Platform::Gb => (
            "https://raw.githubusercontent.com/libretro-thumbnails/Nintendo_-_Game_Boy/master",
            "gb",
        ),
        Platform::Gbc => (
            "https://raw.githubusercontent.com/libretro-thumbnails/Nintendo_-_Game_Boy_Color/master",
            "gbc",
        ),
        Platform::Gba => (
            "https://raw.githubusercontent.com/libretro-thumbnails/Nintendo_-_Game_Boy_Advance/master",
            "gba",
        ),
        Platform::Snes => (
            "https://raw.githubusercontent.com/libretro-thumbnails/Nintendo_-_Super_Nintendo_Entertainment_System/master",
            "snes",
        ),
        Platform::N64 => (
            "https://raw.githubusercontent.com/libretro-thumbnails/Nintendo_-_Nintendo_64/master",
            "n64",
        ),
        Platform::Sg1000 => (
            "https://raw.githubusercontent.com/libretro-thumbnails/Sega_-_SG-1000/master",
            "sg1000",
        ),
        Platform::MasterSystem => (
            "https://raw.githubusercontent.com/libretro-thumbnails/Sega_-_Master_System_-_Mark_III/master",
            "mastersystem",
        ),
        Platform::MegaDrive => (
            "https://raw.githubusercontent.com/libretro-thumbnails/Sega_-_Mega_Drive_-_Genesis/master",
            "megadrive",
        ),
        Platform::GameCube => (
            "https://raw.githubusercontent.com/libretro-thumbnails/Nintendo_-_GameCube/master",
            "gamecube",
        ),
        Platform::Saturn => (
            "https://raw.githubusercontent.com/libretro-thumbnails/Sega_-_Saturn/master",
            "saturn",
        ),
        Platform::Dreamcast => (
            "https://raw.githubusercontent.com/libretro-thumbnails/Sega_-_Dreamcast/master",
            "dreamcast",
        ),
    }
}
/// Retry missing artwork after this long.
const NEGATIVE_TTL: Duration = Duration::from_secs(7 * 86_400);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    Boxart,
    Title,
    Snap,
}

impl ImageKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "boxart" => Some(Self::Boxart),
            "title" => Some(Self::Title),
            "snap" => Some(Self::Snap),
            _ => None,
        }
    }

    fn dir(self) -> &'static str {
        match self {
            Self::Boxart => "Named_Boxarts",
            Self::Title => "Named_Titles",
            Self::Snap => "Named_Snaps",
        }
    }
}

/// Whether a file was written less than `ttl` ago.
pub fn fresh(path: &std::path::Path, ttl: Duration) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age < ttl)
}

/// What a "missing" marker holds: the version of the artwork lookup that
/// wrote it. A lookup that tries more names gets a new one, and the markers
/// of older ones lapse (an empty marker is from before the other cases; 2,
/// before other punctuation).
const MISSING: &[u8] = b"3\n";

/// Whether a "missing" marker still holds: fresh, written by this version
/// of the lookup (`MISSING`), and after the DATs last changed
/// (`dats_changed`, written then). New DATs can rename a game, and free
/// names it used to have that libretro-thumbnails still files its images
/// under (`older_names`, which skips names another game has): its artwork
/// is looked for again.
fn still_missing(marker: &std::path::Path, dats_changed: &std::path::Path, ttl: Duration) -> bool {
    let modified = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    fresh(marker, ttl)
        && std::fs::read(marker).is_ok_and(|v| v == MISSING)
        && match (modified(marker), modified(dats_changed)) {
            (Some(marker), Some(dats)) => marker >= dats,
            _ => true,
        }
}

/// libretro-thumbnails names files after the DAT name, with these
/// characters replaced by underscores.
fn thumbnail_name(name: &str) -> String {
    name.chars()
        .map(|c| if "&*/:`<>?\\|\"".contains(c) { '_' } else { c })
        .collect()
}

pub fn encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The cached artwork of a game (by Redump name), downloading it if needed.
/// `pinned`: the libretro-thumbnails name the game's YAML file gives
/// (`thumbnails:`), used instead of any name derived from the Redump one.
pub async fn image(
    catalog: &Catalog,
    dats: &AllDats,
    console: impl Into<Platform>,
    name: &str,
    pinned: Option<&str>,
    kind: ImageKind,
) -> Option<PathBuf> {
    let console = console.into();
    let (thumbnails, sub) = thumbnails(console);
    let dir = catalog.cache.join("images").join(sub).join(kind.dir());
    let key = match pinned {
        Some(p) => cache_key(&format!("{name}\n{p}")),
        None => cache_key(name),
    };
    let path = dir.join(format!("{key}.png"));
    if path.exists() {
        return Some(path);
    }
    let missing = dir.join(format!("{key}.missing"));
    let dats_changed = catalog.dat_dir().join("versions.json");
    if !catalog.online || still_missing(&missing, &dats_changed, NEGATIVE_TTL) {
        return None;
    }
    // The YAML file's name; or the DAT name, then names libretro-thumbnails
    // may still use for this disc, from before Redump renamed it: only those
    // no other game has.
    let names: Vec<String> = match pinned {
        Some(p) => vec![thumbnail_name(p)],
        None => std::iter::once(name.to_owned())
            .chain(
                older_names(name)
                    .into_iter()
                    .filter(|n| dats.get(console).game(n).is_none()),
            )
            .map(|n| thumbnail_name(&n))
            .collect(),
    };
    for candidate in &names {
        match fetch_thumbnail(catalog, thumbnails, kind, candidate).await {
            Ok(Some(bytes)) => {
                write_atomic(&path, &bytes).await.ok()?;
                return Some(path);
            }
            Ok(None) => {}
            Err(()) => return None,
        }
    }
    // The same names, in another case or punctuation: libretro-thumbnails
    // keeps some older ones ("WipEout 3 - Special Edition", Redump's "Wipeout
    // 3"; "Mission Pack 1", Redump's "Mission Pack #1"). Only a name that
    // matches one file, or one in another case only.
    if let Some(index) = thumbnail_index(catalog, console, kind).await {
        for candidate in &names {
            let Some(actual) = index
                .get(&loose_name(candidate))
                .and_then(|files| match files.as_slice() {
                    [one] => Some(one),
                    many => many.iter().find(|f| f.to_lowercase() == candidate.to_lowercase()),
                })
            else {
                continue;
            };
            if actual == candidate {
                continue;
            }
            match fetch_thumbnail(catalog, thumbnails, kind, actual).await {
                Ok(Some(bytes)) => {
                    write_atomic(&path, &bytes).await.ok()?;
                    return Some(path);
                }
                Ok(None) => {}
                Err(()) => return None,
            }
        }
    }
    let _ = write_atomic(&missing, MISSING).await;
    None
}

/// One image of libretro-thumbnails, by file name (without `.png`):
/// `Ok(None)` when there is none, `Err` when it cannot be told (logged).
async fn fetch_thumbnail(
    catalog: &Catalog,
    thumbnails: &str,
    kind: ImageKind,
    file: &str,
) -> Result<Option<Vec<u8>>, ()> {
    let mut url = format!("{thumbnails}/{}/{}.png", kind.dir(), encode_path_segment(file));
    let result = async {
        // libretro-thumbnails stores some images as git symbolic links,
        // which GitHub serves as their target's name: follow one.
        for _ in 0..2 {
            let resp = catalog.http.get(&url).send().await?;
            if resp.status() == reqwest::StatusCode::NOT_FOUND {
                return anyhow::Ok(None);
            }
            let bytes = resp.error_for_status()?.bytes().await?;
            if bytes.starts_with(b"\x89PNG") {
                return Ok(Some(bytes.to_vec()));
            }
            match std::str::from_utf8(&bytes).map(str::trim) {
                Ok(target) if target.len() < 512 && target.ends_with(".png") && !target.contains(['/', '\\']) => {
                    url = format!("{thumbnails}/{}/{}", kind.dir(), encode_path_segment(target));
                }
                // Not an image: remembered as missing, not fetched again and again.
                _ => return Ok(None),
            }
        }
        Ok(None)
    }
    .await;
    result.map_err(|e| tracing::warn!(url, error = %e, "artwork download failed"))
}

/// A name as `loose_name` compares it: letters and digits, in lower case,
/// in words.
fn loose_name(name: &str) -> String {
    name.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The file names (without `.png`) of a kind of libretro-thumbnails image,
/// by `loose_name`: loose name → actual names. Listed with GitHub's API (two
/// requests: the repository's top directory, then this one), cached a week
/// in the state directory.
async fn thumbnail_index(
    catalog: &Catalog,
    console: Platform,
    kind: ImageKind,
) -> Option<std::collections::HashMap<String, Vec<String>>> {
    let (thumbnails, sub) = thumbnails(console);
    let repo = thumbnails
        .strip_prefix("https://raw.githubusercontent.com/")?
        .strip_suffix("/master")?;
    let path = catalog
        .cache
        .join("images")
        .join(sub)
        .join(format!("{}.names.json", kind.dir()));
    if catalog.online && !fresh(&path, NEGATIVE_TTL) {
        match list_thumbnails(catalog, repo, kind.dir()).await {
            Ok(names) => {
                let _ = write_atomic(&path, &serde_json::to_vec(&names).unwrap_or_default()).await;
            }
            // An older list, if any, is still used.
            Err(e) => tracing::warn!(repo, dir = kind.dir(), error = %e, "listing libretro-thumbnails failed"),
        }
    }
    let names: Vec<String> = serde_json::from_slice(&tokio::fs::read(&path).await.ok()?).ok()?;
    let mut index: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    for n in names {
        index.entry(loose_name(&n)).or_default().push(n);
    }
    Some(index)
}

async fn list_thumbnails(catalog: &Catalog, repo: &str, dir: &str) -> anyhow::Result<Vec<String>> {
    use anyhow::Context as _;
    let tree = |sha: String| {
        let url = format!("https://api.github.com/repos/{repo}/git/trees/{sha}");
        async move {
            let value: serde_json::Value = catalog
                .http
                .get(&url)
                .header(reqwest::header::ACCEPT, "application/vnd.github+json")
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            anyhow::ensure!(
                !value["truncated"].as_bool().unwrap_or(false),
                "{url}: listing truncated"
            );
            anyhow::Ok(value)
        }
    };
    let root = tree("master".to_owned()).await?;
    let sha = root["tree"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|e| e["path"] == dir && e["type"] == "tree")
        .and_then(|e| e["sha"].as_str())
        .with_context(|| format!("no {dir} directory"))?
        .to_owned();
    let listing = tree(sha).await?;
    Ok(listing["tree"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e["path"].as_str()?.strip_suffix(".png").map(str::to_owned))
        .collect())
}

/// Names a disc may have had in older Redump DATs, which libretro-thumbnails
/// still files some images under: without its language tag ("World Cup 98
/// (USA) (En,Fr,De,Es,Nl,Sv,Da)" → "World Cup 98 (USA)"), with only its first
/// region ("Destruction Derby 2 (USA, Canada)" → "Destruction Derby 2
/// (USA)"), and both. The caller keeps those no other game is named.
fn older_names(name: &str) -> Vec<String> {
    let is_languages = |group: &str| {
        group.split(',').all(|l| {
            let b = l.as_bytes();
            (b.len() == 2 || (b.len() == 7 && b[2] == b'-')) && b[0].is_ascii_uppercase() && b[1].is_ascii_lowercase()
        })
    };
    let parts: Vec<&str> = name.split(" (").collect();
    let variant = |no_languages: bool, first_region: bool| {
        let mut out = parts[0].to_owned();
        for (i, part) in parts.iter().enumerate().skip(1) {
            let group = part.strip_suffix(')');
            if no_languages && group.is_some_and(is_languages) {
                continue;
            }
            out.push_str(" (");
            // Redump's first group is the region list.
            match group
                .and_then(|g| g.split_once(", "))
                .filter(|_| first_region && i == 1)
            {
                Some((first, _)) => {
                    out.push_str(first);
                    out.push(')');
                }
                None => out.push_str(part),
            }
        }
        out
    };
    let mut names: Vec<String> = Vec::new();
    for v in [variant(true, false), variant(false, true), variant(true, true)] {
        if v != name && !names.contains(&v) {
            names.push(v);
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loose_names() {
        use super::loose_name;
        assert_eq!(
            loose_name("Grand Theft Auto - Mission Pack #1 - London 1969 (Europe) (En,Fr,De,It) (Rev 1)"),
            loose_name("Grand Theft Auto - Mission Pack 1 - London 1969 (Europe) (En,Fr,De,It) (Rev 1)")
        );
        assert_eq!(loose_name("WipEout 3 (USA)"), "wipeout 3 usa");
        assert_ne!(loose_name("Wipeout 3 (USA)"), loose_name("Wipeout 3 (USA) (Demo)"));
    }

    #[test]
    fn missing_markers_lapse_with_new_dats() {
        use std::time::{Duration, SystemTime};
        let dir = std::env::temp_dir().join(format!("texel-missing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (marker, dats) = (dir.join("x.missing"), dir.join("versions.json"));
        let at = |path: &std::path::Path, ago: u64| {
            std::fs::write(path, super::MISSING).unwrap();
            let f = std::fs::File::options().write(true).open(path).unwrap();
            f.set_modified(SystemTime::now() - Duration::from_secs(ago)).unwrap();
        };
        let week = Duration::from_secs(7 * 86_400);
        // Two days old, the DATs older: holds.
        at(&marker, 2 * 86_400);
        at(&dats, 3 * 86_400);
        assert!(super::still_missing(&marker, &dats, week));
        // The DATs changed since: looked for again.
        at(&dats, 3600);
        assert!(!super::still_missing(&marker, &dats, week));
        // No DATs' date: as before, by age only.
        std::fs::remove_file(&dats).unwrap();
        assert!(super::still_missing(&marker, &dats, week));
        at(&marker, 8 * 86_400);
        assert!(!super::still_missing(&marker, &dats, week));
        // Written by an older lookup: looked for again.
        at(&marker, 3600);
        assert!(super::still_missing(&marker, &dats, week));
        std::fs::write(&marker, b"").unwrap();
        assert!(!super::still_missing(&marker, &dats, week));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names_and_paths() {
        assert_eq!(thumbnail_name("Tom & Jerry: The Movie?"), "Tom _ Jerry_ The Movie_");
        assert_eq!(
            older_names("World Cup 98 (USA) (En,Fr,De,Es,Nl,Sv,Da)"),
            ["World Cup 98 (USA)"]
        );
        assert_eq!(
            older_names("Destruction Derby 2 (USA, Canada)"),
            ["Destruction Derby 2 (USA)"]
        );
        assert_eq!(
            older_names("Spyro the Dragon (Europe, Australia) (En,Fr,De,Es,It)"),
            [
                "Spyro the Dragon (Europe, Australia)",
                "Spyro the Dragon (Europe) (En,Fr,De,Es,It)",
                "Spyro the Dragon (Europe)"
            ]
        );
        assert!(older_names("Driver 2 (USA) (Disc 1) (Rev 1)").is_empty());
        assert_eq!(
            older_names("Some Game (Europe) (En,Fr) (Rev 1)"),
            ["Some Game (Europe) (Rev 1)"]
        );
        assert_eq!(
            encode_path_segment("Rayman (Europe) (En,Fr,De)"),
            "Rayman%20%28Europe%29%20%28En%2CFr%2CDe%29"
        );
    }
}
