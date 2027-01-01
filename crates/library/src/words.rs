//! What is known about discs and BIOSes, in words: what tags stand for,
//! what sets a BIOS apart, what checking a dump tells. The web app's (its
//! meta.ts), for applications.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

const LANGUAGES: [(&str, &str); 21] = [
    ("En", "English"),
    ("Fr", "French"),
    ("De", "German"),
    ("Es", "Spanish"),
    ("It", "Italian"),
    ("Nl", "Dutch"),
    ("Pt", "Portuguese"),
    ("Sv", "Swedish"),
    ("No", "Norwegian"),
    ("Da", "Danish"),
    ("Fi", "Finnish"),
    ("Pl", "Polish"),
    ("Ru", "Russian"),
    ("Ja", "Japanese"),
    ("Ko", "Korean"),
    ("Zh", "Chinese"),
    ("Ca", "Catalan"),
    ("El", "Greek"),
    ("Cs", "Czech"),
    ("Hu", "Hungarian"),
    ("Tr", "Turkish"),
];

const REGIONS: [&str; 19] = [
    "Europe",
    "USA",
    "Japan",
    "Asia",
    "Korea",
    "World",
    "Australia",
    "Canada",
    "Brazil",
    "Germany",
    "France",
    "Spain",
    "Italy",
    "UK",
    "Netherlands",
    "Sweden",
    "Scandinavia",
    "Russia",
    "China",
];

/// A tag that is neither a region nor languages, and what it means.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Mark {
    pub tag: String,
    pub note: Option<&'static str>,
}

/// A disc's tags, sorted out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Tags {
    pub regions: Vec<String>,
    pub languages: Vec<String>,
    pub marks: Vec<Mark>,
}

/// Redump's tags: "Europe", "En,Fr,De", "Rev 1"...
pub fn tags(tags: &[String]) -> Tags {
    let mut out = Tags::default();
    for tag in tags {
        let parts: Vec<&str> = tag.split(',').map(str::trim).collect();
        let language = |p: &&str| {
            LANGUAGES
                .iter()
                .find(|(code, _)| code == p)
                .map(|(_, l)| (*l).to_owned())
        };
        if let Some(languages) = parts.iter().map(language).collect::<Option<Vec<_>>>() {
            out.languages.extend(languages);
        } else if REGIONS.contains(&parts[0]) || parts[0] == "Taiwan" {
            out.regions.extend(parts.iter().map(|p| (*p).to_owned()));
        } else {
            out.marks.push(Mark {
                note: match tag.as_str() {
                    "EDC" => Some(
                        "A pressing variant: some sectors carry error-detection codes that other pressings lack. \
                         Redump lists it separately.",
                    ),
                    "Demo" => Some("A demo disc."),
                    "Beta" => Some("A pre-release version."),
                    "Proto" => Some("A prototype."),
                    _ => None,
                },
                tag: tag.clone(),
            });
        }
    }
    // Releases in a single language have no tag for it.
    if out.languages.is_empty() {
        let has = |r: &str| out.regions.iter().any(|x| x == r);
        let (english, japanese) = (has("USA") || has("UK") || has("Australia"), has("Japan"));
        out.languages.extend(english.then(|| "English".to_owned()));
        out.languages.extend(japanese.then(|| "Japanese".to_owned()));
    }
    out
}

/// A console's region, in words.
pub fn region_name(region: &str) -> &'static str {
    match region {
        "NTSC-U" => "North America (NTSC-U)",
        "PAL" => "Europe and Australia (PAL)",
        "NTSC-J" => "Japan and Asia (NTSC-J)",
        "NTSC-Asia" => "Asia (NTSC)",
        "NTSC-China" => "China (NTSC)",
        "any" => "every region (region-free)",
        _ => "unknown region",
    }
}

/// The first sentence of a summary, for lists.
pub fn first_sentence(text: &str) -> &str {
    let end = text.char_indices().skip(1).find_map(|(i, c)| {
        let after = i + c.len_utf8();
        let ends = matches!(c, '.' | '!' | '?') && text[after..].chars().next().is_none_or(char::is_whitespace);
        ends.then_some(after)
    });
    &text[..end.unwrap_or(text.len())]
}

// --- Dumps ----------------------------------------------------------------------

/// What checking a game's dump against Redump told.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Dump {
    Verified,
    /// Known by its serial or sizes, but its checksums differ.
    Mismatch,
    /// Redump has nothing like it.
    Unidentified,
    /// Not checked yet.
    Unchecked,
    /// The server is checking it, or is to.
    Pending,
    Unreadable,
}

impl Dump {
    /// `named`: Redump's name for it was found.
    pub fn new(error: Option<&str>, verified: Option<bool>, named: bool, unknown: Self) -> Self {
        match (error, verified) {
            (Some(_), _) => Self::Unreadable,
            (None, Some(true)) => Self::Verified,
            (None, Some(false)) if named => Self::Mismatch,
            (None, Some(false)) => Self::Unidentified,
            (None, None) => unknown,
        }
    }

    /// `name`: Redump's; `tracks`: how many files the image has; `program`:
    /// it is no disc.
    pub fn explained(self, name: Option<&str>, tracks: usize, program: bool, error: Option<&str>) -> String {
        let name = name.unwrap_or_default();
        match self {
            Self::Verified => {
                let all = if tracks == 1 {
                    "its track has".to_owned()
                } else {
                    format!("all {tracks} tracks have")
                };
                format!(
                    "This copy is identical, bit for bit, to the Redump dump “{name}”: {all} the same size and SHA-1 \
                     checksum. It is a complete, unmodified image of the original disc: no read errors, no patches, \
                     translations or cracks, no missing audio tracks."
                )
            }
            Self::Mismatch => format!(
                "The disc was identified as “{name}” (from its serial or track sizes), but its checksums differ from \
                 Redump's. The image may have read errors, be modified (patched, translated, cracked), or use another \
                 layout: all tracks merged into one BIN, an ISO without the audio tracks, or a different pressing. It \
                 may still play fine; the tracks below show where it differs."
            ),
            Self::Unidentified if program => {
                "This is a program (homebrew, or a Net Yaroze game), not a disc: Redump lists discs only.".into()
            }
            Self::Unidentified => "No Redump entry matches this disc's serial, track sizes or checksums. It may be a \
                                   homebrew or unreleased disc, a modified image, or a dump in an unusual layout. It \
                                   may still play fine."
                .into(),
            Self::Unchecked => "Not checked yet: it takes reading the whole disc once.".into(),
            Self::Pending => "The server is computing the checksums of every track in the background.".into(),
            Self::Unreadable => format!("The disc could not be read: {}.", error.unwrap_or("unknown error")),
        }
    }
}

pub const REDUMP: &str = "Redump is a preservation project that catalogues retail discs: every disc is dumped by \
                          several people with different drives, and listed only once the dumps match, with the size \
                          and checksums of each track.";

// --- BIOSes ---------------------------------------------------------------------

/// "05/10/95" (mm/dd/yy, from Sony's ROMs) → "1995-05-10"; other dates as
/// they are.
pub fn bios_date(date: &str) -> String {
    let parts: Vec<&str> = date.split('/').collect();
    match parts[..] {
        [m, d, y]
            if [m, d, y]
                .iter()
                .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_digit())) =>
        {
            format!("{}{y}-{m}-{d}", if y < "70" { "20" } else { "19" })
        }
        _ => date.to_owned(),
    }
}

/// Console models from Redump's description: retail ("SCPH"), and for
/// developers ("DTL").
pub fn bios_models(model: Option<&str>) -> (Vec<String>, Vec<String>) {
    let list = model.and_then(|m| m.split(" (").next()).unwrap_or_default();
    let of = |kind: &str| {
        list.split('/')
            .filter(|m| m.starts_with(kind))
            .map(str::to_owned)
            .collect()
    };
    (of("SCPH"), of("DTL"))
}

/// A BIOS image's own name, from its file or its entry in a zip
/// ("dir/x.zip#x.bin"): "x".
pub fn bios_file_name(file: &str) -> &str {
    let name = file.rsplit(['#', '/']).next().unwrap_or(file);
    match name.rsplit_once('.') {
        Some((stem, e))
            if !stem.is_empty() && ["bin", "rom", "bio", "bios"].contains(&e.to_ascii_lowercase().as_str()) =>
        {
            stem
        }
        _ => name,
    }
}

#[derive(Deserialize)]
struct Note {
    note: String,
}

/// What sets known console BIOSes apart, by SHA-1 (the web app's too).
static NOTES: LazyLock<HashMap<String, Note>> =
    LazyLock::new(|| serde_json::from_str(include_str!("bios-notes.json")).expect("a table of notes"));

/// A BIOS, for `describe`.
pub struct BiosFacts<'a> {
    pub sha1: &'a str,
    pub region: &'a str,
    pub version: Option<&'a str>,
    /// What a non-console BIOS comes from, e.g. "OpenBIOS".
    pub variant: Option<&'a str>,
    pub retail: &'a [String],
    pub verified: Option<bool>,
    pub verified_by: Option<&'a str>,
    /// The one games of its region are played with.
    pub preferred: bool,
}

/// What is worth knowing about a BIOS, beyond what its row shows.
pub fn describe_bios(ps2: bool, b: &BiosFacts<'_>) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut say = |s: &str| parts.push(s.to_owned());
    match b.variant {
        Some("OpenBIOS") => say(
            "The open-source replacement BIOS of the PCSX-Redux project (MIT licence). It boots discs of every region, \
             with its own boot animation instead of Sony's logo, and has no menu without a disc. A reimplementation: \
             some games may not run on it.",
        ),
        Some("OpenPS2BIOS") => say(
            "An experimental open-source replacement for the PlayStation 2 BIOS, written for emulators (MIT licence). A \
             reimplementation in its early days: many games may not run on it.",
        ),
        Some(v) if !ps2 => {
            say(&format!(
                "The PS1 emulator of {v}, based on the Japanese version {}. It boots discs of every region.",
                b.version.unwrap_or("?")
            ));
            if b.verified_by == Some("libretro") {
                say("Redump does not list it; it matches the checksum libretro lists.");
            }
        }
        _ => {
            let region = match (b.region, ps2) {
                ("NTSC-U", _) => Some("North American"),
                ("PAL", _) => Some("European and Australian"),
                ("NTSC-J", false) => Some("Japanese and Asian"),
                ("NTSC-J", true) => Some("Japanese"),
                ("NTSC-Asia", true) => Some("Asian"),
                ("NTSC-China", true) => Some("Chinese"),
                _ => None,
            };
            // "SCPH-39004": its first digit, of five.
            let series = |digits: &[u8]| {
                b.retail.iter().any(|m| {
                    let n = m.trim_start_matches("SCPH-").as_bytes();
                    n.len() == 5 && digits.contains(&n[0])
                })
            };
            if ps2 {
                if let Some(r) = region {
                    say(&format!("Boots {r} discs, and PlayStation discs of the same region."));
                }
                if series(b"7") {
                    say("From the slim PlayStation 2 (SCPH-70000 series), released in 2004.");
                } else if series(b"123") {
                    say("From the original, larger PlayStation 2.");
                }
            } else {
                if let Some(r) = region {
                    say(&format!("Boots {r} discs."));
                }
                let psone = ["SCPH-100", "SCPH-101", "SCPH-102"];
                if let Some(n) = NOTES.get(b.sha1) {
                    say(&n.note);
                } else if b.version == Some("1.0") {
                    say("The first BIOS, from the launch consoles of December 1994.");
                } else if b.retail.iter().any(|m| psone.contains(&m.as_str())) {
                    say("From the PSone, the smaller redesign of 2000.");
                } else if b.version.is_some_and(|v| v.starts_with("4.")) {
                    say("A late revision, from the last generation of the original console.");
                }
            }
        }
    }
    if b.verified == Some(false) {
        say("Not a known-good dump: it may be patched or damaged.");
    }
    if b.preferred && b.region == "any" {
        say("The default for games of regions without a BIOS of their own.");
    } else if b.preferred {
        say("The default for its region's games.");
    }
    parts.join(" ")
}

/// What a firmware that is no BIOS is: a title for its kind, its name, and
/// a note.
pub fn firmware(kind: &str) -> (&'static str, &'static str, &'static str) {
    match kind {
        "dvd" => (
            "DVD player",
            "DVD Player",
            "The console's DVD video player (its rom1). Listed only: Texel does not play DVD video.",
        ),
        "arcade" => (
            "Arcade boards",
            "Arcade BIOS",
            "The BIOS of a PS2-based arcade board. Listed only: arcade games are not emulated.",
        ),
        "gamecube-drive" => (
            "Disc drive",
            "Disc drive",
            "The firmware of the GameCube's disc drive, which reads and checks the discs. Listed only.",
        ),
        _ => (
            "MechaCon",
            "MechaCon",
            "The firmware of the disc drive's controller in slim consoles. Listed only: Texel answers the drive's \
             commands itself.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(list: &[&str]) -> Tags {
        tags(&list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn tags_are_told_apart() {
        let t = of(&["Europe, Australia", "En,Fr,De", "Rev 1", "Demo"]);
        assert_eq!(t.regions, ["Europe", "Australia"]);
        assert_eq!(t.languages, ["English", "French", "German"]);
        assert_eq!((t.marks[0].tag.as_str(), t.marks[0].note), ("Rev 1", None));
        assert!(t.marks[1].note.is_some());
        assert_eq!(of(&["Japan"]).languages, ["Japanese"]);
        assert!(of(&["Europe"]).languages.is_empty());
        assert_eq!(of(&["Taiwan"]).regions, ["Taiwan"]);
    }

    #[test]
    fn sentences_end_where_they_do() {
        assert_eq!(first_sentence("A game. By someone."), "A game.");
        assert_eq!(first_sentence("Version 1.5 of it! Yes"), "Version 1.5 of it!");
        assert_eq!(first_sentence("No end"), "No end");
        assert_eq!(first_sentence(""), "");
    }

    #[test]
    fn bioses_are_named_and_dated() {
        assert_eq!(bios_date("05/10/95"), "1995-05-10");
        assert_eq!(bios_date("02/20/08"), "2008-02-20");
        assert_eq!(bios_date("2026-01-02"), "2026-01-02");
        assert_eq!(bios_file_name("a/b.zip#scph1001.BIN"), "scph1001");
        assert_eq!(bios_file_name("ps2/SCPH-39004.v7"), "SCPH-39004.v7");
        let (retail, debug) = bios_models(Some("SCPH-1002/DTL-H1002 (Version 2.0 05/10/95 E)"));
        assert_eq!((retail, debug), (vec!["SCPH-1002".into()], vec!["DTL-H1002".into()]));
        let b = BiosFacts {
            sha1: "10155d8d6e6e832d6ea66db9bc098321fb5e8ebf",
            region: "NTSC-U",
            version: Some("2.2"),
            variant: None,
            retail: &["SCPH-1001".into()],
            verified: Some(true),
            verified_by: Some("Redump"),
            preferred: true,
        };
        let text = describe_bios(false, &b);
        assert!(
            text.starts_with("Boots North American discs. Has the 1995 kernel"),
            "{text}"
        );
        assert!(text.ends_with("The default for its region's games."), "{text}");
        let slim = BiosFacts {
            retail: &["SCPH-70004".into()],
            region: "PAL",
            preferred: false,
            ..b
        };
        assert!(describe_bios(true, &slim).contains("slim PlayStation 2"));
    }
}
