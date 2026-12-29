//! DAT files, for each console: Redump's game and BIOS DATs (XML), its CUE
//! sheets and (PS1) SBI files, from redump.info, and libretro's
//! Redump-derived DAT, which adds serial numbers.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use anyhow::Context;

use crate::scan::Console;
use crate::write_atomic;

/// Where a console's files come from, and the files they are cached in.
pub struct Sources {
    /// Redump's game DAT (a zip holding it; cached unzipped).
    pub games_url: &'static str,
    pub games_file: &'static str,
    pub serials_url: &'static str,
    pub serials_file: &'static str,
    /// Redump's BIOS DAT (XML).
    pub bios_url: &'static str,
    pub bios_file: &'static str,
    /// Redump's CUE sheets (a zip, kept as it is).
    pub cues_url: &'static str,
    pub cues_file: &'static str,
    /// Redump's SBI files (a zip, kept as it is): PS1 discs only.
    pub sbi: Option<(&'static str, &'static str)>,
}

pub fn sources(console: Console) -> &'static Sources {
    match console {
        Console::Ps1 => &Sources {
            games_url: "https://redump.info/datfile/PSX",
            games_file: "redump-psx.dat",
            serials_url: "https://raw.githubusercontent.com/libretro/libretro-database/master/metadat/redump/Sony%20-%20PlayStation.dat",
            serials_file: "libretro-psx.dat",
            bios_url: "https://redump.info/bios/PSX",
            bios_file: "redump-psx-bios.dat",
            cues_url: "https://redump.info/cues/PSX",
            cues_file: "redump-psx-cues.zip",
            sbi: Some(("https://redump.info/sbi/PSX", "redump-psx-sbi.zip")),
        },
        Console::Ps2 => &Sources {
            games_url: "https://redump.info/datfile/PS2",
            games_file: "redump-ps2.dat",
            serials_url: "https://raw.githubusercontent.com/libretro/libretro-database/master/metadat/redump/Sony%20-%20PlayStation%202.dat",
            serials_file: "libretro-ps2.dat",
            bios_url: "https://redump.info/bios/PS2",
            bios_file: "redump-ps2-bios.dat",
            cues_url: "https://redump.info/cues/PS2",
            cues_file: "redump-ps2-cues.zip",
            sbi: None,
        },
    }
}

/// The DATs of every console.
#[derive(Default)]
pub struct AllDats {
    pub ps1: Dats,
    pub ps2: Dats,
}

impl AllDats {
    pub fn get(&self, console: Console) -> &Dats {
        match console {
            Console::Ps1 => &self.ps1,
            Console::Ps2 => &self.ps2,
        }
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
    pub games: Vec<DatGame>,
    by_name: HashMap<String, usize>,
    by_sizes: HashMap<Vec<u64>, Vec<usize>>,
    by_sha1s: HashMap<Vec<String>, usize>,
    /// Serial → Redump names (libretro).
    serials: HashMap<String, Vec<SerialEntry>>,
    /// BIOS SHA-1 → description, e.g. "SCPH-1002/DTL-H1002 (Version 2.0 05/10/95 E)".
    pub bios: HashMap<String, String>,
    /// Redump's SBI files: Redump name → content (a few hundred bytes each).
    pub sbi: HashMap<String, std::sync::Arc<Vec<u8>>>,
    /// Redump's CUE sheets: Redump name → text.
    pub cues: HashMap<String, String>,
    /// A track's Redump file name (lower case) → its game.
    by_bin: HashMap<String, usize>,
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
    pub fn new(redump_games: Vec<DatGame>, libretro: Vec<DatGame>, bios: Vec<DatGame>) -> Self {
        let mut d = Self {
            games: redump_games,
            ..Self::default()
        };
        for (i, g) in d.games.iter().enumerate() {
            d.by_name.insert(g.name.clone(), i);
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
        for g in libretro {
            if let Some(serial) = &g.serial {
                for s in serial.split([',', '/']).map(str::trim).filter(|s| !s.is_empty()) {
                    d.serials.entry(s.to_ascii_uppercase()).or_default().push(SerialEntry {
                        name: g.name.clone(),
                        first_size: g.roms.first().map(|r| r.size),
                    });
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

    pub fn game(&self, name: &str) -> Option<&DatGame> {
        self.by_name.get(name).map(|&i| &self.games[i])
    }

    /// The Redump names libretro gives a serial (several: revisions,
    /// variants).
    pub fn serial_names(&self, serial: &str) -> impl Iterator<Item = &str> {
        self.serials
            .get(&serial.to_ascii_uppercase())
            .into_iter()
            .flatten()
            .map(|e| e.name.as_str())
    }

    /// Identifies a disc from its serial and file sizes. Returns a Redump
    /// name.
    pub fn identify(&self, serial: Option<&str>, sizes: &[u64]) -> Option<String> {
        let mut sorted = sizes.to_vec();
        sorted.sort_unstable();
        let size_matches = self.by_sizes.get(&sorted);
        if let Some(entries) = serial.and_then(|s| self.serials.get(&s.to_ascii_uppercase())) {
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
            return entries.first().map(|e| e.name.clone());
        }
        // No serial: only trust a unique size match.
        match size_matches.map(Vec::as_slice) {
            Some([i]) => Some(self.games[*i].name.clone()),
            _ => None,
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

/// Parses a Logiqx XML DAT (Redump's game and BIOS DATs: `game` or
/// `machine` entries).
pub fn parse_xml(xml: &str) -> anyhow::Result<Vec<DatGame>> {
    use quick_xml::XmlVersion;
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut games = Vec::new();
    let mut current: Option<DatGame> = None;
    let mut in_description = false;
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
    let tokens = tokenize(text);
    let mut games = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if tokens[i] == Token::Word("game".into()) && tokens.get(i + 1) == Some(&Token::Open) {
            let (block, next) = parse_block(&tokens, i + 2);
            i = next;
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
                                    _ => {}
                                }
                            }
                        }
                        g.roms.push(rom);
                    }
                    _ => {}
                }
            }
            games.push(g);
        } else {
            i += 1;
        }
    }
    games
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

/// The DATs in `dir`, as downloaded (`refresh`).
pub async fn load(dir: &Path) -> AllDats {
    AllDats {
        ps1: load_console(dir, Console::Ps1).await,
        ps2: load_console(dir, Console::Ps2).await,
    }
}

async fn load_console(dir: &Path, console: Console) -> Dats {
    let src = sources(console);
    let read = |name: &str| {
        let path = dir.join(name);
        async move { tokio::fs::read_to_string(path).await.ok() }
    };
    let (games, serials, bios) = (
        read(src.games_file).await,
        read(src.serials_file).await,
        read(src.bios_file).await,
    );
    let sbi = match src.sbi {
        Some((_, file)) => tokio::fs::read(dir.join(file)).await.ok(),
        None => None,
    };
    let cues = tokio::fs::read(dir.join(src.cues_file)).await.ok();
    let dats = tokio::task::spawn_blocking(move || {
        let games = games.map(|x| parse_xml(&x)).transpose().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "invalid cached Redump DAT");
            None
        });
        // XML; redump.org's were clrmamepro (a cache from before).
        let bios = bios.map(|s| parse_xml(&s).unwrap_or_else(|_| parse_clrmamepro(&s)));
        let mut dats = Dats::new(
            games.unwrap_or_default(),
            serials.map(|s| parse_clrmamepro(&s)).unwrap_or_default(),
            bios.unwrap_or_default(),
        );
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
        console = console.name(),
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
/// `force`: download them all. Returns whether any changed.
pub async fn refresh(http: &reqwest::Client, dir: &Path, force: bool) -> bool {
    let versions_path = dir.join("versions.json");
    let mut versions: HashMap<String, String> = tokio::fs::read(&versions_path)
        .await
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let unzip = |b: &[u8]| Ok(unzip_dat(b)?.into_bytes());
    let as_is = |b: &[u8]| Ok(b.to_vec());
    let mut changed = false;
    for console in [Console::Ps1, Console::Ps2] {
        let src = sources(console);
        let mut files: Vec<(&str, &str, &Process)> = vec![
            (src.games_file, src.games_url, &unzip),
            (src.serials_file, src.serials_url, &as_is),
            (src.bios_file, src.bios_url, &as_is),
            (src.cues_file, src.cues_url, &as_is),
        ];
        if let Some((url, file)) = src.sbi {
            files.push((file, url, &as_is));
        }
        for (file, url, process) in files {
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
        let dats = Dats::new(redump, libretro, bios);
        assert_eq!(
            dats.identify(Some("SLES-00049"), &[100, 7]).as_deref(),
            Some("Rayman (Europe) (En,Fr,De)")
        );
        assert_eq!(
            dats.identify(None, &[7, 100]).as_deref(),
            Some("Rayman (Europe) (En,Fr,De)")
        );
        assert!(dats.identify(None, &[1]).is_none());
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
        let dats = Dats::new(Vec::new(), Vec::new(), parse_xml(xml).unwrap());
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
        };
        let game = |name: &str, roms: Vec<DatRom>| DatGame {
            name: name.to_owned(),
            roms,
            ..Default::default()
        };
        let mut dats = Dats::new(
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
