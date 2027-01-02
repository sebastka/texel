//! Scanning the library directory for BIOS images and games.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use texel_disc::{Disc, FileReader, IsoError, Layout, ReadError, parse_cue};

use crate::images::{self, Cache, Virtual};
pub use crate::platform::Platform;
use crate::seen::Seen;
use crate::{headers, known_bios};
use serde::{Deserialize, Serialize};
use sha1::Digest;

/// A console Texel emulates (what a library holds may be of others:
/// `Platform`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Console {
    Ps1,
    Ps2,
}

impl From<Console> for texel_cards::Console {
    fn from(c: Console) -> Self {
        match c {
            Console::Ps1 => Self::Ps1,
            Console::Ps2 => Self::Ps2,
        }
    }
}

impl Console {
    pub fn name(self) -> &'static str {
        match self {
            Self::Ps1 => "PlayStation",
            Self::Ps2 => "PlayStation 2",
        }
    }
}

/// Where a console's BIOSes and games are: one directory or more each,
/// merged (see `scan`).
#[derive(Clone, Debug)]
pub struct Root {
    pub console: Platform,
    pub bios: Vec<PathBuf>,
    pub games: Vec<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Bios {
    pub id: String,
    pub console: Platform,
    /// The image, or the zip holding it.
    pub path: PathBuf,
    /// In a zip: the image's name in it.
    pub entry: Option<String>,
    /// Path relative to the library, for display.
    pub file: String,
    pub sha1: String,
    pub version: Option<String>,
    pub date: Option<String>,
    pub region: Cow<'static, str>,
    /// What a non-console BIOS comes from, e.g. "PSP firmware 6.60".
    pub variant: Option<Cow<'static, str>>,
    /// For OpenBIOS: the PCSX-Redux commit it was built from, when known.
    pub commit: Option<String>,
}

impl Bios {
    /// An open-source BIOS (OpenBIOS, OpenPS2BIOS: MIT, downloaded by the
    /// server from their public releases): what visitors may read.
    pub fn open_source(&self) -> bool {
        matches!(self.variant.as_deref(), Some("OpenBIOS" | "OpenPS2BIOS"))
    }
}

/// Build details of an OpenBIOS image, from the `SOURCE.md` that
/// `fetch-openbios.sh` writes next to it: build number, publication date
/// and commit. Only trusted when the SHA-256 it lists for the image matches.
fn openbios_source(path: &Path, rom: &[u8]) -> Option<(String, String, String)> {
    let text = std::fs::read_to_string(path.parent()?.join("SOURCE.md")).ok()?;
    let name = path.file_name()?.to_str()?;
    let sha256 = hex::encode(sha2::Sha256::digest(rom));
    let listed = text
        .lines()
        .find_map(|l| l.strip_prefix(&format!("- {name}: ")))
        .map(str::trim)?;
    if listed != sha256 {
        tracing::warn!(file = %path.display(), "SOURCE.md does not describe this OpenBIOS image");
        return None;
    }
    let after = |marker: &str| -> Option<&str> {
        let at = text.find(marker)? + marker.len();
        text[at..]
            .split(|c: char| c.is_whitespace() || c == ',' || c == ')')
            .next()
    };
    let build = after("dev build ")?.to_owned();
    let date = after("published on distrib.app on ")?.trim_end_matches('.').to_owned();
    let commit = after("commit: ")?.to_owned();
    let valid = build.bytes().all(|b| b.is_ascii_digit())
        && date.len() == 10
        && commit.len() == 40
        && commit.bytes().all(|b| b.is_ascii_hexdigit());
    valid.then_some((build, date, commit))
}

#[derive(Clone, Debug)]
pub struct GameFile {
    pub name: String,
    /// The file, or the CHD/PBP container of a virtual file.
    pub path: PathBuf,
    /// Relative path; `container#name` for virtual files.
    pub rel: String,
    pub size: u64,
    pub mtime: u64,
    /// A track or disc inside a compressed container.
    pub virt: Option<Virtual>,
}

impl GameFile {
    /// Changes with the file, whose address does not (ids come from paths):
    /// browsers keep its blocks for good under it.
    pub fn version(&self) -> String {
        format!("{:x}-{:x}", self.mtime, self.size)
    }
}

/// Reads bytes from a game file, plain or virtual. Blocking.
pub fn read_file(cache: &mut Cache, f: &GameFile, offset: u64, buf: &mut [u8]) -> anyhow::Result<()> {
    match &f.virt {
        Some(v) => cache.read(&f.path, v, offset, buf),
        None => {
            let mut file = File::open(&f.path)?;
            file.seek(SeekFrom::Start(offset))?;
            file.read_exact(buf)?;
            Ok(())
        }
    }
}

#[derive(Clone, Debug)]
pub struct Game {
    pub id: String,
    pub console: Platform,
    /// The CUE sheet or image, relative to the library.
    pub rel: String,
    pub files: Vec<GameFile>,
    pub cue: Option<String>,
    pub serial: Option<String>,
    pub volume_id: Option<String>,
    /// Why the disc could not be read, if it could not.
    pub error: Option<String>,
    /// Another console's disc (an error too, in a console's own library).
    pub other_console: bool,
    /// The SBI file of a disc protected by LibCrypt: its subchannel data.
    pub sbi: Option<SbiFile>,
    /// Pointers to the game's details, from its YAML file (see overrides.rs).
    pub overrides: Option<crate::overrides::Overrides>,
    /// Why that file was not used, when it is wrong.
    pub overrides_error: Option<String>,
    /// In a directory of Net Yaroze games: listed apart.
    pub net_yaroze: bool,
    /// A cartridge's CRC-32.
    pub crc: Option<u32>,
}

impl Game {
    /// A cartridge's CRC-32 and size.
    pub fn rom(&self) -> Option<(u32, u64)> {
        Some((self.crc?, self.files.first()?.size))
    }

    /// Whether its details are worth looking up by title (`name`: Redump's).
    /// Net Yaroze games' are not: "Pong" or "Snake" finds others.
    pub fn looked_up(&self, name: Option<&str>) -> bool {
        let pinned = |o: &crate::overrides::Overrides| o.pins_wiki() || o.igdb_slug().is_some();
        !self.net_yaroze || name.is_some() || self.overrides.as_ref().is_some_and(pinned)
    }

    /// See `is_converted`.
    pub fn converted(&self) -> bool {
        self.files.iter().any(|f| is_converted(&f.name))
    }

    /// Its file's name, without the extension; in a zip, the image's.
    pub(crate) fn file_stem(&self) -> String {
        let name = match (&self.cue, &self.files[..]) {
            (None, [file]) => file.name.as_str(),
            _ => self.rel.rsplit(['/', '#']).next().unwrap_or(&self.rel),
        };
        name.rsplit_once('.').map_or(name, |(stem, _)| stem).to_owned()
    }

    /// A name from the file system, used when no DAT knows the game.
    pub fn fallback_title(&self) -> String {
        let path = Path::new(&self.rel);
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(&self.rel);
        // `games/SLES-00049/disc.cue`: the directory is more telling.
        if matches!(
            stem.to_ascii_lowercase().as_str(),
            "disc" | "game" | "image" | "psx" | "main"
        ) && let Some(dir) = path.parent().and_then(Path::file_name).and_then(|d| d.to_str())
        {
            return dir.to_owned();
        }
        stem.to_owned()
    }
}

#[derive(Default)]
pub struct Library {
    pub bios: Vec<Bios>,
    /// Firmware other than BIOSes (the PS2's, the GameCube's disc drive's):
    /// listed, never booted.
    pub firmware: Vec<Firmware>,
    pub games: Vec<Game>,
    /// The directories that gave nothing because they could not be opened.
    pub unopened: Vec<Unopened>,
}

/// A directory of BIOSes or games that is not there, or that may not be
/// read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unopened {
    pub console: Platform,
    /// Of games, not of BIOSes.
    pub games: bool,
    pub dir: PathBuf,
    /// Not there, or not a directory; else it is there and not readable.
    pub missing: bool,
}

/// `dir`, when it cannot be opened (told in the log too).
fn unopened(console: Platform, games: bool, dir: &Path) -> Option<Unopened> {
    let error = std::fs::read_dir(dir).err()?;
    let what = if games { "game" } else { "BIOS" };
    tracing::warn!(console = console.name(), dir = %dir.display(), %error, "no {what} directory");
    Some(Unopened {
        console,
        games,
        dir: dir.to_owned(),
        missing: !dir.is_dir(),
    })
}

/// What a firmware that is no BIOS is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FirmwareKind {
    /// The PS2's DVD player, an arcade board's BIOS, the MechaCon's.
    Ps2(texel_ps2::bios::FirmwareKind),
    /// The GameCube's disc drive.
    GameCubeDrive,
}

impl FirmwareKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ps2(k) => k.as_str(),
            Self::GameCubeDrive => "gamecube-drive",
        }
    }

    pub fn console(self) -> Platform {
        match self {
            Self::Ps2(_) => Platform::Ps2,
            Self::GameCubeDrive => Platform::GameCube,
        }
    }
}

/// Firmware found with the BIOSes that is none.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Firmware {
    pub id: String,
    pub kind: FirmwareKind,
    /// Path relative to the library, for display.
    pub file: String,
    pub sha1: String,
    pub version: String,
    pub date: Option<String>,
}

/// An SBI file: a file, or an entry in a zip (Redump hands them out
/// zipped, and a zipped disc may carry its own).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SbiFile {
    File(PathBuf),
    Zipped { zip: PathBuf, entry: String },
}

impl SbiFile {
    /// Its content (a few KiB). Blocking.
    pub fn read(&self) -> anyhow::Result<Vec<u8>> {
        match self {
            Self::File(path) => Ok(std::fs::read(path)?),
            Self::Zipped { zip, entry } => {
                let mut archive = zip::ZipArchive::new(std::fs::File::open(zip)?)?;
                let mut f = archive.by_name(entry)?;
                let mut data = Vec::new();
                f.read_to_end(&mut data)?;
                Ok(data)
            }
        }
    }
}

impl Library {
    pub fn game(&self, id: &str) -> Option<&Game> {
        self.games.iter().find(|g| g.id == id)
    }

    pub fn bios(&self, id: &str) -> Option<&Bios> {
        self.bios.iter().find(|b| b.id == id)
    }
}

fn short_id(s: &str) -> String {
    hex::encode(&sha2::Sha256::digest(s.as_bytes())[..8])
}

/// A file's path as the library shows it: `games/SLES-00049/disc.chd`,
/// `bios/original/scph1002.bin`, `ps2/games/SLES-51999/disc.chd`, whatever
/// directory holds the games or the BIOSes (`kind`: "games", "bios",
/// "ps2/games"...). Game ids and verification hashes are keyed by it: they
/// do not change when the library moves.
pub(crate) fn rel_path(kind: &str, dir: &Path, path: &Path) -> String {
    let inner = path
        .strip_prefix(dir)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");
    format!("{kind}/{inner}")
}

/// Is a game in a directory named after the Net Yaroze (`net-yaroze`, `Net
/// Yaroze Games`...), its library's own directory included?
fn in_net_yaroze(dir: &Path, rel: &str) -> bool {
    let named = |name: &std::ffi::OsStr| {
        let name: String = name.to_string_lossy().chars().filter(|c| c.is_alphanumeric()).collect();
        name.to_lowercase().starts_with("netyaroze")
    };
    let inside = Path::new(rel).parent().into_iter().flat_map(Path::iter);
    dir.file_name().into_iter().chain(inside).any(named)
}

/// A file's size and date (as `GameFile::version`).
pub(crate) fn stamp(meta: &std::fs::Metadata) -> String {
    format!("{:x}-{:x}", mtime(meta), meta.len())
}

pub(crate) fn mtime(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

/// Scans the BIOS and game directories of each console. Blocking.
/// `index_dir`: where zipped images' seek indexes are kept (see `zipimage`).
///
/// A console's directories are merged: a game's path (and so its id, its
/// saves and its hash) is relative to its directory, whichever it is, so
/// games can move between directories. A game found at the same relative
/// path in two directories is taken from the first; a BIOS found twice
/// (the same content) is listed once.
/// `dats`: Redump's CUE sheets, for BIN files found without one.
/// `seen`: what the files were found to be before.
pub fn scan(roots: &[Root], index_dir: &Path, dats: &crate::dat::AllDats, seen: &Seen) -> Library {
    let mut lib = Library::default();
    let mut bios_seen = HashSet::new();
    let mut firmware_seen = HashSet::new();
    let mut games_seen: std::collections::HashMap<String, PathBuf> = std::collections::HashMap::new();
    for root in roots {
        for dir in &root.bios {
            if let Some(u) = unopened(root.console, false, dir) {
                lib.unopened.push(u);
                continue;
            }
            let (bios, firmware) = if root.console == Platform::Snes {
                // (Its chips' programs: by their names, as next to the games.)
                let mut files = Vec::new();
                walk(dir, &mut files, 0);
                (
                    crate::cartridge::roms_among(root.console, dir, &files, seen).1,
                    Vec::new(),
                )
            } else {
                scan_bios(root.console, dir, seen)
            };
            for b in bios {
                if bios_seen.insert(b.id.clone()) {
                    lib.bios.push(b);
                }
            }
            for f in firmware {
                if firmware_seen.insert(f.id.clone()) {
                    lib.firmware.push(f);
                }
            }
        }
        let first_game = lib.games.len();
        for dir in &root.games {
            if let Some(u) = unopened(root.console, true, dir) {
                lib.unopened.push(u);
                continue;
            }
            let found = if root.console.is_cartridge() {
                let mut files = Vec::new();
                walk(dir, &mut files, 0);
                let (games, bios) = crate::cartridge::roms_among(root.console, dir, &files, seen);
                for b in bios {
                    if bios_seen.insert(b.id.clone()) {
                        lib.bios.push(b);
                    }
                }
                games
            } else {
                scan_games(root.console, dir, index_dir, dats.get(root.console), seen)
            };
            for mut g in found {
                g.net_yaroze = in_net_yaroze(dir, &g.rel);
                let place = g.files.first().map(|f| f.path.clone()).unwrap_or_default();
                match games_seen.entry(g.id.clone()) {
                    std::collections::hash_map::Entry::Occupied(first) => tracing::warn!(
                        game = %g.rel,
                        kept = %first.get().display(),
                        ignored = %place.display(),
                        "the same game path in two library directories: the first is kept"
                    ),
                    std::collections::hash_map::Entry::Vacant(e) => {
                        e.insert(place);
                        lib.games.push(g);
                    }
                }
            }
        }
        // A game without a YAML file of its own: one named after its serial
        // (`SLES-01893.yaml`), anywhere in its console's game directories.
        if root.console.is_cartridge() {
            continue;
        }
        let by_serial = serial_yamls(&root.games);
        for g in &mut lib.games[first_game..] {
            if g.overrides.is_none()
                && g.overrides_error.is_none()
                && let Some(yaml) = g.serial.as_ref().and_then(|s| by_serial.get(s))
            {
                read_overrides(g, yaml);
            }
        }
    }
    lib.bios.sort_by(|a, b| a.file.cmp(&b.file));
    lib.firmware.sort_by(|a, b| a.file.cmp(&b.file));
    lib.games.sort_by(|a, b| a.rel.cmp(&b.rel));
    seen.save();
    lib
}

/// The BIOSes in `dir`, and the other firmware there.
fn scan_bios(console: Platform, dir: &Path, seen: &Seen) -> (Vec<Bios>, Vec<Firmware>) {
    // Any layout of subdirectories (original/, psxonpsp/, openbios/...):
    // BIOSes are identified by their content.
    let mut files = Vec::new();
    walk(dir, &mut files, 0);
    let (mut bios, mut firmware) = (Vec::new(), Vec::new());
    for path in files {
        let look = || match console {
            Platform::Ps1 => (ps1_bios_in(dir, &path), Vec::new()),
            Platform::Ps2 => ps2_bios_in(dir, &path),
            other => bios_in(other, dir, &path),
        };
        // What SOURCE.md says next to a file may change without it.
        let (b, f) = match path.metadata() {
            Ok(m) if !path.with_file_name("SOURCE.md").is_file() => {
                // ("3": raised as more is looked for in these files.)
                let key = format!("{} bios 3\n{}\n{}", console.name(), dir.display(), path.display());
                let found: Result<_, std::convert::Infallible> = seen.or_find(&key, &stamp(&m), || Ok(look()));
                let Ok(found) = found;
                found
            }
            _ => look(),
        };
        bios.extend(b);
        firmware.extend(f);
    }
    (bios, firmware)
}

/// The PlayStation's BIOSes in a file: itself, or in a zip.
fn ps1_bios_in(dir: &Path, file: &Path) -> Vec<Bios> {
    let mut out = Vec::new();
    for (path, entry, rom) in bios_candidates(file, &[512 * 1024]) {
        let shown = shown_path(&path, entry.as_deref());
        let Some(info) = texel_ps1::bios::identify(&rom) else {
            tracing::warn!(file = %shown, "not a PlayStation BIOS, ignored");
            continue;
        };
        let sha1 = hex::encode(sha1::Sha1::digest(&rom));
        let mut info = info;
        let mut commit = None;
        // SOURCE.md describes a file next to it, not one in a zip.
        if info.variant == Some("OpenBIOS")
            && entry.is_none()
            && let Some((build, date, hash)) = openbios_source(&path, &rom)
        {
            info.version = Some(format!("build {build}"));
            info.date = Some(date);
            commit = Some(hash);
        }
        out.push(Bios {
            console: Platform::Ps1,
            id: sha1[..16].to_owned(),
            file: rel_with_entry(rel_path("bios", dir, &path), entry.as_deref()),
            entry,
            path,
            sha1,
            version: info.version,
            date: info.date,
            region: info.region.as_str().into(),
            variant: info.variant.map(Cow::from),
            commit,
        });
    }
    out
}

/// The BIOSes in a file, for the consoles without an emulator: images of
/// the console's size, told by their SHA-1. Those nobody lists are kept,
/// as unknown dumps. And the GameCube's disc drive's firmware.
fn bios_in(platform: Platform, dir: &Path, file: &Path) -> (Vec<Bios>, Vec<Firmware>) {
    let (mut bios, mut firmware) = (Vec::new(), Vec::new());
    let Some(size) = known_bios::size(platform) else {
        return (bios, firmware);
    };
    let kind = format!("{}bios", platform.prefix());
    let sizes = [size, known_bios::GAMECUBE_DRIVE_SIZE];
    let sizes = if platform == Platform::GameCube {
        &sizes[..]
    } else {
        &sizes[..1]
    };
    for (path, entry, rom) in bios_candidates(file, sizes) {
        let sha1 = hex::encode(sha1::Sha1::digest(&rom));
        let id = sha1[..16].to_owned();
        let file = rel_with_entry(rel_path(&kind, dir, &path), entry.as_deref());
        if rom.len() as u64 != size {
            if let Some((version, date)) = known_bios::gamecube_drive(&rom, &sha1) {
                firmware.push(Firmware {
                    id,
                    kind: FirmwareKind::GameCubeDrive,
                    file,
                    sha1,
                    version: version.to_owned(),
                    date: date.map(str::to_owned),
                });
            }
            continue;
        }
        // (16 KiB is too common a size for anything else to be one.)
        let advance = platform == Platform::Gba;
        if advance && sha1 != known_bios::ADVANCE {
            continue;
        }
        let known = known_bios::find(platform, &sha1);
        bios.push(Bios {
            console: platform,
            id,
            file,
            entry,
            path,
            sha1,
            version: known.map(|k| k.version.to_owned()),
            date: known.and_then(|k| k.date).map(str::to_owned),
            region: known
                .map_or(if advance { "any" } else { "unknown" }, |k| k.region)
                .into(),
            variant: None,
            commit: None,
        });
    }
    (bios, firmware)
}

/// The PlayStation 2's BIOSes and other firmware in a file.
fn ps2_bios_in(dir: &Path, file: &Path) -> (Vec<Bios>, Vec<Firmware>) {
    use texel_ps2::bios::{BIOS_SIZE, MECHACON_SIZE};
    let mut out = Vec::new();
    let mut firmware = Vec::new();
    let sizes = [BIOS_SIZE as u64, BIOS_SIZE as u64 / 2, MECHACON_SIZE as u64];
    for (path, entry, rom) in bios_candidates(file, &sizes) {
        let Some(info) = texel_ps2::bios::identify(&rom) else {
            // The file's name: the MechaCon's firmware is known by it.
            let name = entry
                .as_deref()
                .or_else(|| path.file_name().and_then(|n| n.to_str()))
                .unwrap_or_default();
            match texel_ps2::bios::identify_firmware(&rom, name) {
                Some(f) => {
                    let sha1 = hex::encode(sha1::Sha1::digest(&rom));
                    firmware.push(Firmware {
                        id: sha1[..16].to_owned(),
                        kind: FirmwareKind::Ps2(f.kind),
                        file: rel_with_entry(rel_path("ps2/bios", dir, &path), entry.as_deref()),
                        sha1,
                        version: f.version,
                        date: f.date,
                    });
                }
                None if rom.len() == BIOS_SIZE => {
                    tracing::warn!(file = %shown_path(&path, entry.as_deref()), "not a PlayStation 2 BIOS, ignored");
                }
                None => {}
            }
            continue;
        };
        let sha1 = hex::encode(sha1::Sha1::digest(&rom));
        let open = if entry.is_none() {
            openps2bios_source(&path, &rom)
        } else {
            None
        };
        out.push(Bios {
            console: Platform::Ps2,
            id: sha1[..16].to_owned(),
            file: rel_with_entry(rel_path("ps2/bios", dir, &path), entry.as_deref()),
            entry,
            path,
            sha1,
            version: Some(info.version),
            date: Some(info.date),
            region: info.region.as_str().into(),
            variant: open.is_some().then_some("OpenPS2BIOS".into()),
            commit: open.flatten(),
        });
    }
    (out, firmware)
}

/// `file` if it is of one of `sizes` (bytes), or its entries of those sizes
/// if it is a zip: (file, entry in the zip, content), read one at
/// a time as the caller goes: a library's BIOSes (hundreds of 4 MiB PS2
/// images in a Redump set) are never all in memory together. Unreadable
/// zips are skipped.
fn bios_candidates(file: &Path, sizes: &[u64]) -> BiosCandidates {
    BiosCandidates {
        file: Some(file.to_owned()),
        sizes: sizes.to_vec(),
        zip: None,
    }
}

struct BiosCandidates {
    /// Not looked at yet.
    file: Option<PathBuf>,
    sizes: Vec<u64>,
    /// The zip being read: its path, and the next entry.
    zip: Option<(PathBuf, zip::ZipArchive<std::fs::File>, usize)>,
}

impl Iterator for BiosCandidates {
    type Item = (PathBuf, Option<String>, Vec<u8>);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((path, archive, next)) = &mut self.zip {
                while *next < archive.len() {
                    let k = *next;
                    *next += 1;
                    match zipped_of_size(archive, k, &self.sizes) {
                        Ok(Some((name, rom))) => return Some((path.clone(), Some(name), rom)),
                        Ok(None) => {}
                        Err(e) => {
                            tracing::warn!(file = %path.display(), error = %e, "unreadable zip, ignored");
                            break;
                        }
                    }
                }
                self.zip = None;
                continue;
            }
            let path = self.file.take()?;
            if extension(&path) == "zip" {
                match std::fs::File::open(&path)
                    .map_err(anyhow::Error::from)
                    .and_then(|f| Ok(zip::ZipArchive::new(f)?))
                {
                    Ok(archive) => self.zip = Some((path, archive, 0)),
                    Err(e) => tracing::warn!(file = %path.display(), error = %e, "unreadable zip, ignored"),
                }
                continue;
            }
            // `fs::metadata` follows symbolic links, unlike `DirEntry::metadata`.
            if !std::fs::metadata(&path).is_ok_and(|m| self.sizes.contains(&m.len())) {
                continue;
            }
            if let Ok(rom) = std::fs::read(&path) {
                return Some((path, None, rom));
            }
        }
    }
}

/// A zip's entry `k` if it is of one of `sizes` (bytes), decompressed:
/// (name, content).
fn zipped_of_size(
    archive: &mut zip::ZipArchive<std::fs::File>,
    k: usize,
    sizes: &[u64],
) -> anyhow::Result<Option<(String, Vec<u8>)>> {
    let mut f = archive.by_index(k)?;
    if f.is_dir() || !sizes.contains(&f.size()) {
        return Ok(None);
    }
    let name = f.name()?.into_owned();
    let mut rom = Vec::with_capacity(f.size() as usize);
    std::io::Read::read_to_end(&mut f, &mut rom)?;
    Ok(Some((name, rom)))
}

/// A BIOS image's content: the file, or its entry in a zip. Blocking.
pub fn read_bios(b: &Bios) -> anyhow::Result<Vec<u8>> {
    match &b.entry {
        None => Ok(std::fs::read(&b.path)?),
        Some(name) => {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&b.path)?)?;
            let mut f = archive.by_name(name)?;
            let mut rom = Vec::with_capacity(usize::try_from(f.size()).unwrap_or(0));
            std::io::Read::read_to_end(&mut f, &mut rom)?;
            Ok(rom)
        }
    }
}

fn shown_path(path: &Path, entry: Option<&str>) -> String {
    match entry {
        Some(name) => format!("{}#{name}", path.display()),
        None => path.display().to_string(),
    }
}

fn rel_with_entry(rel: String, entry: Option<&str>) -> String {
    match entry {
        Some(name) => format!("{rel}#{name}"),
        None => rel,
    }
}

/// Whether an image is the OpenPS2BIOS that `fetch-openbios.sh` installed,
/// from the `SOURCE.md` it writes next to it (only trusted when the SHA-256
/// it lists matches), and then its commit, when known. The ROM itself does
/// not name it.
fn openps2bios_source(path: &Path, rom: &[u8]) -> Option<Option<String>> {
    let text = std::fs::read_to_string(path.parent()?.join("SOURCE.md")).ok()?;
    if text.lines().next()?.trim() != "# OpenPS2BIOS" {
        return None;
    }
    let name = path.file_name()?.to_str()?;
    let sha256 = hex::encode(sha2::Sha256::digest(rom));
    let listed = text
        .lines()
        .find_map(|l| l.strip_prefix(&format!("- {name}: ")))?
        .trim();
    if listed != sha256 {
        tracing::warn!(file = %path.display(), "SOURCE.md does not describe this OpenPS2BIOS image");
        return None;
    }
    let commit = text
        .lines()
        .find_map(|l| l.strip_prefix("- Commit: "))
        .map(|c| c.trim().to_owned());
    Some(commit)
}

/// Reads a game's pointers to its details (see `overrides`).
fn read_overrides(game: &mut Game, yaml: &Path) {
    let Ok(text) = std::fs::read_to_string(yaml) else {
        return;
    };
    match crate::overrides::Overrides::parse(&text) {
        Ok(o) => game.overrides = Some(o),
        Err(e) => {
            tracing::warn!(file = %yaml.display(), error = %e, "ignoring a game's YAML file");
            game.overrides_error = Some(e);
        }
    }
}

/// The YAML files named after a serial (`SLES-01893.yaml`, or as the disc
/// writes it, `SLES_018.93.yaml`; any case) under `dirs`: serial → file.
/// Two for one serial: the first by path, with a warning.
fn serial_yamls(dirs: &[PathBuf]) -> std::collections::HashMap<String, PathBuf> {
    let mut files = Vec::new();
    for dir in dirs {
        walk(dir, &mut files, 0);
    }
    files.sort();
    let mut out: std::collections::HashMap<String, PathBuf> = std::collections::HashMap::new();
    for path in files {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some((stem, ext)) = name.rsplit_once('.') else {
            continue;
        };
        if !ext.eq_ignore_ascii_case("yaml") {
            continue;
        }
        let Some(serial) = texel_disc::serial_from_boot_path(stem) else {
            continue;
        };
        match out.entry(serial) {
            std::collections::hash_map::Entry::Occupied(first) => tracing::warn!(
                kept = %first.get().display(),
                ignored = %path.display(),
                "two YAML files for one serial: the first is kept"
            ),
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(path);
            }
        }
    }
    out
}

/// Directory levels followed, which also stops symbolic link cycles.
const MAX_DEPTH: usize = 16;

fn walk(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        // Follows symbolic links (to files and directories).
        match std::fs::metadata(&path) {
            Ok(m) if m.is_dir() => walk(&path, out, depth + 1),
            Ok(m) if m.is_file() => out.push(path),
            _ => {}
        }
    }
}

pub(crate) fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Finds a file named in a CUE sheet, case-insensitively.
fn resolve(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    let lower = name.to_ascii_lowercase();
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().to_ascii_lowercase() == lower)
        .map(|e| e.path())
}

fn scan_games(console: Platform, dir: &Path, index_dir: &Path, dats: &crate::dat::Dats, seen: &Seen) -> Vec<Game> {
    let mut files = Vec::new();
    walk(dir, &mut files, 0);
    games_among(console, dir, &files, index_dir, dats, seen)
}

/// The games of one image (a CUE sheet, a BIN file and its siblings, a
/// CHD, a zip...), in no library. Blocking.
pub fn open_file(console: impl Into<Platform>, path: &Path, index_dir: &Path, dats: &crate::dat::AllDats) -> Vec<Game> {
    let console = console.into();
    let dir = path.parent().unwrap_or(Path::new("/"));
    let mut files = vec![path.to_owned()];
    if extension(path) == "bin"
        && let Ok(siblings) = std::fs::read_dir(dir)
    {
        // A disc's other tracks.
        files.extend(
            siblings
                .flatten()
                .map(|e| e.path())
                .filter(|p| p != path && extension(p) == "bin"),
        );
        files.sort();
    }
    let mut games = games_among(console, dir, &files, index_dir, dats.get(console), &Seen::default());
    games.retain(|g| g.files.is_empty() || extension(path) == "cue" || g.files.iter().any(|f| f.path == path));
    games
}

/// The games `files`, in `dir`, make.
fn games_among(
    console: Platform,
    dir: &Path,
    files: &[PathBuf],
    index_dir: &Path,
    dats: &crate::dat::Dats,
    seen: &Seen,
) -> Vec<Game> {
    let kind = format!("{}games", console.prefix());
    let kind = kind.as_str();
    let mut used: HashSet<PathBuf> = HashSet::new();
    // With their layouts: the discs are read after, several at once.
    let mut games: Vec<(Game, Option<Layout>)> = Vec::new();
    for cue in files.iter().filter(|p| extension(p) == "cue") {
        let Ok(text) = std::fs::read_to_string(cue) else {
            continue;
        };
        let base = cue.parent().unwrap_or(dir);
        let layout = parse_cue(&text, |name| {
            resolve(base, name).and_then(|p| p.metadata().ok()).map(|m| m.len())
        });
        let rel = rel_path(kind, dir, cue);
        match layout {
            Ok(layout) => {
                let game_files: Vec<GameFile> = layout
                    .files
                    .iter()
                    .filter_map(|name| {
                        let path = resolve(base, name)?;
                        let meta = path.metadata().ok()?;
                        used.insert(path.clone());
                        Some(GameFile {
                            name: name.clone(),
                            rel: rel_path(kind, dir, &path),
                            path,
                            size: meta.len(),
                            mtime: mtime(&meta),
                            virt: None,
                        })
                    })
                    .collect();
                games.push((make_game(console, rel, Some(text), game_files), Some(layout)));
            }
            Err(e) => {
                tracing::warn!(cue = %cue.display(), error = %e, "invalid CUE sheet, ignored");
            }
        }
    }
    // BIN files without a CUE sheet: Redump's, when they are a game's
    // tracks (by their names, else their sizes; see `Dats::match_cues`).
    // Keyed by the first track's path, as that file alone was before.
    let mut loose: std::collections::BTreeMap<&Path, Vec<&PathBuf>> = std::collections::BTreeMap::new();
    for path in files.iter().filter(|p| extension(p) == "bin" && !used.contains(*p)) {
        loose.entry(path.parent().unwrap_or(dir)).or_default().push(path);
    }
    for paths in loose.values() {
        let found: Vec<(String, u64, std::fs::Metadata)> = paths
            .iter()
            .filter_map(|p| {
                let meta = p.metadata().ok()?;
                Some((p.file_name()?.to_string_lossy().into_owned(), meta.len(), meta))
            })
            .collect();
        let named: Vec<(String, u64)> = found.iter().map(|(n, s, _)| (n.clone(), *s)).collect();
        for m in dats.match_cues(&named) {
            let game_files: Vec<GameFile> = m
                .files
                .iter()
                .map(|&k| {
                    let path = paths[k].clone();
                    used.insert(path.clone());
                    GameFile {
                        name: found[k].0.clone(),
                        rel: rel_path(kind, dir, &path),
                        path,
                        size: found[k].1,
                        mtime: mtime(&found[k].2),
                        virt: None,
                    }
                })
                .collect();
            let sizes: std::collections::HashMap<&str, u64> =
                game_files.iter().map(|f| (f.name.as_str(), f.size)).collect();
            match parse_cue(&m.cue, |n| sizes.get(n).copied()) {
                Ok(layout) => {
                    let rel = game_files[0].rel.clone();
                    games.push((make_game(console, rel, Some(m.cue), game_files), Some(layout)));
                }
                Err(e) => tracing::warn!(game = %m.name, error = %e, "Redump's CUE sheet does not fit, ignored"),
            }
        }
    }
    for path in files.iter().filter(|p| console.is_image(&extension(p))) {
        if used.contains(path) || extension(path) == "exe" && !is_program(path) {
            continue;
        }
        let Ok(meta) = path.metadata() else { continue };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let layout = Layout::single_file(&name, meta.len());
        if layout.is_none() && !is_converted(&name) {
            continue;
        }
        let rel = rel_path(kind, dir, path);
        let file = GameFile {
            name,
            rel: rel.clone(),
            path: path.clone(),
            size: meta.len(),
            mtime: mtime(&meta),
            virt: None,
        };
        games.push((make_game(console, rel, None, vec![file]), layout));
    }
    // Compressed containers: their tracks become virtual files.
    // (PBPs: the PlayStation's; a PSP's hold its downloads, not discs.)
    let container = |p: &&PathBuf| match extension(p).as_str() {
        "chd" => true,
        "pbp" => console.console().is_some(),
        _ => false,
    };
    for path in files.iter().filter(container) {
        let Ok(meta) = path.metadata() else { continue };
        let rel = rel_path(kind, dir, path);
        let opened = seen.or_find(&format!("image\n{}", path.display()), &stamp(&meta), || {
            if extension(path) == "chd" {
                images::open_chd(path).map(|o| vec![o])
            } else {
                images::open_pbp(path)
            }
        });
        let discs = match opened {
            Ok(d) => d,
            // Known, and not playable: listed, with why (its page says).
            Err(e) if e.downcast_ref::<images::Refused>().is_some() => {
                tracing::info!(file = %path.display(), why = %e, "listed, not playable");
                let mut game = make_game(console, rel, None, Vec::new());
                game.error = Some(e.to_string());
                games.push((game, None));
                continue;
            }
            Err(e) => {
                tracing::warn!(file = %path.display(), error = %e, "unreadable image, ignored");
                continue;
            }
        };
        let multi = discs.len() > 1;
        for (i, disc) in discs.into_iter().enumerate() {
            let game_rel = if multi {
                format!("{rel}#disc{}", i + 1)
            } else {
                rel.clone()
            };
            let game_files: Vec<GameFile> = disc
                .files
                .into_iter()
                .map(|(name, v)| GameFile {
                    rel: format!("{rel}#{name}"),
                    name,
                    path: path.clone(),
                    size: v.size(),
                    mtime: mtime(&meta),
                    virt: Some(v),
                })
                .collect();
            let sizes: std::collections::HashMap<String, u64> =
                game_files.iter().map(|f| (f.name.clone(), f.size)).collect();
            match parse_cue(&disc.cue, |n| sizes.get(n).copied()) {
                Ok(layout) => games.push((make_game(console, game_rel, Some(disc.cue), game_files), Some(layout))),
                Err(e) => tracing::warn!(file = %path.display(), error = %e, "bad generated CUE sheet"),
            }
        }
    }
    // Zips: their images (with their CUE sheets, if any) become virtual
    // files, read without unpacking the zip.
    for path in files.iter().filter(|p| extension(p) == "zip") {
        let Ok(meta) = path.metadata() else { continue };
        let rel = rel_path(kind, dir, path);
        let key = format!("zip\n{}\n{}", index_dir.display(), path.display());
        let listing = match seen.or_find(&key, &stamp(&meta), || crate::zipimage::list(path, index_dir)) {
            Ok(l) => l,
            Err(e) => {
                tracing::warn!(file = %path.display(), error = %e, "unreadable zip, ignored");
                continue;
            }
        };
        let file_of = |name: &str, entry: &crate::zipimage::ZipEntry| GameFile {
            name: name.to_owned(),
            rel: format!("{rel}#{name}"),
            path: path.clone(),
            size: entry.size,
            mtime: mtime(&meta),
            virt: Some(images::Virtual::Zip(entry.clone())),
        };
        let find = |name: &str| listing.images.iter().find(|(n, _)| n.eq_ignore_ascii_case(name));
        let mut found = Vec::new();
        let mut used_entries: HashSet<String> = HashSet::new();
        for (cue_name, text) in &listing.cues {
            match parse_cue(text, |n| find(n).map(|(_, e)| e.size)) {
                Ok(layout) => {
                    let game_files: Vec<GameFile> = layout
                        .files
                        .iter()
                        .filter_map(|n| {
                            let (name, entry) = find(n)?;
                            used_entries.insert(name.clone());
                            Some(GameFile {
                                name: n.clone(),
                                ..file_of(name, entry)
                            })
                        })
                        .collect();
                    found.push((cue_name.clone(), Some(text.clone()), Some(layout), game_files));
                }
                Err(e) => {
                    tracing::warn!(file = %path.display(), cue = %cue_name, error = %e, "invalid CUE sheet in a zip, ignored")
                }
            }
        }
        // BIN files without a CUE sheet: Redump's, as for files.
        let loose: Vec<&(String, crate::zipimage::ZipEntry)> = listing
            .images
            .iter()
            .filter(|(n, _)| !used_entries.contains(n) && n.to_ascii_lowercase().ends_with(".bin"))
            .collect();
        let named: Vec<(String, u64)> = loose.iter().map(|(n, e)| (n.clone(), e.size)).collect();
        for m in dats.match_cues(&named) {
            let game_files: Vec<GameFile> = m
                .files
                .iter()
                .map(|&k| {
                    let (name, entry) = loose[k];
                    used_entries.insert(name.clone());
                    file_of(name, entry)
                })
                .collect();
            let sizes: std::collections::HashMap<&str, u64> =
                game_files.iter().map(|f| (f.name.as_str(), f.size)).collect();
            match parse_cue(&m.cue, |n| sizes.get(n).copied()) {
                Ok(layout) => found.push((format!("{}.cue", m.name), Some(m.cue.clone()), Some(layout), game_files)),
                Err(e) => tracing::warn!(game = %m.name, error = %e, "Redump's CUE sheet does not fit, ignored"),
            }
        }
        for (name, entry) in &listing.images {
            if used_entries.contains(name) || !console.is_image(&extension(Path::new(name))) {
                continue;
            }
            if let Some(layout) = Layout::single_file(name, entry.size) {
                found.push((name.clone(), None, Some(layout), vec![file_of(name, entry)]));
            }
        }
        for (name, entry) in &listing.others {
            if console.is_image(&extension(Path::new(name))) {
                let layout = Layout::single_file(name, entry.size).filter(|_| !is_converted(name));
                found.push((name.clone(), None, layout, vec![file_of(name, entry)]));
            }
        }
        let multi = found.len() > 1;
        for (name, cue, layout, game_files) in found {
            let game_rel = if multi { format!("{rel}#{name}") } else { rel.clone() };
            let mut game = make_game(console, game_rel, cue, game_files);
            // Its own SBI file in the zip: named like its CUE sheet or
            // image, or the zip's only one when it holds one disc. One next
            // to the zip still comes first (below).
            let stem = |n: &str| n.rsplit_once('.').map_or(n, |(s, _)| s).to_ascii_lowercase();
            let own = listing
                .sbis
                .iter()
                .find(|(s, _)| stem(s) == stem(&name))
                .or_else(|| (!multi && listing.sbis.len() == 1).then(|| &listing.sbis[0]));
            if let Some((_, entry)) = own {
                game.sbi = Some(SbiFile::Zipped {
                    zip: path.clone(),
                    entry: entry.clone(),
                });
            }
            games.push((game, layout));
        }
    }
    let mut games = read_discs(games, seen);
    // A protected disc's subchannel data, named like its image:
    // `disc.chd` → `disc.sbi`, `Game (Europe).cue` → `Game (Europe).sbi`.
    for game in games.iter_mut().filter(|g| !g.rel.contains('#')) {
        let image = dir.join(
            game.rel
                .strip_prefix(kind)
                .and_then(|r| r.strip_prefix('/'))
                .unwrap_or(&game.rel),
        );
        let sbi = image.with_extension("sbi");
        if sbi.is_file() {
            game.sbi = Some(SbiFile::File(sbi));
        }
        // Pointers to its details, when they are not found automatically
        // (else by its serial: `scan`).
        let yaml = image.with_extension("yaml");
        if yaml.is_file() {
            read_overrides(game, &yaml);
        }
    }
    games
}

/// Whether a file is a PlayStation program (Windows' are `.exe` too).
fn is_program(path: &Path) -> bool {
    let mut start = [0; 8];
    File::open(path).is_ok_and(|mut f| f.read_exact(&mut start).is_ok()) && texel_disc::is_program(&start)
}

/// Reads a game's files for the disc layer, plain or virtual.
struct Files<'a> {
    files: Cow<'a, [GameFile]>,
    cache: Cache,
}

impl FileReader for Files<'_> {
    fn read_at(&mut self, file: usize, offset: u64, buf: &mut [u8]) -> Result<(), ReadError> {
        let f = self
            .files
            .get(file)
            .ok_or_else(|| ReadError::Io("no such file".into()))?;
        read_file(&mut self.cache, f, offset, buf).map_err(|e| ReadError::Io(e.to_string()))
    }
}

/// How a game's image files make up its disc.
fn layout_of(game: &Game) -> anyhow::Result<Layout> {
    let sizes = |n: &str| game.files.iter().find(|f| f.name == n).map(|f| f.size);
    match &game.cue {
        Some(cue) => Ok(parse_cue(cue, sizes)?),
        None => {
            let f = game.files.first().ok_or_else(|| anyhow::anyhow!("no image file"))?;
            Layout::single_file(&f.name, f.size).ok_or_else(|| anyhow::anyhow!("not a disc image"))
        }
    }
}

/// DuckStation's hash of a game's build (`texel_disc::build_hash`): reads
/// the disc, for a request, not the scan.
pub fn build_hash(game: &Game) -> anyhow::Result<String> {
    let mut disc = Disc::new(
        layout_of(game)?,
        Files {
            files: Cow::Borrowed(&game.files),
            cache: Cache::scanning(),
        },
    );
    Ok(texel_disc::build_hash(&mut disc)?)
}

/// A game's disc, for the emulator's drive.
pub(crate) fn drive_disc(game: &Game) -> anyhow::Result<texel_ps1::DiscImage> {
    let reader = Files {
        files: Cow::Owned(game.files.clone()),
        cache: Cache::default(),
    };
    Ok(Disc::new(layout_of(game)?, Box::new(reader)))
}

/// A game before its disc is read (`read_disc`).
pub(crate) fn make_game(console: Platform, rel: String, cue: Option<String>, files: Vec<GameFile>) -> Game {
    Game {
        id: short_id(&rel),
        console,
        rel,
        cue,
        serial: None,
        volume_id: None,
        error: None,
        other_console: false,
        sbi: None,
        overrides: None,
        overrides_error: None,
        net_yaroze: false,
        crc: None,
        files,
    }
}

/// Discs read at once: most take milliseconds, but a zipped one may have to
/// be decompressed a long way.
const AT_ONCE: usize = 4;

/// Reads the discs of the games with a layout.
fn read_discs(games: Vec<(Game, Option<Layout>)>, seen: &Seen) -> Vec<Game> {
    let (mut games, layouts): (Vec<Game>, Vec<Option<Layout>>) = games.into_iter().unzip();
    seen.to_read(games.len());
    let left = std::sync::Mutex::new(games.iter_mut().zip(layouts));
    let next = || left.lock().ok().and_then(|mut l| l.next());
    std::thread::scope(|s| {
        for _ in 0..AT_ONCE {
            s.spawn(|| {
                while let Some((game, layout)) = next() {
                    if layout.is_some() || game.converted() {
                        read_disc(game, layout, seen);
                    }
                    seen.one_read();
                }
            });
        }
    });
    games
}

/// What a disc says of itself.
#[derive(Serialize, Deserialize)]
struct Inside {
    serial: Option<String>,
    volume_id: Option<String>,
    console: Option<Platform>,
    /// Why it is no console's disc.
    error: Option<String>,
}

/// Reads whose a game's disc is, and its serial.
/// (`layout`: none for a converted image, whose sectors are not read.)
fn read_disc(game: &mut Game, layout: Option<Layout>, seen: &Seen) {
    if layout.as_ref().is_some_and(|l| game.files.len() != l.files.len()) {
        game.error = Some("some image files are missing".into());
        return;
    }
    let mut key = String::from("disc");
    let mut stamp = String::new();
    for f in &game.files {
        key.extend(["\n", &f.path.to_string_lossy(), "#", &f.name]);
        stamp.extend([&f.version(), "\n"]);
    }
    // (The sheet says where the data is.)
    stamp += &short_id(game.cue.as_deref().unwrap_or_default());
    let read = || {
        let Some(layout) = layout.filter(|_| game.console != Platform::GameCube) else {
            return read_gamecube(&game.files);
        };
        let mut disc = Disc::new(
            layout,
            Files {
                files: Cow::Borrowed(&game.files),
                // Reading SYSTEM.CNF: zipped images are not indexed for that.
                cache: Cache::scanning(),
            },
        );
        if game.console.console().is_none() {
            return read_label(game.console, &mut disc);
        }
        match texel_disc::read_system_cnf(&mut disc) {
            Ok(cnf) => Ok(Inside {
                serial: cnf.serial,
                volume_id: Some(cnf.volume_id).filter(|v| !v.is_empty()),
                console: Some(if cnf.ps2 { Platform::Ps2 } else { Platform::Ps1 }),
                error: None,
            }),
            // It may be read next time.
            Err(e @ IsoError::Read(ReadError::Io(_))) => Err(e.to_string()),
            Err(e) => Ok(Inside {
                serial: None,
                volume_id: None,
                console: None,
                error: Some(e.to_string()),
            }),
        }
    };
    let (own, error) = (game.console, |e: String| {
        format!("not a {} disc: {e}", game.console.name())
    });
    match seen.or_find(&key, &stamp, read) {
        Err(e) => game.error = Some(error(e)),
        Ok(Inside { error: Some(e), .. }) => game.error = Some(error(e)),
        Ok(inside) => {
            game.serial = inside.serial;
            game.volume_id = inside.volume_id;
            if let Some(found) = inside.console.filter(|c| *c != own) {
                game.other_console = true;
                game.error = Some(format!("a {} disc, in the {} library", found.name(), own.name()));
            }
        }
    }
}

/// What the disc of a console without an emulator says of itself. An error
/// here may pass (a file that could not be read).
fn read_label(platform: Platform, disc: &mut Disc<Files<'_>>) -> Result<Inside, String> {
    let found = match platform {
        Platform::Psp => headers::psp(disc),
        Platform::Saturn | Platform::Dreamcast => sega_label(platform, disc),
        other => Err(IsoError::NotFound(other.name().to_owned())),
    };
    match found {
        Ok(label) => Ok(labelled(platform, label)),
        Err(e @ IsoError::Read(ReadError::Io(_))) => Err(e.to_string()),
        Err(e) => Ok(unknown(e.to_string())),
    }
}

/// A Sega disc's header: at the start of a data track (the Saturn's first
/// track; the Dreamcast's third, where its high-density area starts).
fn sega_label(platform: Platform, disc: &mut Disc<Files<'_>>) -> Result<headers::Label, IsoError> {
    let starts: Vec<u32> = disc
        .layout
        .tracks
        .iter()
        .filter(|t| !t.mode.is_audio())
        .map(|t| t.start)
        .collect();
    let mut sector = [0; texel_disc::DATA_SECTOR_SIZE];
    for lba in starts {
        disc.read_data(lba, &mut sector)?;
        let label = match platform {
            Platform::Saturn => headers::saturn(&sector),
            _ => headers::dreamcast(&sector),
        };
        if let Some(label) = label {
            return Ok(label);
        }
    }
    Err(IsoError::NotFound(format!("{}'s header", platform.name())))
}

/// A GameCube image, plain or converted.
fn read_gamecube(files: &[GameFile]) -> Result<Inside, String> {
    let Some(file) = files.first() else {
        return Ok(unknown("no image file".into()));
    };
    let mut start = vec![0; headers::GAMECUBE_START.min(usize::try_from(file.size).unwrap_or(usize::MAX))];
    read_file(&mut Cache::scanning(), file, 0, &mut start).map_err(|e| e.to_string())?;
    Ok(match headers::gamecube(&start) {
        Some(label) => labelled(Platform::GameCube, label),
        None => unknown("no GameCube header".into()),
    })
}

fn labelled(platform: Platform, label: headers::Label) -> Inside {
    Inside {
        serial: label.serial,
        volume_id: label.title,
        console: Some(platform),
        error: None,
    }
}

fn unknown(error: String) -> Inside {
    Inside {
        serial: None,
        volume_id: None,
        console: None,
        error: Some(error),
    }
}

/// Whether an image is converted: a format that keeps a disc's files, not
/// its bytes as they were (Dolphin's RVZ and WIA). Not read further than its
/// header, nor checked against Redump.
fn is_converted(name: &str) -> bool {
    matches!(extension(Path::new(name)).as_str(), "rvz" | "wia")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn net_yaroze_games_are_told_by_their_directory() {
        for (dir, rel, is) in [
            ("/ps1/net-yaroze", "games/Terra Incognita.exe", true),
            ("/ps1/Net Yaroze Games/", "games/Down.exe", true),
            ("/ps1/games", "games/Net_Yaroze/Down.exe", true),
            ("/ps1/games", "games/homebrew/net yaroze/Down/game.iso", true),
            ("/ps1/games", "games/Tekken 3/disc.cue", false),
            // A file's name says nothing, nor what holds the library.
            ("/ps1/games", "games/Net Yaroze.exe", false),
            ("/net-yaroze/games", "games/Down.exe", false),
        ] {
            assert_eq!(in_net_yaroze(Path::new(dir), rel), is, "{dir} {rel}");
        }
    }

    #[test]
    fn directories_merge_the_first_kept() {
        let base = std::env::temp_dir().join(format!("texel-dirs-{}", std::process::id()));
        let (one, two) = (base.join("one"), base.join("two"));
        for d in [&one, &two] {
            std::fs::create_dir_all(d.join("Game")).unwrap();
            std::fs::write(d.join("Game/game.iso"), vec![0u8; 2048 * 16]).unwrap();
        }
        std::fs::write(two.join("other.iso"), vec![0u8; 2048 * 16]).unwrap();
        let root = Root {
            console: Platform::Ps1,
            bios: Vec::new(),
            games: vec![one.clone(), two.clone()],
        };
        let lib = scan(
            &[root],
            &base.join("index"),
            &crate::dat::AllDats::default(),
            &Seen::default(),
        );
        let mut found: Vec<(&str, &Path)> = lib
            .games
            .iter()
            .map(|g| (g.rel.as_str(), g.files[0].path.parent().unwrap()))
            .collect();
        found.sort();
        assert_eq!(
            found,
            [
                ("games/Game/game.iso", one.join("Game").as_path()),
                ("games/other.iso", two.as_path())
            ]
        );
        // The same ids as with one directory: paths relative to theirs.
        assert_eq!(
            lib.games.iter().find(|g| g.rel == "games/other.iso").unwrap().id,
            short_id("games/other.iso")
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn directories_that_cannot_be_opened_are_told() {
        let base = std::env::temp_dir().join(format!("texel-unopened-{}", std::process::id()));
        let here = base.join("here");
        std::fs::create_dir_all(&here).unwrap();
        std::fs::write(here.join("game.iso"), vec![0u8; 2048 * 16]).unwrap();
        std::fs::write(base.join("file"), b"").unwrap();
        let roots = [
            Root {
                console: Platform::Ps1,
                bios: vec![base.join("bios"), here.clone()],
                games: vec![base.join("moved"), here],
            },
            Root {
                console: Platform::Gba,
                bios: Vec::new(),
                games: vec![base.join("file")],
            },
        ];
        let lib = scan(&roots, &base.join("index"), &Default::default(), &Seen::default());
        let of = |console, games, dir: &str| Unopened {
            console,
            games,
            dir: base.join(dir),
            missing: true,
        };
        assert_eq!(
            lib.unopened,
            [
                of(Platform::Ps1, false, "bios"),
                of(Platform::Ps1, true, "moved"),
                of(Platform::Gba, true, "file"),
            ]
        );
        // The others are read all the same.
        assert_eq!(lib.games.len(), 1);
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// A PlayStation Store PBP is listed, not playable, with why; a file
    /// that is not a PBP at all is left out.
    #[test]
    fn store_pbps_are_listed_with_why() {
        let base = std::env::temp_dir().join(format!("texel-storepbp-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let mut pbp = vec![0u8; 0x28];
        pbp[..4].copy_from_slice(b"\0PBP");
        pbp[36..40].copy_from_slice(&0x28u32.to_le_bytes());
        let mut img = vec![0xA5u8; 0x10_0000];
        img[..12].copy_from_slice(b"PSISOIMG0000");
        pbp.extend(img);
        std::fs::write(base.join("Store Game.pbp"), pbp).unwrap();
        std::fs::write(base.join("broken.pbp"), b"not a PBP").unwrap();
        let root = Root {
            console: Platform::Ps1,
            bios: Vec::new(),
            games: vec![base.clone()],
        };
        let lib = scan(
            &[root],
            &base.join("index"),
            &crate::dat::AllDats::default(),
            &Seen::default(),
        );
        assert_eq!(lib.games.len(), 1);
        let g = &lib.games[0];
        assert_eq!(g.rel, "games/Store Game.pbp");
        assert!(g.files.is_empty());
        assert_eq!(g.error.as_deref(), Some(images::STORE_PBP));
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// PlayStation programs are games, loose or zipped; Windows' are not,
    /// nor are any in the PS2's library.
    #[test]
    fn programs_are_games() {
        use std::io::Write;
        let base = std::env::temp_dir().join(format!("texel-programs-{}", std::process::id()));
        let games = base.join("games");
        std::fs::create_dir_all(games.join("Some Yaroze Game")).unwrap();
        let program = |to: u32| {
            let mut exe = vec![0u8; 5000];
            exe[..8].copy_from_slice(b"PS-X EXE");
            exe[0x18..0x1c].copy_from_slice(&to.to_le_bytes());
            exe[0x1c..0x20].copy_from_slice(&2048u32.to_le_bytes());
            exe
        };
        std::fs::write(games.join("Some Yaroze Game/psx.exe"), program(0x8001_0000)).unwrap();
        std::fs::write(games.join("Too High.EXE"), program(0x801f_ff00)).unwrap();
        std::fs::write(games.join("setup.exe"), [b"MZ".as_slice(), &[0; 5000]].concat()).unwrap();
        let mut zip = zip::ZipWriter::new(File::create(games.join("Zipped Game.zip")).unwrap());
        zip.start_file("main.exe", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&program(0x8001_0000)).unwrap();
        zip.finish().unwrap();
        let scanned = |console| {
            let root = Root {
                console,
                bios: Vec::new(),
                games: vec![games.clone()],
            };
            let mut lib = scan(
                &[root],
                &base.join("index"),
                &crate::dat::AllDats::default(),
                &Seen::default(),
            );
            lib.games.sort_by(|a, b| a.rel.cmp(&b.rel));
            lib.games
        };
        let found = scanned(Platform::Ps1);
        let listed: Vec<(String, bool)> = found.iter().map(|g| (g.fallback_title(), g.error.is_none())).collect();
        assert_eq!(
            listed,
            [
                ("Some Yaroze Game".to_owned(), true),
                ("Too High".to_owned(), false),
                ("Zipped Game".to_owned(), true)
            ]
        );
        assert!(found[1].error.as_deref().unwrap().contains("does not fit"));
        assert!(
            !scanned(Platform::Ps2)
                .iter()
                .any(|g| g.rel.to_lowercase().ends_with(".exe"))
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn zipped_sbi_files() {
        use std::io::Write;
        let base = std::env::temp_dir().join(format!("texel-zipsbi-{}", std::process::id()));
        let games = base.join("games");
        std::fs::create_dir_all(&games).unwrap();
        let zip_of = |path: &Path, files: &[(&str, &[u8])]| {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
            for (name, data) in files {
                zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(data).unwrap();
            }
            zip.finish().unwrap();
        };
        // A zipped disc with its own: a CUE sheet, its BIN, its SBI.
        let bin = vec![0u8; 2352 * 16];
        zip_of(
            &games.join("Game (Europe).zip"),
            &[
                (
                    "Game (Europe).cue",
                    b"FILE \"Game (Europe).bin\" BINARY\n  TRACK 01 MODE2/2352\n    INDEX 01 00:00:00\n",
                ),
                ("Game (Europe).bin", &bin),
                ("Game (Europe).sbi", b"own"),
            ],
        );
        let root = Root {
            console: Platform::Ps1,
            bios: Vec::new(),
            games: vec![games.clone()],
        };
        let lib = scan(
            &[root],
            &base.join("index"),
            &crate::dat::AllDats::default(),
            &Seen::default(),
        );
        assert_eq!(lib.games.len(), 1);
        let own = lib.games[0].sbi.as_ref().expect("the zipped game's own SBI");
        assert!(matches!(own, SbiFile::Zipped { entry, .. } if entry == "Game (Europe).sbi"));
        assert_eq!(own.read().unwrap(), b"own");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn loose_bins_get_redump_cue_sheets() {
        let base = std::env::temp_dir().join(format!("texel-loose-{}", std::process::id()));
        let game = base.join("games/Some Game");
        std::fs::create_dir_all(&game).unwrap();
        // Two tracks, not named as Redump names them, no CUE sheet.
        std::fs::write(game.join("a.bin"), vec![0u8; 2352 * 20]).unwrap();
        std::fs::write(game.join("b.bin"), vec![0u8; 2352 * 30]).unwrap();
        let rom = |name: &str, size: u64| crate::dat::DatRom {
            name: name.to_owned(),
            size,
            sha1: String::new(),
            crc: None,
        };
        let redump = crate::dat::DatGame {
            name: "Game (Europe)".to_owned(),
            roms: vec![
                rom("Game (Europe) (Track 1).bin", 2352 * 20),
                rom("Game (Europe) (Track 2).bin", 2352 * 30),
            ],
            ..Default::default()
        };
        let mut ps1 = crate::dat::Dats::new(Platform::Ps1, vec![redump], Vec::new(), Vec::new());
        ps1.cues.insert(
            "Game (Europe)".to_owned(),
            "FILE \"Game (Europe) (Track 1).bin\" BINARY\n  TRACK 01 MODE2/2352\n    INDEX 01 00:00:00\n\
             FILE \"Game (Europe) (Track 2).bin\" BINARY\n  TRACK 02 AUDIO\n    INDEX 00 00:00:00\n    INDEX 01 00:02:00\n"
                .to_owned(),
        );
        let mut dats = crate::dat::AllDats::default();
        dats.insert(Platform::Ps1, ps1);
        let root = Root {
            console: Platform::Ps1,
            bios: Vec::new(),
            games: vec![base.join("games")],
        };
        let lib = scan(&[root], &base.join("index"), &dats, &Seen::default());
        // One game of two tracks, keyed by the first's path.
        assert_eq!(lib.games.len(), 1);
        let g = &lib.games[0];
        assert_eq!(g.rel, "games/Some Game/a.bin");
        let names: Vec<&str> = g.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["a.bin", "b.bin"]);
        assert!(g.cue.as_deref().is_some_and(|c| c.contains("FILE \"b.bin\" BINARY")));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn yaml_files_named_after_serials() {
        let base = std::env::temp_dir().join(format!("texel-serialyaml-{}", std::process::id()));
        let (one, two) = (base.join("one"), base.join("two"));
        std::fs::create_dir_all(one.join("notes/deep")).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        std::fs::write(one.join("notes/deep/SLES-01893.yaml"), "wikidata: Q1\n").unwrap();
        // As the disc writes it, any case.
        std::fs::write(two.join("scus_944.26.YAML"), "wikidata: Q2\n").unwrap();
        // The same serial again, later by path: not kept.
        std::fs::write(two.join("SLES-01893.yaml"), "wikidata: Q3\n").unwrap();
        // Not serials.
        std::fs::write(two.join("disc.yaml"), "").unwrap();
        std::fs::write(two.join("SLES-01893.txt"), "").unwrap();
        let found = serial_yamls(&[one.clone(), two.clone()]);
        assert_eq!(found.len(), 2);
        assert_eq!(found["SLES-01893"], one.join("notes/deep/SLES-01893.yaml"));
        assert_eq!(found["SCUS-94426"], two.join("scus_944.26.YAML"));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_second_look_reads_only_what_changed() {
        let dir = std::env::temp_dir().join(format!("texel-second-look-{}", std::process::id()));
        let games = dir.join("games");
        std::fs::create_dir_all(&games).unwrap();
        // Not readable as a disc's: told from the file name only.
        let mut zip = zip::ZipWriter::new(std::fs::File::create(games.join("a.zip")).unwrap());
        let how = zip::write::SimpleFileOptions::default();
        std::io::Write::write_all(
            &mut {
                zip.start_file("a.iso", how).unwrap();
                &mut zip
            },
            &vec![1; 40 * 2048],
        )
        .unwrap();
        zip.finish().unwrap();
        let look = || {
            let seen = Seen::load(&dir.join("seen.json"));
            let roots = [Platform::Ps1, Platform::Ps2].map(|console| Root {
                console,
                bios: vec![],
                games: vec![games.clone()],
            });
            let lib = scan(&roots, &dir.join("index"), &Default::default(), &seen);
            let told: Vec<_> = lib
                .games
                .iter()
                .map(|g| (g.id.clone(), g.rel.clone(), g.error.clone()))
                .collect();
            (told, seen.progress())
        };
        let (first, _) = look();
        assert!(!first.is_empty());
        let kept = std::fs::read(dir.join("seen.json")).unwrap();
        assert_eq!(look().0, first);
        // Nothing new was found: nothing written.
        assert_eq!(std::fs::read(dir.join("seen.json")).unwrap(), kept);
        // Another file in its place is looked at again.
        std::fs::write(games.join("a.zip"), b"not a zip").unwrap();
        assert_ne!(look().0, first);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn zipped_bios_candidates() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("texel-zipbios-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let rom: Vec<u8> = (0..512 * 1024).map(|i| (i * 7 % 251) as u8).collect();
        std::fs::write(dir.join("plain.bin"), &rom).unwrap();
        let mut zip = zip::ZipWriter::new(std::fs::File::create(dir.join("sub/bios.zip")).unwrap());
        let deflated = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("SCPH-1002/scph1002.bin", deflated).unwrap();
        zip.write_all(&rom).unwrap();
        zip.start_file("readme.txt", deflated).unwrap();
        zip.write_all(b"not a BIOS").unwrap();
        zip.finish().unwrap();
        let mut found: Vec<_> = ["plain.bin", "sub/bios.zip"]
            .iter()
            .flat_map(|f| bios_candidates(&dir.join(f), &[512 * 1024]))
            .collect();
        found.sort_by(|a, b| a.1.cmp(&b.1));
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].1, None);
        assert_eq!(found[1].1.as_deref(), Some("SCPH-1002/scph1002.bin"));
        assert!(found[1].2 == rom);
        let b = Bios {
            id: String::new(),
            console: Platform::Ps1,
            path: found[1].0.clone(),
            entry: found[1].1.clone(),
            file: rel_with_entry("bios/sub/bios.zip".to_owned(), found[1].1.as_deref()),
            sha1: String::new(),
            version: None,
            date: None,
            region: "".into(),
            variant: None,
            commit: None,
        };
        assert_eq!(b.file, "bios/sub/bios.zip#SCPH-1002/scph1002.bin");
        assert!(read_bios(&b).unwrap() == rom);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_small_file_is_no_game_boy_advance_bios() {
        let dir = std::env::temp_dir().join(format!("texel-gbabios-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("other.bin"), vec![0u8; 16 << 10]).unwrap();
        assert!(scan_bios(Platform::Gba, &dir, &Seen::default()).0.is_empty());
        // The console's own, where there is one to try with.
        if let Ok(own) = std::env::var("TEXEL_GBA_BIOS") {
            std::fs::copy(own, dir.join("gba_bios.bin")).unwrap();
            let (bios, _) = scan_bios(Platform::Gba, &dir, &Seen::default());
            assert_eq!(bios.len(), 1);
            assert_eq!((&*bios[0].id, &*bios[0].region), ("300c20df6731a339", "any"));
            assert_eq!(read_bios(&bios[0]).unwrap().len(), 16 << 10);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_gamecubes_disc_drive_is_no_bios() {
        let dir = std::env::temp_dir().join(format!("texel-gcdrive-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut rom = vec![0u8; 128 << 10];
        std::fs::write(dir.join("other.bin"), &rom).unwrap();
        rom[0x802..0x80E].copy_from_slice(b"MATSHITA DVD");
        std::fs::write(dir.join("drive.bin"), &rom).unwrap();
        std::fs::write(dir.join("ipl.bin"), vec![0u8; 2 << 20]).unwrap();
        let (bios, firmware) = scan_bios(Platform::GameCube, &dir, &Seen::default());
        assert_eq!(bios.len(), 1);
        assert_eq!(bios[0].file, "gamecube/bios/ipl.bin");
        assert_eq!(firmware.len(), 1);
        assert_eq!(firmware[0].file, "gamecube/bios/drive.bin");
        assert_eq!(firmware[0].kind, FirmwareKind::GameCubeDrive);
        assert_eq!(firmware[0].version, "unknown");
        // Another console's folder has none.
        assert!(scan_bios(Platform::Dreamcast, &dir, &Seen::default()).1.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn openbios_source_is_read_only_when_it_matches() {
        let dir = std::env::temp_dir().join(format!("texel-openbios-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rom = b"not really a ROM".to_vec();
        let path = dir.join("openbios.bin");
        let sha256 = hex::encode(sha2::Sha256::digest(&rom));
        let commit = "6e6317414b9a62d690e691b6073f61305fca1ba2";
        let source = |hash: &str| {
            format!(
                "# OpenBIOS\n\n- Extracted from the PCSX-Redux Linux x86_64 dev build 585 (AppImage, `x`), \
                 published on distrib.app on 2026-11-20.\n- PCSX-Redux commit: {commit}\n\nSHA-256:\n\n- openbios.bin: {hash}\n"
            )
        };
        std::fs::write(dir.join("SOURCE.md"), source(&sha256)).unwrap();
        assert_eq!(
            openbios_source(&path, &rom),
            Some(("585".into(), "2026-11-20".into(), commit.into()))
        );
        std::fs::write(dir.join("SOURCE.md"), source(&"0".repeat(64))).unwrap();
        assert_eq!(openbios_source(&path, &rom), None);
        std::fs::write(dir.join("SOURCE.md"), format!("- openbios.bin: {sha256}\n")).unwrap();
        assert_eq!(openbios_source(&path, &rom), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
