//! Games' names: from Redump's DATs and the discs' hashes, serials and
//! sizes; multi-disc games.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::Serialize;

use crate::dat::{AllDats, Dats};
use crate::known_bios;
use crate::platform::Platform;
use crate::scan::{Game, Library};

/// What is known about a game, from the DATs and its hashes.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    /// The Redump name, e.g. "Rayman (Europe) (En,Fr,De)".
    pub name: Option<String>,
    /// The name without its tags, e.g. "Rayman".
    pub title: String,
    /// Tags from the Redump name: region, languages, disc, revision.
    pub tags: Vec<String>,
    /// `Some(true)`: every track matches Redump; `Some(false)`: hashed but
    /// unknown to Redump; `None`: not hashed yet.
    pub verified: Option<bool>,
    /// Disc number of a multi-disc game ("Disc 2" in the Redump name).
    pub disc: Option<u32>,
    /// Who made a Net Yaroze game, from its file's name: "Pong (Nick
    /// Slaven)".
    pub author: Option<String>,
}

/// One disc of a multi-disc game.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscRef {
    pub id: String,
    pub number: u32,
}

/// The discs of a multi-disc game: those in the library, and the numbers
/// of the others Redump lists for the same version.
#[derive(Clone)]
pub struct DiscGroup {
    pub discs: Vec<DiscRef>,
    pub missing: Vec<u32>,
}

/// "Final Fantasy VII (Europe) (Disc 2)" → ("Final Fantasy VII (Europe)", 2).
pub fn split_disc(name: &str) -> Option<(String, u32)> {
    let (before, number, after) = disc_parts(name)?;
    Some((format!("{before}{after}"), number))
}

/// "Gran Turismo 2 (Europe) (Disc 2) (Gran Turismo Mode)" → ("Gran Turismo
/// 2 (Europe)", 2, " (Gran Turismo Mode)"): what comes before the disc's
/// number, the number, what comes after.
fn disc_parts(name: &str) -> Option<(&str, u32, &str)> {
    let start = name.find(" (Disc ")?;
    let rest = &name[start + 7..];
    let end = rest.find(')')?;
    let number = rest[..end].trim().parse().ok()?;
    Some((&name[..start], number, &rest[end + 1..]))
}

/// What follows a disc's number in Redump's name: its subtitle, if any,
/// then the edition's tags, from the first that marks a revision, a beta, a
/// prototype, a demo, a sample, an alternate dump, a version or a date
/// (" (Arcade Mode) (Beta) (1999-12-22)" → (" (Arcade Mode)", " (Beta)
/// (1999-12-22)")).
fn split_edition(after: &str) -> (&str, &str) {
    let edition = |tag: &str| {
        ["Rev ", "Beta", "Proto", "Demo", "Sample", "Alt", "Debug"]
            .iter()
            .any(|m| tag.starts_with(m))
            || (tag.starts_with('v') && tag[1..].starts_with(|c: char| c.is_ascii_digit()))
            || (tag.len() == 10 && tag.as_bytes()[4] == b'-' && tag[..4].bytes().all(|b| b.is_ascii_digit()))
    };
    let mut at = 0;
    while let Some(open) = after[at..].find(" (") {
        let start = at + open;
        let Some(close) = after[start..].find(')') else { break };
        if edition(&after[start + 2..start + close]) {
            return after.split_at(start);
        }
        at = start + close + 1;
    }
    (after, "")
}

/// What groups the discs of a game: Redump's name without the disc's
/// number, and without the disc's subtitle when the edition's discs have
/// one each (see `disc_subtitled`).
fn disc_key(console: Platform, name: &str, subtitled: &HashSet<(Platform, String, String)>) -> Option<(String, u32)> {
    let (before, number, after) = disc_parts(name)?;
    let (_, edition) = split_edition(after);
    let key = if subtitled.contains(&(console, before.to_owned(), edition.to_owned())) {
        format!("{before}{edition}")
    } else {
        format!("{before}{after}")
    };
    Some((key, number))
}

/// The games' editions (what comes before "(Disc n)" in Redump's names,
/// and the edition's tags after it) whose discs are named after their
/// content: "(Disc 1) (Arcade Mode)", "(Disc 2) (Gran Turismo Mode)". The
/// subtitles are told by each naming one disc, a different one each; tags
/// every disc of an edition shares ("(Premium Box)") are not subtitles.
fn disc_subtitled<'a>(names: impl IntoIterator<Item = (Platform, &'a str)>) -> HashSet<(Platform, String, String)> {
    let mut subtitles: HashMap<(Platform, &str, &str), HashMap<&str, HashSet<u32>>> = HashMap::new();
    for (console, name) in names {
        if let Some((before, number, after)) = disc_parts(name) {
            let (subtitle, edition) = split_edition(after);
            subtitles
                .entry((console, before, edition))
                .or_default()
                .entry(subtitle)
                .or_default()
                .insert(number);
        }
    }
    subtitles
        .into_iter()
        .filter(|(_, by_subtitle)| {
            let mut numbers = HashSet::new();
            by_subtitle.len() > 1
                && by_subtitle
                    .values()
                    .all(|n| n.len() == 1 && n.iter().all(|&k| numbers.insert(k)))
        })
        .map(|((console, before, edition), _)| (console, before.to_owned(), edition.to_owned()))
        .collect()
}

/// "Rayman (Europe) (En,Fr,De)" → ("Rayman", ["Europe", "En,Fr,De"]).
pub fn split_name(name: &str) -> (String, Vec<String>) {
    let title_end = name.find(" (").unwrap_or(name.len());
    let tags = name[title_end..]
        .split('(')
        .filter_map(|t| t.split(')').next())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect();
    (name[..title_end].to_owned(), tags)
}

/// "Pong (Nick Slaven)" → ("Pong", "Nick Slaven"). Not every bracket at a
/// name's end is an author: "(83 in 1)", "(early)".
fn split_author(name: &str) -> (String, Option<String>) {
    let found = name
        .strip_suffix(')')
        .and_then(|n| n.rsplit_once(" ("))
        .filter(|(title, by)| !title.trim().is_empty() && !by.starts_with(|c: char| c.is_ascii_digit()))
        .filter(|(_, by)| !["early", "demo", "beta"].contains(&by.to_lowercase().as_str()));
    match found {
        Some((title, by)) => (title.trim().to_owned(), Some(by.trim().to_owned())),
        None => (name.to_owned(), None),
    }
}

/// What a game is. `hash_of`: its files' SHA-1s, those known.
pub fn identify(dats: &Dats, game: &Game, hash_of: impl Fn(&crate::scan::GameFile) -> Option<String>) -> Identity {
    if game.console.is_cartridge() {
        return crate::cartridge::identify(dats, game);
    }
    let sha1s: Option<Vec<String>> = game.files.iter().map(hash_of).collect();
    // Listed without an image (`library::refused_game`): nothing to match.
    let sha1s = sha1s.filter(|h| !h.is_empty());
    let by_hash = sha1s.as_ref().and_then(|h| dats.by_hashes(h));
    let name = by_hash.map(|g| g.name.clone()).or_else(|| {
        if game.files.is_empty() {
            return None;
        }
        let sizes: Vec<u64> = game.files.iter().map(|f| f.size).collect();
        dats.identify(game.serial.as_deref(), &sizes, &game.file_stem())
    });
    let verified = match (&sha1s, dats.games.is_empty()) {
        // Not the disc's own bytes: nothing to compare.
        _ if game.converted() => None,
        (Some(_), false) => Some(by_hash.is_some()),
        _ => None,
    };
    let mut author = None;
    let (title, tags) = match &name {
        Some(n) => split_name(n),
        None if game.net_yaroze => {
            let (title, by) = split_author(&game.fallback_title());
            author = by;
            (title, Vec::new())
        }
        None => (game.fallback_title(), Vec::new()),
    };
    let disc = name.as_deref().and_then(split_disc).map(|(_, n)| n);
    Identity {
        name,
        title,
        tags,
        verified,
        disc,
        author,
    }
}

/// Multi-disc games: game id → its group.
/// `name_of`: a game's Redump name (`Identity::name`).
pub fn disc_groups(
    all: &AllDats,
    lib: &Library,
    name_of: impl Fn(&Game) -> Option<String>,
) -> HashMap<String, DiscGroup> {
    let dat_names = || {
        Platform::ALL
            .into_iter()
            .filter(|c| !c.is_cartridge())
            .flat_map(|c| all.get(c).games.iter().map(move |g| (c, g.name.as_str())))
    };
    let subtitled = disc_subtitled(dat_names());
    let mut groups: HashMap<(Platform, String), Vec<DiscRef>> = HashMap::new();
    for g in lib.games.iter().filter(|g| !g.console.is_cartridge()) {
        let name = name_of(g);
        if let Some((key, number)) = name.as_deref().and_then(|n| disc_key(g.console, n, &subtitled)) {
            groups.entry((g.console, key)).or_default().push(DiscRef {
                id: g.id.clone(),
                number,
            });
        }
    }
    // Every version's discs, as Redump lists them.
    let mut listed: HashMap<(Platform, String), Vec<u32>> = HashMap::new();
    for (console, name) in dat_names() {
        if let Some((key, number)) = disc_key(console, name, &subtitled) {
            listed.entry((console, key)).or_default().push(number);
        }
    }
    let mut out = HashMap::new();
    for (key, mut discs) in groups {
        discs.sort_by_key(|d| d.number);
        discs.dedup_by_key(|d| d.number);
        let mut missing: Vec<u32> = listed
            .get(&key)
            .into_iter()
            .flatten()
            .copied()
            .filter(|n| !discs.iter().any(|d| d.number == *n))
            .collect();
        missing.sort_unstable();
        missing.dedup();
        for d in &discs {
            out.insert(
                d.id.clone(),
                DiscGroup {
                    discs: discs.clone(),
                    missing: missing.clone(),
                },
            );
        }
    }
    out
}

/// Where a disc's SBI file comes from: its own, or Redump's set.
pub enum Sbi {
    Own(crate::scan::SbiFile),
    Redump(Arc<Vec<u8>>),
}

/// The SBI file of a LibCrypt-protected PS1 disc: its own (next to its
/// image, or in its zip); else Redump's for its Redump name, once its
/// hashes identify it. Before that (not hashed yet, or a dump Redump
/// does not list), only its serial is known, which revisions share and
/// they may need different files (Spyro - Year of the Dragon (Europe),
/// Rev 0 and Rev 1): Redump's is then used only when every one of that
/// serial's discs has the same.
pub fn sbi(dats: &Dats, game: &Game, identity: impl FnOnce() -> Identity) -> Option<Sbi> {
    if let Some(own) = &game.sbi {
        return Some(Sbi::Own(own.clone()));
    }
    if game.console != Platform::Ps1 {
        return None;
    }
    let redump = &dats.sbi;
    if redump.is_empty() {
        return None;
    }
    let identity = identity();
    if identity.verified == Some(true) {
        return identity
            .name
            .and_then(|name| redump.get(&name).cloned())
            .map(Sbi::Redump);
    }
    let serial = game.serial.as_deref()?;
    let mut files = dats.serial_names(serial).filter_map(|name| redump.get(name));
    let first = files.next()?;
    files.all(|f| f == first).then(|| Sbi::Redump(first.clone()))
}

/// Redump's SBI for a PlayStation serial, when every disc with that
/// serial has the same one.
pub fn serial_sbi(dats: &Dats, serial: &str) -> Option<Arc<Vec<u8>>> {
    // Names without one too (libretro's for the same disc): skipped.
    let mut files = dats.serial_names(serial).filter_map(|name| dats.sbi.get(name));
    let first = files.next()?;
    files.all(|f| f == first).then(|| first.clone())
}

/// The description of a known-good BIOS dump and who vouches for it,
/// and whether the Redump BIOS DAT is loaded at all.
pub fn bios_model(dats: &Dats, sha1: &str) -> (Option<(String, &'static str)>, bool) {
    if let Some(&(_, desc)) = EXTRA_BIOS.iter().find(|(s, _)| *s == sha1) {
        return (Some((desc.to_owned(), "libretro")), true);
    }
    if let Some(known) = known_bios::listed_by_mame(sha1) {
        return (Some((known.model.to_owned(), "MAME")), true);
    }
    if dats.is_cartridge() {
        // The copy of No-Intro's list has the chips' programs, no BIOS:
        // what it lacks may be good.
        let model = dats.bios.get(sha1).map(|d| (d.clone(), "No-Intro"));
        let listed = model.is_some();
        return (model, listed);
    }
    (
        dats.bios.get(sha1).map(|d| (d.clone(), "Redump")),
        // Without a BIOS DAT, the lists above are all there is.
        !dats.bios.is_empty() || !dats.has_bios_dat(),
    )
}

/// Known-good BIOS images that Redump does not list, by SHA-1 (from
/// libretro's System.dat).
const EXTRA_BIOS: &[(&str, &str)] = &[(
    "96880d1ca92a016ff054be5159bb06fe03cb4e14",
    "PSP firmware 6.60 PS1 emulator (based on Version 4.5 05/25/00 J)",
)];

#[cfg(test)]
mod tests {
    #[test]
    fn split_disc() {
        assert_eq!(
            super::split_disc("Final Fantasy VII (Europe) (Disc 2)"),
            Some(("Final Fantasy VII (Europe)".to_owned(), 2))
        );
        assert_eq!(super::split_disc("Rayman (Europe)"), None);
    }

    #[test]
    fn discs_named_after_their_content_go_together() {
        use super::{Platform, disc_key, disc_subtitled};
        let names = [
            "Gran Turismo 2 (Europe) (En,Fr,De,Es,It) (Disc 1) (Arcade Mode)",
            "Gran Turismo 2 (Europe) (En,Fr,De,Es,It) (Disc 2) (Gran Turismo Mode)",
            // A beta of the first disc: an edition of its own.
            "Gran Turismo 2 (Europe) (En,Fr,De,Es,It) (Disc 1) (Arcade Mode) (Beta) (1999-12-22)",
            "Driver 2 - Back on the Streets (Europe) (Disc 1) (Rev 1)",
            "Driver 2 - Back on the Streets (Europe) (Disc 2) (Rev 1)",
            "Final Fantasy VII (Europe) (Disc 1)",
            "Final Fantasy VII (Europe) (Disc 2)",
            "Final Fantasy VII (Europe) (Disc 1) (Rev 1)",
            "Final Fantasy VII (Europe) (Disc 2) (Rev 1)",
        ];
        let subtitled = disc_subtitled(names.iter().map(|&n| (Platform::Ps1, n)));
        let key = |n: &str| disc_key(Platform::Ps1, n, &subtitled).map(|(k, _)| k);
        // The modes are one game's two discs.
        assert_eq!(key(names[0]), key(names[1]));
        assert_eq!(
            key(names[0]).as_deref(),
            Some("Gran Turismo 2 (Europe) (En,Fr,De,Es,It)")
        );
        // The beta is another edition.
        assert_ne!(key(names[0]), key(names[2]));
        // A tag the edition's discs share stays: revisions apart.
        assert_eq!(key(names[3]), key(names[4]));
        assert_eq!(
            key(names[3]).as_deref(),
            Some("Driver 2 - Back on the Streets (Europe) (Rev 1)")
        );
        assert_eq!(key(names[5]), key(names[6]));
        assert_ne!(key(names[5]), key(names[7]));
    }

    #[test]
    fn split_author() {
        for (name, title, by) in [
            ("Pong (Nick Slaven)", "Pong", Some("Nick Slaven")),
            (
                "Tutorial 1-4, Controller (George Bain, Sony)",
                "Tutorial 1-4, Controller",
                Some("George Bain, Sony"),
            ),
            (
                "Puzzle Game (early) (Yasushi Uchiyama)",
                "Puzzle Game (early)",
                Some("Yasushi Uchiyama"),
            ),
            ("Puzzle Game (early)", "Puzzle Game (early)", None),
            (
                "Net Yaroze Collection 2007 (83 in 1)",
                "Net Yaroze Collection 2007 (83 in 1)",
                None,
            ),
            ("Tan Tank", "Tan Tank", None),
        ] {
            assert_eq!(
                super::split_author(name),
                (title.to_owned(), by.map(str::to_owned)),
                "{name}"
            );
        }
    }

    #[test]
    fn split_name() {
        let (t, tags) = super::split_name("Final Fantasy VII (Europe) (Disc 1)");
        assert_eq!(t, "Final Fantasy VII");
        assert_eq!(tags, ["Europe", "Disc 1"]);
    }
}
