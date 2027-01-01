//! DAT files, for each console: Redump's game and BIOS DATs (XML), its CUE
//! sheets and (PS1) SBI files, from redump.info; libretro's Redump-derived
//! DATs, which add serial numbers to the PlayStations'; No-Intro's, for the
//! PSP's discs Redump does not have.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use anyhow::Context;

use crate::platform::Platform;
use crate::write_atomic;

/// Where a console's files come from, each with the file it is cached in.
/// Discs are Redump's to catalogue. No-Intro's catalogues are of cartridges
/// and downloads, and of a few discs (PSP) Redump does not have: they come
/// from libretro's copy, since No-Intro's site refuses programs.
#[derive(Default)]
pub struct Sources {
    /// Redump's game DAT (a zip holding it; cached unzipped). None: `more`
    /// is all there is.
    pub games: Option<(&'static str, &'static str)>,
    /// libretro's Redump-derived DAT, for its serial numbers. Without one:
    /// Redump's own.
    pub serials: Option<(&'static str, &'static str)>,
    /// Another catalogue (No-Intro's), for the discs Redump's does not have.
    pub more: Option<(&'static str, &'static str)>,
    /// libretro's lists of facts about cartridges, by CRC-32: (what, url,
    /// file).
    pub facts: Vec<(&'static str, String, String)>,
    /// Redump's BIOS DAT (XML).
    pub bios: Option<(&'static str, &'static str)>,
    /// Redump's CUE sheets (a zip, kept as it is).
    pub cues: Option<(&'static str, &'static str)>,
    /// Redump's SBI files (a zip, kept as it is): PS1 discs only.
    pub sbi: Option<(&'static str, &'static str)>,
}

/// A cartridge console's: No-Intro's, and libretro's facts.
macro_rules! cartridges {
    ($key:literal, $name:literal) => {
        Sources {
            more: Some((
                concat!(
                    "https://raw.githubusercontent.com/libretro/libretro-database/master/metadat/no-intro/",
                    $name,
                    ".dat"
                ),
                concat!("nointro-", $key, ".dat"),
            )),
            facts: ["genre", "developer", "publisher", "releaseyear"]
                .map(|what| {
                    (
                        what,
                        format!(
                            "https://raw.githubusercontent.com/libretro/libretro-database/master/metadat/{what}/{}.dat",
                            $name
                        ),
                        format!("libretro-{}-{what}.dat", $key),
                    )
                })
                .into(),
            ..Sources::default()
        }
    };
}

pub fn sources(platform: Platform) -> Sources {
    match platform {
        Platform::Nes => cartridges!("nes", "Nintendo%20-%20Nintendo%20Entertainment%20System"),
        Platform::Gb => cartridges!("gb", "Nintendo%20-%20Game%20Boy"),
        Platform::Gbc => cartridges!("gbc", "Nintendo%20-%20Game%20Boy%20Color"),
        Platform::Gba => cartridges!("gba", "Nintendo%20-%20Game%20Boy%20Advance"),
        Platform::Snes => cartridges!("snes", "Nintendo%20-%20Super%20Nintendo%20Entertainment%20System"),
        Platform::N64 => cartridges!("n64", "Nintendo%20-%20Nintendo%2064"),
        Platform::Sg1000 => cartridges!("sg1000", "Sega%20-%20SG-1000"),
        Platform::MasterSystem => cartridges!("mastersystem", "Sega%20-%20Master%20System%20-%20Mark%20III"),
        Platform::MegaDrive => cartridges!("megadrive", "Sega%20-%20Mega%20Drive%20-%20Genesis"),
        Platform::Ps1 => Sources {
            games: Some(("https://redump.info/datfile/PSX", "redump-psx.dat")),
            serials: Some((
                "https://raw.githubusercontent.com/libretro/libretro-database/master/metadat/redump/Sony%20-%20PlayStation.dat",
                "libretro-psx.dat",
            )),
            bios: Some(("https://redump.info/bios/PSX", "redump-psx-bios.dat")),
            cues: Some(("https://redump.info/cues/PSX", "redump-psx-cues.zip")),
            sbi: Some(("https://redump.info/sbi/PSX", "redump-psx-sbi.zip")),
            ..Sources::default()
        },
        Platform::Ps2 => Sources {
            games: Some(("https://redump.info/datfile/PS2", "redump-ps2.dat")),
            serials: Some((
                "https://raw.githubusercontent.com/libretro/libretro-database/master/metadat/redump/Sony%20-%20PlayStation%202.dat",
                "libretro-ps2.dat",
            )),
            bios: Some(("https://redump.info/bios/PS2", "redump-ps2-bios.dat")),
            cues: Some(("https://redump.info/cues/PS2", "redump-ps2-cues.zip")),
            ..Sources::default()
        },
        Platform::Psp => Sources {
            games: Some(("https://redump.info/datfile/PSP", "redump-psp.dat")),
            more: Some((
                "https://raw.githubusercontent.com/libretro/libretro-database/master/metadat/no-intro/Sony%20-%20PlayStation%20Portable.dat",
                "no-intro-psp.dat",
            )),
            ..Sources::default()
        },
        Platform::GameCube => Sources {
            games: Some(("https://redump.info/datfile/GC", "redump-gc.dat")),
            bios: Some(("https://redump.info/bios/GC", "redump-gc-bios.dat")),
            ..Sources::default()
        },
        Platform::Saturn => Sources {
            games: Some(("https://redump.info/datfile/SS", "redump-ss.dat")),
            cues: Some(("https://redump.info/cues/SS", "redump-ss-cues.zip")),
            ..Sources::default()
        },
        Platform::Dreamcast => Sources {
            games: Some(("https://redump.info/datfile/DC", "redump-dc.dat")),
            cues: Some(("https://redump.info/cues/DC", "redump-dc-cues.zip")),
            ..Sources::default()
        },
    }
}

/// The DATs of every console.
#[derive(Default)]
pub struct AllDats {
    by_platform: HashMap<Platform, Dats>,
    /// Of a console without any.
    none: Dats,
}

impl AllDats {
    pub fn get(&self, platform: impl Into<Platform>) -> &Dats {
        self.by_platform.get(&platform.into()).unwrap_or(&self.none)
    }

    pub fn insert(&mut self, platform: Platform, dats: Dats) {
        self.by_platform.insert(platform, dats);
    }
}

#[derive(Clone, Debug, Default)]
pub struct DatGame {
    pub name: String,
    pub description: Option<String>,
    pub serial: Option<String>,
    pub roms: Vec<DatRom>,
}

#[derive(Clone, Debug, Default)]
pub struct DatRom {
    pub name: String,
    pub size: u64,
    pub sha1: String,
    /// In No-Intro's (as libretro copies it).
    pub crc: Option<u32>,
}

impl DatGame {
    /// The track images, without the CUE sheet.
    pub fn bins(&self) -> impl Iterator<Item = &DatRom> {
        self.roms
            .iter()
            .filter(|r| !r.name.to_ascii_lowercase().ends_with(".cue"))
    }
}

/// Every DAT, indexed.
#[derive(Default)]
pub struct Dats {
    platform: Platform,
    pub games: Vec<DatGame>,
    by_name: HashMap<String, usize>,
    by_sizes: HashMap<Vec<u64>, Vec<usize>>,
    by_sha1s: HashMap<Vec<String>, usize>,
    /// Serial (`Platform::serial_key`) → Redump names.
    serials: HashMap<String, Vec<SerialEntry>>,
    /// BIOS SHA-1 → description, e.g. "SCPH-1002/DTL-H1002 (Version 2.0 05/10/95 E)".
    pub bios: HashMap<String, String>,
    /// Redump's SBI files: Redump name → content (a few hundred bytes each).
    pub sbi: HashMap<String, std::sync::Arc<Vec<u8>>>,
    /// Redump's CUE sheets: Redump name → text.
    pub cues: HashMap<String, String>,
    /// A track's Redump file name (lower case) → its game.
    by_bin: HashMap<String, usize>,
    /// A cartridge's CRC-32 → its game and ROM.
    by_crc: HashMap<u32, (usize, usize)>,
    /// A cartridge's CRC-32 → what libretro's lists say.
    facts: HashMap<u32, Facts>,
}

#[derive(Default)]
struct Facts {
    genre: Option<String>,
    developer: Option<String>,
    publisher: Option<String>,
    year: Option<String>,
}

/// Redump's CUE sheet for BIN files found without one (`Dats::match_cues`):
/// the game's Redump name, the sheet with the files' own names, and the
/// files (indices into those given) in the sheet's order.
#[derive(Debug, PartialEq, Eq)]
pub struct CueMatch {
    pub name: String,
    pub cue: String,
    pub files: Vec<usize>,
}

struct SerialEntry {
    name: String,
    /// Size of the first track, to tell revisions and variants apart.
    first_size: Option<u64>,
}

impl Dats {
    /// `serials`: the DAT whose serials are used.
    pub fn new(platform: Platform, redump_games: Vec<DatGame>, serials: Vec<DatGame>, bios: Vec<DatGame>) -> Self {
        let mut d = Self {
            platform,
            games: redump_games,
            ..Self::default()
        };
        for (i, g) in d.games.iter().enumerate() {
            d.by_name.insert(g.name.clone(), i);
            if platform.is_cartridge() {
                for (k, rom) in g.roms.iter().enumerate() {
                    if let Some(crc) = rom.crc {
                        d.by_crc.insert(crc, (i, k));
                    }
                    if crate::cartridge::is_bios(&rom.name) {
                        d.bios
                            .insert(rom.sha1.clone(), crate::cartridge::stem(&rom.name).to_owned());
                    }
                }
                continue;
            }
            for rom in g.bins() {
                d.by_bin.insert(rom.name.to_lowercase(), i);
            }
            let mut sizes: Vec<u64> = g.bins().map(|r| r.size).collect();
            sizes.sort_unstable();
            d.by_sizes.entry(sizes).or_default().push(i);
            let mut sha1s: Vec<String> = g.bins().map(|r| r.sha1.to_ascii_lowercase()).collect();
            sha1s.sort_unstable();
            d.by_sha1s.insert(sha1s, i);
        }
        for g in serials {
            if let Some(serial) = &g.serial {
                for s in serial.split([',', '/']).map(str::trim).filter(|s| !s.is_empty()) {
                    for key in platform.catalogue_keys(s) {
                        d.serials.entry(key).or_default().push(SerialEntry {
                            name: g.name.clone(),
                            first_size: g.bins().next().map(|r| r.size),
                        });
                    }
                }
            }
        }
        for g in bios {
            if let Some(rom) = g.roms.first() {
                d.bios.insert(
                    rom.sha1.to_ascii_lowercase(),
                    g.description.clone().unwrap_or(g.name.clone()),
                );
            }
        }
        d
    }

    /// Redump's CUE sheets for BIN files without one, of a directory or a
    /// zip (name, size): first by the files' names, when they are Redump's
    /// (every track of a game there); then, for the files left, by their
    /// sizes, when they are every track of one game only (two tracks or
    /// more: one file's size alone says too little). A track goes to the
    /// file of its size (equal sizes, in the files' order), and the sheet
    /// names the files as they are. The hashes, later, verify the match.
    pub fn match_cues(&self, files: &[(String, u64)]) -> Vec<CueMatch> {
        let mut out = Vec::new();
        let mut taken = vec![false; files.len()];
        let mut by_game: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
        for (k, (name, _)) in files.iter().enumerate() {
            if let Some(&g) = self.by_bin.get(&name.to_lowercase()) {
                by_game.entry(g).or_default().push(k);
            }
        }
        for (g, found) in by_game {
            let game = &self.games[g];
            let order: Option<Vec<usize>> = game
                .bins()
                .map(|rom| {
                    found
                        .iter()
                        .copied()
                        .find(|&k| files[k].0.eq_ignore_ascii_case(&rom.name))
                })
                .collect();
            if let Some(order) = order
                && let Some(m) = self.cue_match(game, &order, files)
            {
                for &k in &order {
                    taken[k] = true;
                }
                out.push(m);
            }
        }
        let rest: Vec<usize> = (0..files.len()).filter(|&k| !taken[k]).collect();
        if rest.len() >= 2 {
            let mut sizes: Vec<u64> = rest.iter().map(|&k| files[k].1).collect();
            sizes.sort_unstable();
            let candidates: Vec<&DatGame> = self
                .by_sizes
                .get(&sizes)
                .into_iter()
                .flatten()
                .map(|&g| &self.games[g])
                .filter(|g| self.cues.contains_key(&g.name))
                .collect();
            if let [game] = candidates[..] {
                let mut left = rest.clone();
                left.sort_by(|&a, &b| files[a].0.cmp(&files[b].0));
                let order: Option<Vec<usize>> = game
                    .bins()
                    .map(|rom| {
                        let at = left.iter().position(|&k| files[k].1 == rom.size)?;
                        Some(left.remove(at))
                    })
                    .collect();
                if let Some(order) = order
                    && let Some(m) = self.cue_match(game, &order, files)
                {
                    out.push(m);
                }
            }
        }
        out
    }

    /// `game`'s CUE sheet, its tracks renamed to `files[order[i]]`.
    fn cue_match(&self, game: &DatGame, order: &[usize], files: &[(String, u64)]) -> Option<CueMatch> {
        let mut cue = self.cues.get(&game.name)?.clone();
        for (rom, &k) in game.bins().zip(order) {
            let from = format!("\"{}\"", rom.name);
            if !cue.contains(&from) {
                return None;
            }
            cue = cue.replace(&from, &format!("\"{}\"", files[k].0));
        }
        Some(CueMatch {
            name: game.name.clone(),
            cue,
            files: order.to_vec(),
        })
    }

    pub fn is_cartridge(&self) -> bool {
        self.platform.is_cartridge()
    }

    /// The cartridge of this content.
    pub fn by_crc(&self, crc: u32, size: u64) -> Option<(&DatGame, &DatRom)> {
        let &(game, rom) = self.by_crc.get(&crc)?;
        let game = &self.games[game];
        let rom = &game.roms[rom];
        (rom.size == size).then_some((game, rom))
    }

    /// What libretro-thumbnails files a cartridge's pictures under.
    pub fn artwork_name(&self, game: &crate::scan::Game) -> Option<String> {
        let (crc, size) = game.rom()?;
        match self.by_crc(crc, size) {
            Some((known, _)) => Some(known.name.clone()),
            None => Some(game.file_stem()),
        }
    }

    /// Adds one of libretro's lists: `what` it says ("genre", "developer",
    /// "publisher", "releaseyear") of each CRC-32.
    pub fn add_facts(&mut self, what: &str, text: &str) {
        for game in blocks(text) {
            let mut value = None;
            let mut crc = None;
            for (k, v) in game {
                match v {
                    // ("Nintendo ???": a guess, of its publisher most often.)
                    Value::Text(s) if k == what => {
                        value = Some(s.trim_end_matches(" ???").to_owned()).filter(|s| s != "???");
                    }
                    Value::Block(rom) if k == "rom" => {
                        crc = rom.into_iter().find_map(|(k, v)| match v {
                            Value::Text(s) if k == "crc" => u32::from_str_radix(&s, 16).ok(),
                            _ => None,
                        });
                    }
                    _ => {}
                }
            }
            let (Some(value), Some(crc)) = (value, crc) else {
                continue;
            };
            let facts = self.facts.entry(crc).or_default();
            match what {
                "genre" => facts.genre = Some(value),
                "developer" => facts.developer = Some(value),
                "publisher" => facts.publisher = Some(value),
                "releaseyear" => facts.year = Some(value),
                _ => {}
            }
        }
    }

    /// What libretro's lists say of a cartridge.
    pub fn facts(&self, crc: u32) -> Option<crate::details::Details> {
        let f = self.facts.get(&crc)?;
        Some(crate::details::Details {
            genres: f.genre.iter().cloned().collect(),
            developers: f.developer.iter().cloned().collect(),
            publishers: f.publisher.iter().cloned().collect(),
            release_date: f.year.clone(),
            ..Default::default()
        })
    }

    /// Whether Redump has a BIOS DAT for this console.
    pub fn has_bios_dat(&self) -> bool {
        sources(self.platform).bios.is_some()
    }

    pub fn game(&self, name: &str) -> Option<&DatGame> {
        self.by_name.get(name).map(|&i| &self.games[i])
    }

    /// The Redump names libretro gives a serial (several: revisions,
    /// variants).
    pub fn serial_names(&self, serial: &str) -> impl Iterator<Item = &str> {
        self.serials
            .get(&self.platform.serial_key(serial))
            .into_iter()
            .flatten()
            .map(|e| e.name.as_str())
    }

    /// Identifies a disc from its serial, its file sizes and its file's
    /// name (without the extension). Returns a Redump name.
    pub fn identify(&self, serial: Option<&str>, sizes: &[u64], file: &str) -> Option<String> {
        let mut sorted = sizes.to_vec();
        sorted.sort_unstable();
        let size_matches = self.by_sizes.get(&sorted);
        if let Some(entries) = serial.and_then(|s| self.serials.get(&self.platform.serial_key(s))) {
            // Prefer the variant whose tracks all match, then the one whose
            // first track matches, then the first plain one.
            if let Some(m) = size_matches
                && let Some(e) = entries.iter().find(|e| m.iter().any(|&i| self.games[i].name == e.name))
            {
                return Some(e.name.clone());
            }
            let first = sizes.first().copied();
            if let Some(e) = entries.iter().find(|e| e.first_size.is_some() && e.first_size == first) {
                return Some(e.name.clone());
            }
            // Editions the disc does not tell apart: the file may.
            if let Some(e) = entries.iter().find(|e| e.name == file) {
                return Some(e.name.clone());
            }
            return entries.first().map(|e| e.name.clone());
        }
        // No serial: only trust a unique size match.
        match size_matches.map(Vec::as_slice) {
            Some([i]) => Some(self.games[*i].name.clone()),
            // A file named exactly as a disc nothing else tells.
            _ => self.game(file).map(|g| g.name.clone()),
        }
    }

    /// Finds the Redump entry with exactly these track hashes.
    pub fn by_hashes(&self, sha1s: &[String]) -> Option<&DatGame> {
        let mut sorted: Vec<String> = sha1s.iter().map(|s| s.to_ascii_lowercase()).collect();
        sorted.sort_unstable();
        self.by_sha1s.get(&sorted).map(|&i| &self.games[i])
    }
}

/// Extracts the single `.dat` of a Redump zip.
pub fn unzip_dat(bytes: &[u8]) -> anyhow::Result<String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).context("reading the zip")?;
    for i in 0..zip.len() {
        let mut file = zip.by_index(i)?;
        if file.name()?.ends_with(".dat") {
            let mut out = String::new();
            file.read_to_string(&mut out)?;
            return Ok(out);
        }
    }
    anyhow::bail!("no .dat in the zip")
}

/// The CUE sheets of Redump's zip: the name without `.cue` → text.
pub fn unzip_cues(bytes: &[u8]) -> anyhow::Result<HashMap<String, String>> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).context("reading the zip")?;
    let mut out = HashMap::new();
    for i in 0..zip.len() {
        let mut file = zip.by_index(i)?;
        let full = file.name()?.into_owned();
        let name = full.rsplit('/').next().unwrap_or(&full);
        if let Some((stem, ext)) = name.rsplit_once('.')
            && ext.eq_ignore_ascii_case("cue")
        {
            let stem = stem.to_owned();
            let mut text = String::new();
            file.read_to_string(&mut text)?;
            out.insert(stem, text);
        }
    }
    Ok(out)
}

/// The SBI files of Redump's zip: the name without `.sbi` → content.
pub fn unzip_sbis(bytes: &[u8]) -> anyhow::Result<HashMap<String, std::sync::Arc<Vec<u8>>>> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).context("reading the zip")?;
    let mut out = HashMap::new();
    for i in 0..zip.len() {
        let mut file = zip.by_index(i)?;
        let full = file.name()?.into_owned();
        let name = full.rsplit('/').next().unwrap_or(&full);
        if let Some((stem, ext)) = name.rsplit_once('.')
            && ext.eq_ignore_ascii_case("sbi")
        {
            let stem = stem.to_owned();
            let mut data = Vec::new();
            file.read_to_end(&mut data)?;
            out.insert(stem, std::sync::Arc::new(data));
        }
    }
    Ok(out)
}

/// Adds to Redump's games those of another catalogue it does not have, by
/// their content.
fn add_missing(games: &mut Vec<DatGame>, more: Vec<DatGame>) {
    let known: std::collections::HashSet<String> = games
        .iter()
        .flat_map(DatGame::bins)
        .map(|r| r.sha1.to_ascii_lowercase())
        .collect();
    let names: std::collections::HashSet<String> = games.iter().map(|g| g.name.clone()).collect();
    games.extend(more.into_iter().filter(|g| {
        !names.contains(&g.name)
            && !g.roms.is_empty()
            && !g.bins().any(|r| known.contains(&r.sha1.to_ascii_lowercase()))
    }));
}

/// Parses a Logiqx XML DAT (Redump's game and BIOS DATs: `game` or
/// `machine` entries).
pub fn parse_xml(xml: &str) -> anyhow::Result<Vec<DatGame>> {
    use quick_xml::XmlVersion;
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut games = Vec::new();
    let mut current: Option<DatGame> = None;
    let mut in_description = false;
    let mut in_serial = false;
    loop {
        match reader.read_event().context("parsing the XML DAT")? {
            Event::Start(e) | Event::Empty(e) if e.name().as_ref() == "game" || e.name().as_ref() == "machine" => {
                let mut g = DatGame::default();
                for a in e.attributes().flatten() {
                    if a.key.as_ref() == "name" {
                        g.name = a.normalized_value(XmlVersion::Implicit1_0)?.into_owned();
                    }
                }
                current = Some(g);
            }
            Event::Start(e) if e.name().as_ref() == "description" => in_description = true,
            Event::End(e) if e.name().as_ref() == "description" => in_description = false,
            Event::Start(e) if e.name().as_ref() == "serial" => in_serial = true,
            Event::End(e) if e.name().as_ref() == "serial" => in_serial = false,
            Event::Text(t) if in_serial => {
                if let Some(g) = current.as_mut() {
                    g.serial = Some(t.xml_content(XmlVersion::Implicit1_0).into_owned());
                }
            }
            Event::Text(t) if in_description => {
                if let Some(g) = current.as_mut() {
                    g.description = Some(t.xml_content(XmlVersion::Implicit1_0).into_owned());
                }
            }
            Event::Start(e) | Event::Empty(e) if e.name().as_ref() == "rom" => {
                let mut rom = DatRom::default();
                for a in e.attributes().flatten() {
                    let v = a.normalized_value(XmlVersion::Implicit1_0)?;
                    match a.key.as_ref() {
                        "name" => rom.name = v.into_owned(),
                        "size" => rom.size = v.parse().unwrap_or(0),
                        "sha1" => rom.sha1 = v.to_ascii_lowercase(),
                        _ => {}
                    }
                }
                if let Some(g) = current.as_mut() {
                    g.roms.push(rom);
                }
            }
            Event::End(e) if e.name().as_ref() == "game" || e.name().as_ref() == "machine" => {
                if let Some(g) = current.take() {
                    games.push(g);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(games)
}

/// Parses a clrmamepro DAT (libretro's, Redump's BIOS DAT).
pub fn parse_clrmamepro(text: &str) -> Vec<DatGame> {
    blocks(text)
        .into_iter()
        .map(|block| {
            let mut g = DatGame::default();
            for (k, v) in block {
                match (k.as_str(), v) {
                    ("name", Value::Text(s)) => g.name = s,
                    ("description", Value::Text(s)) => g.description = Some(s),
                    ("serial", Value::Text(s)) => g.serial = Some(s),
                    ("rom", Value::Block(fields)) => {
                        let mut rom = DatRom::default();
                        for (k, v) in fields {
                            if let Value::Text(s) = v {
                                match k.as_str() {
                                    "name" => rom.name = s,
                                    "size" => rom.size = s.parse().unwrap_or(0),
                                    "sha1" => rom.sha1 = s.to_ascii_lowercase(),
                                    "crc" => rom.crc = u32::from_str_radix(&s, 16).ok(),
                                    _ => {}
                                }
                            }
                        }
                        g.roms.push(rom);
                    }
                    _ => {}
                }
            }
            g
        })
        .collect()
}

/// A clrmamepro DAT's `game` blocks.
fn blocks(text: &str) -> Vec<Vec<(String, Value)>> {
    let tokens = tokenize(text);
    let mut out = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if tokens[i] == Token::Word("game".into()) && tokens.get(i + 1) == Some(&Token::Open) {
            let (block, next) = parse_block(&tokens, i + 2);
            i = next;
            out.push(block);
        } else {
            i += 1;
        }
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Open,
    Close,
    Word(String),
}

enum Value {
    Text(String),
    Block(Vec<(String, Value)>),
}

fn tokenize(text: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(&c) = chars.peek() {
        match c {
            '(' => {
                chars.next();
                out.push(Token::Open);
            }
            ')' => {
                chars.next();
                out.push(Token::Close);
            }
            '"' => {
                chars.next();
                let mut s = String::new();
                for c in chars.by_ref() {
                    if c == '"' {
                        break;
                    }
                    s.push(c);
                }
                out.push(Token::Word(s));
            }
            c if c.is_whitespace() => {
                chars.next();
            }
            _ => {
                // Parentheses inside a word are part of it: the ROM names
                // `ps-22j(v).bin` and `ps-41a(w).bin` are unquoted. Blocks'
                // own parentheses stand apart, after whitespace.
                let mut s = String::new();
                let mut depth = 0usize;
                while let Some(&c) = chars.peek() {
                    if c.is_whitespace() || (c == ')' && depth == 0) {
                        break;
                    }
                    match c {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    s.push(c);
                    chars.next();
                }
                out.push(Token::Word(s));
            }
        }
    }
    out
}

/// Parses `key value` pairs until the closing parenthesis; returns them and
/// the index after it.
fn parse_block(tokens: &[Token], mut i: usize) -> (Vec<(String, Value)>, usize) {
    let mut out = Vec::new();
    while i < tokens.len() {
        match &tokens[i] {
            Token::Close => return (out, i + 1),
            Token::Word(key) => match tokens.get(i + 1) {
                Some(Token::Open) => {
                    let (block, next) = parse_block(tokens, i + 2);
                    out.push((key.clone(), Value::Block(block)));
                    i = next;
                }
                Some(Token::Word(v)) => {
                    out.push((key.clone(), Value::Text(v.clone())));
                    i += 2;
                }
                _ => i += 1,
            },
            Token::Open => {
                let (_, next) = parse_block(tokens, i + 1);
                i = next;
            }
        }
    }
    (out, i)
}

/// These consoles' DATs in `dir`, as downloaded (`refresh`).
pub async fn load(dir: &Path, platforms: &[Platform]) -> AllDats {
    let mut all = AllDats::default();
    for &platform in platforms {
        all.insert(platform, load_platform(dir, platform).await);
    }
    all
}

async fn load_platform(dir: &Path, platform: Platform) -> Dats {
    let src = sources(platform);
    let read = |source: Option<(&str, &str)>| {
        let path = source.map(|(_, file)| dir.join(file));
        async move { tokio::fs::read_to_string(path?).await.ok() }
    };
    let (games, serials, more, bios) = (
        read(src.games).await,
        read(src.serials).await,
        read(src.more).await,
        read(src.bios).await,
    );
    let sbi = match src.sbi {
        Some((_, file)) => tokio::fs::read(dir.join(file)).await.ok(),
        None => None,
    };
    let cues = match src.cues {
        Some((_, file)) => tokio::fs::read(dir.join(file)).await.ok(),
        None => None,
    };
    let mut facts = Vec::new();
    for (what, _, file) in &src.facts {
        if let Ok(text) = tokio::fs::read_to_string(dir.join(file)).await {
            facts.push((*what, text));
        }
    }
    let dats = tokio::task::spawn_blocking(move || {
        let games = games.map(|x| parse_xml(&x)).transpose().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "invalid cached Redump DAT");
            None
        });
        // XML; redump.org's were clrmamepro (a cache from before).
        let bios = bios.map(|s| parse_xml(&s).unwrap_or_else(|_| parse_clrmamepro(&s)));
        let mut games = games.unwrap_or_default();
        if let Some(more) = more {
            add_missing(&mut games, parse_clrmamepro(&more));
        }
        let serials = match src.serials {
            Some(_) => serials.map(|s| parse_clrmamepro(&s)).unwrap_or_default(),
            None => games.clone(),
        };
        let mut dats = Dats::new(platform, games, serials, bios.unwrap_or_default());
        for (what, text) in facts {
            dats.add_facts(what, &text);
        }
        if let Some(zip) = sbi {
            match unzip_sbis(&zip) {
                Ok(sbi) => dats.sbi = sbi,
                Err(e) => tracing::warn!(error = %e, "invalid cached Redump SBI files"),
            }
        }
        if let Some(zip) = cues {
            match unzip_cues(&zip) {
                Ok(cues) => dats.cues = cues,
                Err(e) => tracing::warn!(error = %e, "invalid cached Redump CUE sheets"),
            }
        }
        dats
    })
    .await
    .unwrap_or_default();
    tracing::info!(
        console = platform.name(),
        games = dats.games.len(),
        bios = dats.bios.len(),
        sbi = dats.sbi.len(),
        cues = dats.cues.len(),
        "DATs loaded"
    );
    dats
}

/// Brings the cached Redump files (game and BIOS DATs, CUE sheets, SBI
/// files) and libretro's DATs up to date. A
/// file is downloaded only when it is missing or its published version
/// changed: Redump names each file after its version (the download's
/// file name), libretro's are told by their ETag; a HEAD request asks.
/// `platforms`: whose. `force`: download them all. Returns whether any changed.
pub async fn refresh(http: &reqwest::Client, dir: &Path, platforms: &[Platform], force: bool) -> bool {
    let versions_path = dir.join("versions.json");
    let mut versions: HashMap<String, String> = tokio::fs::read(&versions_path)
        .await
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let unzip = |b: &[u8]| Ok(unzip_dat(b)?.into_bytes());
    let as_is = |b: &[u8]| Ok(b.to_vec());
    let mut changed = false;
    for &platform in platforms {
        let src = sources(platform);
        let mut files: Vec<((&str, &str), &Process)> = Vec::new();
        files.extend(src.games.map(|g| (g, &unzip as &Process)));
        files.extend(
            src.facts
                .iter()
                .map(|(_, url, file)| ((url.as_str(), file.as_str()), &as_is as &Process)),
        );
        for source in [src.serials, src.more, src.bios, src.cues, src.sbi]
            .into_iter()
            .flatten()
        {
            files.push((source, &as_is));
        }
        for ((url, file), process) in files {
            let have = dir.join(file).is_file().then(|| versions.get(file)).flatten();
            if !force && let Some(have) = have {
                match published_version(http, url).await {
                    Some(now) if &now == have => continue,
                    Some(_) => {}
                    // Unreachable: the copy we have will do.
                    None => continue,
                }
            }
            if let Some(version) = download(http, dir, file, url, process).await {
                versions.insert(file.to_owned(), version);
                changed = true;
            }
        }
    }
    if changed
        && let Ok(json) = serde_json::to_vec_pretty(&versions)
        && let Err(e) = write_atomic(&versions_path, &json).await
    {
        tracing::warn!(error = %e, "saving the DATs' versions failed");
    }
    changed
}

/// A download's version, from a HEAD request: the file name it is
/// served as (Redump's carries its date), else its ETag.
async fn published_version(http: &reqwest::Client, url: &str) -> Option<String> {
    let resp = http.head(url).send().await.ok()?.error_for_status().ok()?;
    version_of(resp.headers())
}

/// Downloads `url` into the DAT cache as `name`, through `process`:
/// its version (see `published_version`), or None if it failed.
async fn download(http: &reqwest::Client, dir: &Path, name: &str, url: &str, process: &Process) -> Option<String> {
    tracing::info!(url, "downloading");
    let result = async {
        let resp = http.get(url).send().await?.error_for_status()?;
        let version = version_of(resp.headers()).unwrap_or_default();
        let bytes = resp.bytes().await?;
        let data = process(&bytes)?;
        write_atomic(&dir.join(name), &data).await?;
        anyhow::Ok(version)
    }
    .await;
    match result {
        Ok(version) => Some(version),
        Err(e) => {
            tracing::warn!(url, error = %e, "download failed");
            None
        }
    }
}

/// What a download goes through before it is cached (unzipped, or kept).
type Process = dyn Fn(&[u8]) -> anyhow::Result<Vec<u8>> + Sync;

/// A download's version: the file name it is served as, else its ETag.
fn version_of(headers: &reqwest::header::HeaderMap) -> Option<String> {
    let disposition = headers
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split("filename=").nth(1))
        .map(|f| f.trim_matches('"').to_owned());
    disposition.or_else(|| {
        headers
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parentheses_in_unquoted_names() {
        // Redump's PS1 BIOS DAT names two ROMs so.
        let games = parse_clrmamepro(
            r#"game (
	name "ps-41a(w)"
	description "SCPH-7000W (Version 4.1 11/14/97 A)"
	rom ( name ps-41a(w).bin size 524288 crc b7c43dad md5 b84be139db3ee6cbd075630aa20a6553 sha1 1b0dbdb23da9dc0776aac58d0755dc80fea20975 )
)
game (
	name "ps-41e"
	rom ( name ps-41e.bin size 524288 sha1 8d5de56a79954f29e9006929ba3fed9b6a418c1d )
)"#,
        );
        assert_eq!(games.len(), 2);
        assert_eq!(games[0].roms[0].name, "ps-41a(w).bin");
        assert_eq!(games[0].roms[0].sha1, "1b0dbdb23da9dc0776aac58d0755dc80fea20975");
        assert_eq!(games[1].roms[0].sha1, "8d5de56a79954f29e9006929ba3fed9b6a418c1d");
    }

    /// Another catalogue only adds discs Redump lacks, and Redump's own
    /// serials find a disc, its file's name telling editions apart.
    #[test]
    fn a_second_catalogue_and_redump_serials() {
        let mut games = parse_xml(
            r#"<datafile><game name="A (Europe)"><serial>UCES-00044, UCES-00044/P</serial><rom name="A (Europe).iso" size="10" sha1="AA"/></game>
<game name="A (Europe) (Rev 1)"><serial>UCES 00044</serial><rom name="A (Europe) (Rev 1).iso" size="11" sha1="AB"/></game></datafile>"#,
        )
        .unwrap();
        let more = parse_clrmamepro(
            r#"game ( name "A (EU)" serial "UCES-00044" rom ( name "A (EU).iso" size 10 sha1 aa ) )
game ( name "B (Asia)" serial "UCAS-40001" rom ( name "B (Asia).iso" size 20 sha1 BB ) )"#,
        );
        add_missing(&mut games, more);
        assert_eq!(games.len(), 3);
        let dats = Dats::new(Platform::Psp, games.clone(), games, Vec::new());
        let find = |serial, size, file| dats.identify(Some(serial), &[size], file);
        assert_eq!(find("UCAS-40001", 20, ""), Some("B (Asia)".into()));
        assert_eq!(find("UCES-00044", 11, ""), Some("A (Europe) (Rev 1)".into()));
        assert_eq!(
            find("UCES-00044", 5, "A (Europe) (Rev 1)"),
            Some("A (Europe) (Rev 1)".into())
        );
        assert_eq!(find("UCES-00044", 5, "disc"), Some("A (Europe)".into()));
        assert_eq!(dats.identify(None, &[5], "B (Asia)"), Some("B (Asia)".into()));
    }

    #[test]
    fn clrmamepro_and_identification() {
        let libretro = parse_clrmamepro(
            r#"clrmamepro ( name "x" )
game (
	name "Rayman (Europe) (En,Fr,De)"
	serial "SLES-00049"
	rom ( name "Rayman (Europe) (En,Fr,De) (Track 01).bin" size 100 crc 0 sha1 AB serial "SLES-00049" )
)
game (
	name "Rayman (Europe) (En,Fr,De) (EDC)"
	serial "SLES-00049"
	rom ( name "x.bin" size 100 sha1 CD )
)"#,
        );
        assert_eq!(libretro.len(), 2);
        assert_eq!(libretro[0].roms[0].size, 100);
        let redump = parse_xml(
            r#"<?xml version="1.0"?><datafile>
<game name="Rayman (Europe) (En,Fr,De)"><description>Rayman (Europe) (En,Fr,De)</description>
<rom name="a.cue" size="5" sha1="00"/><rom name="a (Track 01).bin" size="100" sha1="AA"/><rom name="a (Track 02).bin" size="7" sha1="BB"/></game>
</datafile>"#,
        )
        .unwrap();
        let bios = parse_clrmamepro(
            r#"game ( name "ps-20e" description "SCPH-1002/DTL-H1002 (Version 2.0 05/10/95 E)" rom ( name ps-20e.bin size 524288 sha1 20b98f3d80f11cbf5a7bfd0779b0e63760ecc62c ) )"#,
        );
        let dats = Dats::new(Platform::Ps1, redump, libretro, bios);
        assert_eq!(
            dats.identify(Some("SLES-00049"), &[100, 7], "").as_deref(),
            Some("Rayman (Europe) (En,Fr,De)")
        );
        assert_eq!(
            dats.identify(None, &[7, 100], "").as_deref(),
            Some("Rayman (Europe) (En,Fr,De)")
        );
        assert!(dats.identify(None, &[1], "").is_none());
        assert!(dats.by_hashes(&["bb".into(), "aa".into()]).is_some());
        assert!(dats.bios["20b98f3d80f11cbf5a7bfd0779b0e63760ecc62c"].starts_with("SCPH-1002"));
    }

    #[test]
    fn redump_bios_xml_and_sbi_zip() {
        // redump.info's BIOS DATs: Logiqx XML, `machine` entries.
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<datafile>
	<header><name>Sony - PlayStation - BIOS Images</name></header>
	<machine name="ps-10j">
		<description>SCPH-1000/DTL-H1000 (Version 1.0 J)</description>
		<rom name="ps-10j.bin" size="524288" crc="3b601fc8" sha1="343883A7B555646DA8CEE54AADD2795B6E7DD070" />
	</machine>
</datafile>"#;
        let dats = Dats::new(Platform::Ps1, Vec::new(), Vec::new(), parse_xml(xml).unwrap());
        assert_eq!(
            dats.bios["343883a7b555646da8cee54aadd2795b6e7dd070"],
            "SCPH-1000/DTL-H1000 (Version 1.0 J)"
        );
        // Its SBI files: one zip, named after the discs.
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data) in [("Ape Escape (France).sbi", &b"one"[..]), ("readme.txt", &b"no"[..])] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            std::io::Write::write_all(&mut zip, data).unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        let sbi = unzip_sbis(&bytes).unwrap();
        assert_eq!(sbi.len(), 1);
        assert_eq!(sbi["Ape Escape (France)"].as_slice(), b"one");
    }

    #[test]
    fn cue_sheets_for_loose_bins() {
        let rom = |name: &str, size: u64| DatRom {
            name: name.to_owned(),
            size,
            sha1: String::new(),
            crc: None,
        };
        let game = |name: &str, roms: Vec<DatRom>| DatGame {
            name: name.to_owned(),
            roms,
            ..Default::default()
        };
        let mut dats = Dats::new(
            Platform::Ps1,
            vec![
                game(
                    "One (Europe)",
                    vec![
                        rom("One (Europe) (Track 1).bin", 100),
                        rom("One (Europe) (Track 2).bin", 200),
                    ],
                ),
                game(
                    "Two (USA)",
                    vec![rom("Two (USA) (Track 1).bin", 300), rom("Two (USA) (Track 2).bin", 300)],
                ),
                game("Three (Japan)", vec![rom("Three (Japan).bin", 500)]),
                game("Twin A", vec![rom("A (Track 1).bin", 700), rom("A (Track 2).bin", 800)]),
                game("Twin B", vec![rom("B (Track 1).bin", 700), rom("B (Track 2).bin", 800)]),
            ],
            Vec::new(),
            Vec::new(),
        );
        for g in ["One (Europe)", "Two (USA)", "Three (Japan)", "Twin A", "Twin B"] {
            let files: Vec<String> = dats
                .game(g)
                .unwrap()
                .bins()
                .map(|r| format!("FILE \"{}\" BINARY\n", r.name))
                .collect();
            dats.cues.insert(g.to_owned(), files.concat());
        }
        let files =
            |list: &[(&str, u64)]| -> Vec<(String, u64)> { list.iter().map(|(n, s)| (n.to_string(), *s)).collect() };
        // By Redump's names, whatever else is there.
        let m = dats.match_cues(&files(&[
            ("x.bin", 1),
            ("ONE (Europe) (Track 2).bin", 200),
            ("One (Europe) (Track 1).bin", 100),
        ]));
        assert_eq!(m.len(), 1);
        assert_eq!(
            (m[0].name.as_str(), m[0].files.as_slice()),
            ("One (Europe)", &[2, 1][..])
        );
        assert!(m[0].cue.contains("FILE \"ONE (Europe) (Track 2).bin\""));
        // By sizes: equal sizes in the files' order, the sheet renamed.
        let m = dats.match_cues(&files(&[("b.bin", 300), ("a.bin", 300)]));
        assert_eq!((m[0].name.as_str(), m[0].files.as_slice()), ("Two (USA)", &[1, 0][..]));
        assert_eq!(m[0].cue, "FILE \"a.bin\" BINARY\nFILE \"b.bin\" BINARY\n");
        // Two games of those sizes: neither; one file: not by size.
        assert!(dats.match_cues(&files(&[("1.bin", 700), ("2.bin", 800)])).is_empty());
        assert!(dats.match_cues(&files(&[("game.bin", 500)])).is_empty());
        // One file named as Redump: matched.
        assert_eq!(
            dats.match_cues(&files(&[("Three (Japan).bin", 500)]))[0].name,
            "Three (Japan)"
        );
    }
}
