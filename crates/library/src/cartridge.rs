//! Cartridge games: one ROM each, a file or a zip of it, by the thousand.
//! No-Intro's catalogue knows them by their CRC-32, which a zip records:
//! none has to be read to be told. They are listed by title, with their
//! versions (regions, revisions) under it.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha1::Digest;

use crate::dat::AllDats;
use crate::details::Details;
use crate::images::Virtual;
use crate::names::{self, Identity};
use crate::platform::Platform;
use crate::scan::{Bios, Game, GameFile, Library, extension, make_game, mtime, rel_path, stamp};
use crate::seen::Seen;
use crate::zipimage::ZipEntry;

/// Files looked at together: over a network, most of the time is spent
/// waiting.
const AT_ONCE: usize = 16;
/// The largest cartridge is 64 MiB.
const LARGEST: u64 = 128 << 20;

/// What a file holds.
#[derive(Serialize, Deserialize)]
struct Rom {
    /// In a zip: the ROM's own name.
    name: String,
    size: u64,
    crc: u32,
    zipped: Option<ZipEntry>,
    /// Of a BIOS (`is_bios`), read whole.
    sha1: Option<String>,
}

/// Whether a file's name, as No-Intro gives it, is of what a console or a
/// cartridge has inside, not of a game: "[BIOS] Mega-CD (Europe)", "DSP1
/// (World) (Enhancement Chip)".
pub fn is_bios(name: &str) -> bool {
    name.starts_with("[BIOS]") || name.contains("(Enhancement Chip)")
}

fn read_rom(platform: Platform, path: &Path) -> anyhow::Result<Option<Rom>> {
    let zipped = extension(path) == "zip";
    let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned());
    let file_name = file_name.unwrap_or_default();
    let mut rom = if zipped {
        let mut entries = texel_images::zip::entries(File::open(path)?)?;
        // Its own kind of file first: a few have another next to it.
        let ext = |name: &str| extension(Path::new(name));
        let found = entries
            .iter()
            .position(|(n, _)| platform.is_image(&ext(n)))
            .or_else(|| entries.iter().position(|(n, _)| ext(n) == "bin"));
        let Some(k) = found else { return Ok(None) };
        let (name, entry) = entries.swap_remove(k);
        Rom {
            name,
            size: entry.size,
            crc: entry.crc,
            zipped: Some(ZipEntry { entry, index: None }),
            sha1: None,
        }
    } else {
        if path.metadata()?.len() > LARGEST {
            return Ok(None);
        }
        let data = std::fs::read(path)?;
        let mut crc = flate2::Crc::new();
        crc.update(&data);
        Rom {
            name: file_name,
            size: data.len() as u64,
            crc: crc.sum(),
            zipped: None,
            sha1: Some(hex::encode(sha1::Sha1::digest(&data))),
        }
    };
    if !is_bios(&rom.name) {
        rom.sha1 = None;
    } else if zipped && rom.size <= LARGEST {
        let data = texel_images::zip::read_entry(File::open(path)?, &rom.name)?;
        rom.sha1 = Some(hex::encode(sha1::Sha1::digest(&data)));
    }
    Ok(Some(rom))
}

/// The ROMs among `files`, in `dir`: the games, and the BIOSes and chips'
/// programs. Blocking.
pub(crate) fn roms_among(platform: Platform, dir: &Path, files: &[PathBuf], seen: &Seen) -> (Vec<Game>, Vec<Bios>) {
    let kind = format!("{}games", platform.prefix());
    let wanted: Vec<&PathBuf> = files
        .iter()
        .filter(|p| match extension(p).as_str() {
            "zip" => true,
            "bin" => p.file_name().is_some_and(|n| is_bios(&n.to_string_lossy())),
            ext => platform.is_image(ext),
        })
        .collect();
    let left = std::sync::Mutex::new(wanted.into_iter());
    let next = || left.lock().ok().and_then(|mut l| l.next());
    let look = || {
        let (mut games, mut bios) = (Vec::new(), Vec::new());
        while let Some(path) = next() {
            let Ok(meta) = path.metadata() else { continue };
            let key = format!("rom {}\n{}", platform.key(), path.display());
            let rom = match seen.or_find(&key, &stamp(&meta), || read_rom(platform, path)) {
                Ok(Some(rom)) => rom,
                Ok(None) => continue,
                Err(e) => {
                    tracing::warn!(file = %path.display(), error = format!("{e:#}"), "unreadable ROM, ignored");
                    continue;
                }
            };
            let rel = rel_path(&kind, dir, path);
            let entry = rom.zipped.as_ref().map(|_| rom.name.clone());
            if let Some(sha1) = rom.sha1 {
                // (Any console's directory may be another's too: only one's
                // cartridges have chips dumped apart.)
                if rom.name.contains("(Enhancement Chip)") && platform != Platform::Snes {
                    continue;
                }
                bios.push(bios_of(platform, path, &rel, entry, &rom.name, sha1));
                continue;
            }
            let file = GameFile {
                rel: entry.map_or_else(|| rel.clone(), |e| format!("{rel}#{e}")),
                name: rom.name,
                path: path.clone(),
                size: rom.size,
                mtime: mtime(&meta),
                virt: rom.zipped.map(Virtual::Zip),
            };
            games.push(Game {
                crc: Some(rom.crc),
                ..make_game(platform, rel, None, vec![file])
            });
        }
        (games, bios)
    };
    std::thread::scope(|s| {
        let workers: Vec<_> = (0..AT_ONCE).map(|_| s.spawn(look)).collect();
        let (mut games, mut bios) = (Vec::new(), Vec::new());
        for (g, b) in workers.into_iter().filter_map(|w| w.join().ok()) {
            games.extend(g);
            bios.extend(b);
        }
        (games, bios)
    })
}

fn bios_of(platform: Platform, path: &Path, rel: &str, entry: Option<String>, name: &str, sha1: String) -> Bios {
    let (_, tags) = names::split_name(stem(name));
    let version = tags
        .iter()
        .find(|t| t.starts_with("Rev ") || t.starts_with('v') && t[1..].starts_with(|c: char| c.is_ascii_digit()));
    let places: Vec<&str> = tags.first().map(|t| t.split(", ").collect()).unwrap_or_default();
    let has = |place: &str| places.contains(&place);
    let region = match (has("Japan"), has("USA"), has("Europe")) {
        _ if has("World") => "any",
        (true, true, true) => "any",
        (true, true, false) => "NTSC",
        (false, true, true) => "Overseas",
        (true, false, _) => "NTSC-J",
        (false, true, false) => "NTSC-U",
        (false, false, true) => "PAL",
        _ if has("Korea") || has("Asia") => "NTSC-Asia",
        _ => "unknown",
    };
    Bios {
        id: sha1[..16].to_owned(),
        console: platform,
        path: path.to_owned(),
        file: entry.as_ref().map_or_else(|| rel.to_owned(), |e| format!("{rel}#{e}")),
        entry,
        sha1,
        version: version.map(|v| v.strip_prefix('v').unwrap_or(v).to_owned()),
        date: None,
        region: region.into(),
        variant: None,
        commit: None,
    }
}

/// A file's name without its extension. (Not `rsplit_once` alone: in "Dr.
/// Mario (Europe)", what follows the dot is no extension.)
pub fn stem(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, ext)) if ext.len() <= 4 && ext.bytes().all(|b| b.is_ascii_alphanumeric()) => stem,
        _ => name,
    }
}

/// What a cartridge is: No-Intro's name for its content, else its file's.
pub(crate) fn identify(dats: &crate::dat::Dats, game: &Game) -> Identity {
    let known = game.rom().and_then(|(crc, size)| dats.by_crc(crc, size));
    let name = known.map(|(_, rom)| stem(&rom.name).to_owned());
    let own = game.files.first().map_or(game.rel.as_str(), |f| f.name.as_str());
    let full = name.as_deref().unwrap_or_else(|| stem(own));
    let (title, mut tags) = names::split_name(full);
    if full.contains("[b]") {
        tags.push("Bad dump".to_owned());
    }
    Identity {
        verified: (!dats.games.is_empty()).then_some(known.is_some()),
        title: title.trim_end_matches(" [b]").to_owned(),
        name,
        tags,
        disc: None,
        author: None,
    }
}

/// How a title is listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// What was sold, licensed or not.
    Release,
    /// Prototypes, betas, demos.
    Prototype,
    /// Made long after the console's time, or pirated.
    Homebrew,
}

impl Kind {
    pub fn of(tags: &[String]) -> Self {
        let any = |marks: &[&str]| {
            tags.iter().flat_map(|t| t.split(", ")).any(|t| {
                marks
                    .iter()
                    .any(|m| t.strip_prefix(m).is_some_and(|r| r.is_empty() || r.starts_with(' ')))
            })
        };
        if any(&["Aftermarket", "Pirate"]) {
            Self::Homebrew
        } else if any(&[
            "Proto",
            "Possible Proto",
            "Beta",
            "Demo",
            "Auto Demo",
            "Tech Demo",
            "Sample",
            "Taikenban Sample ROM",
            "Kiosk",
            "Debug",
            "Test Program",
        ]) {
            Self::Prototype
        } else {
            Self::Release
        }
    }
}

/// A title, and its versions in the library.
#[derive(Clone, Debug)]
pub struct Title {
    pub kind: Kind,
    /// Its versions' ids, the one shown for all first: known to No-Intro,
    /// without any mark of a later edition, from Europe or America.
    pub versions: Vec<String>,
    /// Every version's regions.
    pub regions: Vec<String>,
    pub details: Option<Details>,
}

/// A title's versions, as they are gathered.
type Versions<'a> = Vec<(&'a Game, Identity)>;

/// The library's cartridges, by title.
#[derive(Default)]
pub struct Titles {
    /// Another one when anything listed changed.
    pub version: String,
    by_platform: HashMap<Platform, Vec<Title>>,
}

impl Titles {
    pub fn of(&self, platform: Platform) -> &[Title] {
        self.by_platform.get(&platform).map_or(&[], Vec::as_slice)
    }

    /// The library's titles. Blocking (some milliseconds a thousand).
    pub fn new(lib: &Library, dats: &AllDats) -> Self {
        let mut groups: BTreeMap<(&str, Kind, String), Versions> = BTreeMap::new();
        for g in lib.games.iter().filter(|g| g.console.is_cartridge()) {
            let identity = identify(dats.get(g.console), g);
            let key = (g.console.key(), Kind::of(&identity.tags), identity.title.to_lowercase());
            groups.entry(key).or_default().push((g, identity));
        }
        let mut out = Self::default();
        for ((_, kind, _), mut versions) in groups {
            versions.sort_by_cached_key(|(g, i)| {
                let regions = i.tags.first().map_or("", String::as_str);
                let region = ["World", "Europe", "USA", "Japan"]
                    .iter()
                    .position(|r| regions.split(", ").any(|x| x == *r))
                    .unwrap_or(4);
                (i.verified != Some(true), i.tags.len(), region, g.rel.clone())
            });
            let Some(platform) = versions.first().map(|(g, _)| g.console) else {
                continue;
            };
            let mut regions: Vec<String> = Vec::new();
            for r in versions
                .iter()
                .filter_map(|(_, i)| i.tags.first())
                .flat_map(|t| t.split(", "))
            {
                if !regions.iter().any(|x| x == r) {
                    regions.push(r.to_owned());
                }
            }
            let facts = dats.get(platform);
            out.by_platform.entry(platform).or_default().push(Title {
                kind,
                regions,
                details: versions.iter().filter_map(|(g, _)| facts.facts(g.crc?)).fold(
                    None,
                    |all: Option<Details>, one| match all {
                        Some(all) => Some(all.or(one)),
                        None => Some(one),
                    },
                ),
                versions: versions.iter().map(|(g, _)| g.id.clone()).collect(),
            });
        }
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for p in Platform::ALL {
            format!("{:?}", out.of(p)).hash(&mut hasher);
        }
        out.version = format!("{:x}", hasher.finish());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tags(name: &str) -> Vec<String> {
        names::split_name(name).1
    }

    #[test]
    fn kinds() {
        for (name, kind) in [
            ("Dr. Mario (Europe)", Kind::Release),
            // Sold, without a licence.
            ("Double Dragon (USA, Europe) (Unl)", Kind::Release),
            ("X (USA) (Beta 2)", Kind::Prototype),
            ("X (World) (Demo) (Aftermarket) (Unl)", Kind::Homebrew),
            ("X (Asia) (En) (Pirate)", Kind::Homebrew),
            ("X (USA) (Betamax Edition)", Kind::Release),
        ] {
            assert_eq!(Kind::of(&tags(name)), kind, "{name}");
        }
    }

    #[test]
    fn stems() {
        assert_eq!(stem("Dr. Mario (Europe).nes"), "Dr. Mario (Europe)");
        assert_eq!(stem("Dr. Mario (Europe)"), "Dr. Mario (Europe)");
    }

    #[test]
    fn one_title_for_every_version() {
        let dir = std::env::temp_dir().join(format!("texel-roms-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let zip = |name: &str, inner: &str, data: &[u8]| {
            let mut z = zip::ZipWriter::new(File::create(dir.join(name)).unwrap());
            z.start_file(inner, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(data).unwrap();
            z.finish().unwrap();
        };
        zip("Game (Japan).zip", "Game (Japan).sfc", b"japan");
        zip("Game (Europe) (Rev 1).zip", "Game (Europe) (Rev 1).sfc", b"europe");
        zip(
            "DSP1 (World) (Enhancement Chip).zip",
            "DSP1 (World) (Enhancement Chip).bin",
            b"chip",
        );
        zip("Notes.zip", "readme.txt", b"no game");
        std::fs::write(dir.join("renamed.sfc"), b"usa").unwrap();
        let dat = r#"
game (
	name "Game (USA)"
	rom ( name "Game (USA).sfc" size 3 crc 4D3B0C1E )
)"#;
        let mut crc = flate2::Crc::new();
        crc.update(b"usa");
        let dat = dat.replace("4D3B0C1E", &format!("{:08X}", crc.sum()));
        let facts = format!(
            "game (\n\tcomment \"Game (USA)\"\n\tgenre \"Puzzle\"\n\trom ( crc {:08X} )\n)\n",
            crc.sum()
        );
        let games = crate::dat::parse_clrmamepro(&dat);
        let mut dats = crate::dat::Dats::new(Platform::Snes, games, Vec::new(), Vec::new());
        dats.add_facts("genre", &facts);
        let mut all = AllDats::default();
        all.insert(Platform::Snes, dats);
        let roots = [crate::scan::Root {
            console: Platform::Snes,
            bios: Vec::new(),
            games: vec![dir.clone()],
        }];
        let lib = crate::scan::scan(&roots, &dir, &all, &Seen::default());
        assert_eq!((lib.games.len(), lib.bios.len()), (3, 1));
        assert_eq!(lib.bios[0].region, "any");
        let titles = Titles::new(&lib, &all);
        let [title] = titles.of(Platform::Snes) else { panic!() };
        // Known by its content, whatever its file is called.
        let shown = identify(all.get(Platform::Snes), lib.game(&title.versions[0]).unwrap());
        assert_eq!(
            (shown.name.as_deref(), shown.verified),
            (Some("Game (USA)"), Some(true))
        );
        assert_eq!(title.regions, ["USA", "Japan", "Europe"]);
        assert_eq!(title.details.as_ref().unwrap().genres, ["Puzzle"]);
        // Read back from its zip.
        let japan = lib.games.iter().find(|g| g.rel.contains("Japan")).unwrap();
        let mut data = [0; 5];
        crate::scan::read_file(&mut crate::images::Cache::default(), &japan.files[0], 0, &mut data).unwrap();
        assert_eq!(&data, b"japan");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
