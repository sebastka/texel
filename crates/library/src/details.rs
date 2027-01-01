//! What is known about games (description, genres, companies, dates): from
//! Wikipedia and Wikidata, and from IGDB for who has a login there. Kept on
//! disk.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::artwork::{encode_path_segment, fresh};
use crate::overrides::Overrides;
use crate::platform::Platform;
use crate::{Catalog, cache_key, write_atomic};

const DETAILS_TTL: Duration = Duration::from_secs(30 * 86_400);
/// Lookups that found nothing are retried sooner: articles get written,
/// and the lookup improves.
const NOTHING_TTL: Duration = Duration::from_secs(86_400);
/// How the metadata sources name a console.
#[derive(Clone, Copy)]
struct Names {
    /// Its Wikidata item: games list it as a platform (P400).
    wikidata: &'static str,
    /// Its IGDB platform ID.
    igdb: u32,
    /// Its name in English articles.
    name: &'static str,
}

fn names_of(console: Platform) -> Names {
    match console {
        Platform::Ps1 => Names {
            wikidata: "Q10677",
            igdb: 7,
            name: "PlayStation",
        },
        Platform::Ps2 => Names {
            wikidata: "Q10680",
            igdb: 8,
            name: "PlayStation 2",
        },
        Platform::Psp => Names {
            wikidata: "Q170325",
            igdb: 38,
            name: "PlayStation Portable",
        },
        Platform::Nes => Names {
            wikidata: "Q172742",
            igdb: 18,
            name: "Nintendo Entertainment System",
        },
        Platform::Gb => Names {
            wikidata: "Q186437",
            igdb: 33,
            name: "Game Boy",
        },
        Platform::Gbc => Names {
            wikidata: "Q203992",
            igdb: 22,
            name: "Game Boy Color",
        },
        Platform::Gba => Names {
            wikidata: "Q188642",
            igdb: 24,
            name: "Game Boy Advance",
        },
        Platform::Snes => Names {
            wikidata: "Q183259",
            igdb: 19,
            name: "Super Nintendo Entertainment System",
        },
        Platform::N64 => Names {
            wikidata: "Q184839",
            igdb: 4,
            name: "Nintendo 64",
        },
        Platform::Sg1000 => Names {
            wikidata: "Q1136956",
            igdb: 84,
            name: "SG-1000",
        },
        Platform::MasterSystem => Names {
            wikidata: "Q209868",
            igdb: 64,
            name: "Master System",
        },
        Platform::MegaDrive => Names {
            wikidata: "Q10676",
            igdb: 29,
            name: "Sega Genesis",
        },
        Platform::GameCube => Names {
            wikidata: "Q182172",
            igdb: 21,
            name: "GameCube",
        },
        Platform::Saturn => Names {
            wikidata: "Q200912",
            igdb: 32,
            name: "Saturn",
        },
        Platform::Dreamcast => Names {
            wikidata: "Q184198",
            igdb: 23,
            name: "Dreamcast",
        },
    }
}

/// Whether cached details are recent enough; a cached "nothing found"
/// expires sooner. Those with an IGDB page but not its name were kept before
/// names were compared, and may be another game's: they are looked up again.
fn details_fresh(path: &std::path::Path) -> bool {
    let kept = std::fs::read(path).ok();
    let kept = kept.and_then(|b| serde_json::from_slice::<Option<Details>>(&b).ok());
    match kept {
        Some(Some(d)) => (d.igdb_url.is_none() || d.igdb_name.is_some()) && fresh(path, DETAILS_TTL),
        Some(None) => fresh(path, NOTHING_TTL),
        None => false,
    }
}

/// What is known about a game, merged from Wikipedia/Wikidata and IGDB.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Details {
    pub summary: Option<String>,
    /// Where the summary comes from: "Wikipedia" or "IGDB".
    pub summary_source: Option<String>,
    /// Wikipedia's short description, e.g. "1997 sim racing video game".
    pub tagline: Option<String>,
    pub genres: Vec<String>,
    pub developers: Vec<String>,
    pub publishers: Vec<String>,
    /// Single-player, multiplayer...
    pub modes: Vec<String>,
    /// YYYY-MM-DD, first release.
    pub release_date: Option<String>,
    /// IGDB's aggregated rating, out of 100.
    pub rating: Option<f64>,
    pub wikipedia_url: Option<String>,
    pub igdb_url: Option<String>,
    /// What IGDB calls the game.
    pub igdb_name: Option<String>,
    /// A source failed (Wikimedia's rate limits): shown, but not cached, so
    /// that the next request tries again.
    #[serde(skip)]
    pub partial: bool,
}

impl Details {
    /// Fills what `self` lacks from `other`.
    pub fn or(self, other: Self) -> Self {
        self.merge(other)
    }

    /// Fills what `self` lacks from `other`.
    fn merge(mut self, other: Self) -> Self {
        if self.summary.is_none() {
            self.summary = other.summary;
            self.summary_source = other.summary_source;
        }
        self.tagline = self.tagline.or(other.tagline);
        for (mine, theirs) in [
            (&mut self.genres, other.genres),
            (&mut self.developers, other.developers),
            (&mut self.publishers, other.publishers),
            (&mut self.modes, other.modes),
        ] {
            if mine.is_empty() {
                *mine = theirs;
            }
        }
        self.release_date = self.release_date.or(other.release_date);
        self.rating = self.rating.or(other.rating);
        self.wikipedia_url = self.wikipedia_url.or(other.wikipedia_url);
        if self.igdb_url.is_none() {
            self.igdb_url = other.igdb_url;
            self.igdb_name = other.igdb_name;
        }
        self.partial |= other.partial;
        self
    }
}

pub struct Igdb {
    client_id: String,
    client_secret: String,
    token: Mutex<Option<(String, Instant)>>,
}

#[derive(Deserialize)]
struct Token {
    access_token: String,
    expires_in: u64,
}

#[derive(Deserialize)]
struct IgdbGame {
    #[serde(default)]
    name: String,
    #[serde(default)]
    alternative_names: Vec<Named>,
    game_type: Option<GameType>,
    summary: Option<String>,
    first_release_date: Option<i64>,
    total_rating: Option<f64>,
    url: Option<String>,
    #[serde(default)]
    genres: Vec<Named>,
    #[serde(default)]
    involved_companies: Vec<Involved>,
}

#[derive(Deserialize)]
struct GameType {
    #[serde(rename = "type", default)]
    name: String,
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

#[derive(Deserialize)]
struct Involved {
    company: Named,
    #[serde(default)]
    developer: bool,
    #[serde(default)]
    publisher: bool,
}

impl Igdb {
    pub fn new(client_id: String, client_secret: String) -> Self {
        Self {
            client_id,
            client_secret,
            token: Mutex::new(None),
        }
    }

    async fn token(&self, http: &reqwest::Client) -> anyhow::Result<String> {
        let mut token = self.token.lock().await;
        if let Some((t, expires)) = token.as_ref()
            && Instant::now() < *expires
        {
            return Ok(t.clone());
        }
        let t: Token = http
            .post("https://id.twitch.tv/oauth2/token")
            .query(&[
                ("client_id", self.client_id.as_str()),
                ("client_secret", self.client_secret.as_str()),
                ("grant_type", "client_credentials"),
            ])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let expires = Instant::now() + Duration::from_secs(t.expires_in.saturating_sub(300));
        *token = Some((t.access_token.clone(), expires));
        Ok(t.access_token)
    }

    async fn search(&self, http: &reqwest::Client, platform: Names, title: &str) -> anyhow::Result<Option<Details>> {
        let escaped = title.replace('\\', "").replace('"', "\\\"");
        let filter = format!("search \"{escaped}\"; where platforms = ({});", platform.igdb);
        // IGDB answers with whatever resembles the title, a mod or a sequel
        // before the game at times.
        let games = self.query(http, &filter, 20).await?;
        Ok(best_match(title, games).map(Details::from))
    }

    /// A game given by its slug (a game's YAML file).
    async fn by_slug(&self, http: &reqwest::Client, slug: &str) -> anyhow::Result<Option<Details>> {
        // Slugs are checked: lowercase letters, digits and dashes.
        let games = self.query(http, &format!("where slug = \"{slug}\";"), 1).await?;
        Ok(games.into_iter().next().map(Details::from))
    }

    async fn query(&self, http: &reqwest::Client, filter: &str, limit: u32) -> anyhow::Result<Vec<IgdbGame>> {
        let token = self.token(http).await?;
        let query = format!(
            "{filter} fields name,alternative_names.name,game_type.type,summary,first_release_date,total_rating,url,genres.name,\
             involved_companies.company.name,involved_companies.developer,involved_companies.publisher; \
             limit {limit};"
        );
        Ok(http
            .post("https://api.igdb.com/v4/games")
            .header("Client-ID", &self.client_id)
            .bearer_auth(token)
            .body(query)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    }
}

impl From<IgdbGame> for Details {
    fn from(g: IgdbGame) -> Self {
        let companies = |f: fn(&Involved) -> bool| {
            g.involved_companies
                .iter()
                .filter(|c| f(c))
                .map(|c| c.company.name.clone())
                .collect()
        };
        Self {
            summary_source: g.summary.as_ref().map(|_| "IGDB".to_owned()),
            genres: g.genres.iter().map(|n| n.name.clone()).collect(),
            developers: companies(|c| c.developer),
            publishers: companies(|c| c.publisher),
            release_date: g.first_release_date.map(format_date),
            rating: g.total_rating.map(|r| (r * 10.0).round() / 10.0),
            summary: g.summary,
            igdb_url: g.url,
            igdb_name: Some(g.name),
            ..Self::default()
        }
    }
}

/// The game of this title among IGDB's answers, if any is: by its name, else
/// by another it goes by, compared as articles' titles are. What players made
/// of a game (mods, forks) and what is added to one are not it.
fn best_match(title: &str, games: Vec<IgdbGame>) -> Option<IgdbGame> {
    let wanted = wikipedia::words(title);
    let mut best: Option<(f64, IgdbGame)> = None;
    for g in games {
        let kind = g.game_type.as_ref().map(|t| t.name.to_lowercase()).unwrap_or_default();
        if ["mod", "fork", "update", "dlc"].contains(&kind.as_str()) {
            continue;
        }
        let other = g.alternative_names.iter();
        let other = other
            .filter_map(|n| wikipedia::coverage(&wanted, &n.name))
            .reduce(f64::max);
        // Its own name first, between two that match as well.
        let own = wikipedia::coverage(&wanted, &g.name).map(|s| s + 0.01);
        if let Some(score) = own.into_iter().chain(other).reduce(f64::max)
            && best.as_ref().is_none_or(|(s, _)| score > *s)
        {
            best = Some((score, g));
        }
    }
    best.map(|(_, g)| g)
}

/// Unix seconds → YYYY-MM-DD (UTC).
fn format_date(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The cache file of a game's details: by console and title, and by the
/// content of its YAML file, so that editing that file takes effect at once.
/// PlayStation games keep the keys they had before other consoles.
fn details_path(catalog: &Catalog, console: Platform, title: &str, overrides: Option<&Overrides>) -> PathBuf {
    let prefix = match console {
        Platform::Ps1 => String::new(),
        other => format!("{}\n", other.key()),
    };
    let key = match overrides {
        Some(o) if *o != Overrides::default() => cache_key(&format!("{prefix}{title}\n{o:?}")),
        _ => cache_key(&format!("{prefix}{title}")),
    };
    catalog.cache.join("details").join(format!("{key}.json"))
}

/// Details already in the cache, without fetching anything.
pub async fn cached(
    catalog: &Catalog,
    console: impl Into<Platform>,
    title: &str,
    overrides: Option<&Overrides>,
) -> Option<Details> {
    let console = console.into();
    let bytes = tokio::fs::read(details_path(catalog, console, title, overrides))
        .await
        .ok()?;
    serde_json::from_slice::<Option<Details>>(&bytes).ok().flatten()
}

/// A title without the edition Redump names after a dash: "Dragon Ball Z -
/// Budokai 3 - Collector's Edition" → "Dragon Ball Z - Budokai 3" (the
/// articles are the games', not their editions').
fn without_edition(title: &str) -> &str {
    match title.rsplit_once(" - ") {
        Some((game, edition))
            if edition.ends_with(" Edition")
                || ["Greatest Hits", "Platinum", "Best", "Essentials", "Director's Cut"].contains(&edition) =>
        {
            without_edition(game)
        }
        _ => title,
    }
}

/// The titles to search a game's details by, in order: the full title, then
/// without its edition. "Bomberman - Party Edition" is a game of its own
/// (without it, "Bomberman" matches nothing); "… - Collector's Edition"
/// has no article, the game has.
fn search_titles(title: &str) -> Vec<&str> {
    let base = without_edition(title);
    if base == title { vec![title] } else { vec![title, base] }
}

/// Game details from Wikipedia/Wikidata and IGDB (when configured), cached.
/// `tags` (Redump's) tell which Wikipedias to search, besides English.
/// Titles whose last lookup failed (Wikimedia rate limits), and when: they
/// are not looked up again before `RETRY_AFTER`, whoever asks (game pages
/// or the background prefetch), so that retries do not prolong the limit.
static FAILED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, Failed>>> =
    std::sync::LazyLock::new(Default::default);

struct Failed {
    at: Instant,
    /// What was found all the same, and for which file of the cache (it is
    /// not kept there).
    found: Option<(PathBuf, Details)>,
}

pub const RETRY_AFTER: Duration = Duration::from_secs(15 * 60);
pub const REFUSED: Duration = Duration::from_secs(60);

/// Whether a title's last lookup was refused, not long ago. The next ones
/// would be too: `REFUSED` is a good wait before another.
pub fn failed_recently(title: &str) -> bool {
    let failed = FAILED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    failed.get(title).is_some_and(|f| f.at.elapsed() < RETRY_AFTER)
}

/// `found`: the part that was, if any.
fn set_failed(title: &str, failed: bool, found: Option<(PathBuf, Details)>) {
    let mut map = FAILED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if failed {
        let at = Instant::now();
        map.insert(title.to_owned(), Failed { at, found });
    } else {
        map.remove(title);
    }
}

/// What the last lookup, refused in part, found.
fn found_in_part(title: &str, path: &std::path::Path) -> Option<Details> {
    let failed = FAILED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (of, details) = failed.get(title)?.found.as_ref()?;
    (of == path).then(|| details.clone())
}

/// What is known without waiting for anyone.
pub struct Known {
    pub details: Option<Details>,
    /// Whether it says all there is: false when nobody looked yet.
    pub looked_up: bool,
}

/// Details already in the cache, however old, "nothing found" included; or
/// the part the last lookup found.
pub async fn known(
    catalog: &Catalog,
    console: impl Into<Platform>,
    title: &str,
    overrides: Option<&Overrides>,
) -> Known {
    known_at(&details_path(catalog, console.into(), title, overrides), title).await
}

async fn known_at(path: &std::path::Path, title: &str) -> Known {
    let kept = tokio::fs::read(path).await.ok();
    let kept = kept.and_then(|b| serde_json::from_slice::<Option<Details>>(&b).ok());
    Known {
        looked_up: kept.is_some(),
        details: kept.flatten().or_else(|| found_in_part(title, path)),
    }
}

/// `overrides`: the game's YAML file, whose pages replace the search.
pub async fn details(
    catalog: &Catalog,
    igdb: Option<&Igdb>,
    console: impl Into<Platform>,
    title: &str,
    tags: &[String],
    overrides: Option<&Overrides>,
) -> Option<Details> {
    let console = console.into();
    let path = details_path(catalog, console, title, overrides);
    if details_fresh(&path) || !catalog.online || failed_recently(title) {
        return known(catalog, console, title, overrides).await.details;
    }
    let platform = names_of(console);
    let searches = search_titles(title);
    let wiki = match overrides.filter(|o| o.pins_wiki()) {
        Some(o) => wikipedia::pinned(&catalog.http, platform, o).await,
        None => {
            let languages = wikipedia::languages(tags);
            let mut found = Ok(None);
            for search in &searches {
                found = wikipedia::lookup(&catalog.http, platform, search, &languages).await;
                if !matches!(found, Ok(None)) {
                    break;
                }
            }
            found
        }
    };
    let igdb = match (igdb, overrides.and_then(Overrides::igdb_slug)) {
        (Some(igdb), Some(slug)) => igdb.by_slug(&catalog.http, &slug).await,
        (Some(igdb), None) => {
            let mut found = Ok(None);
            for search in &searches {
                found = igdb.search(&catalog.http, platform, search).await;
                if !matches!(found, Ok(None)) {
                    break;
                }
            }
            found
        }
        (None, _) => Ok(None),
    };
    for e in [wiki.as_ref().err(), igdb.as_ref().err()].into_iter().flatten() {
        tracing::warn!(title, error = %e, "game details lookup failed");
    }
    let igdb = igdb.ok().flatten();
    let Ok(wiki) = wiki else {
        // Rate-limited, or offline: retried later, nothing kept meanwhile.
        let found = without_wikipedia(cached(catalog, console, title, overrides).await, igdb);
        set_failed(title, true, found.clone().map(|d| (path, d)));
        return found;
    };
    let details = match (wiki, igdb) {
        (Some(w), Some(i)) => Some(w.merge(i)),
        (w, i) => w.or(i),
    };
    let partial = details.as_ref().is_some_and(|d| d.partial);
    let part = details.clone().filter(|_| partial).map(|d| (path.clone(), d));
    set_failed(title, partial, part);
    if partial {
        // Keep what the cache has (if anything) for when this fails again.
        return details;
    }
    let _ = write_atomic(&path, &serde_json::to_vec(&details).unwrap_or_default()).await;
    details
}

/// What to show of a game when Wikipedia refused: what was kept, if that came
/// from Wikipedia; else what IGDB says now, which is only part of it.
fn without_wikipedia(kept: Option<Details>, igdb: Option<Details>) -> Option<Details> {
    let complete = kept.as_ref().is_some_and(|d| d.wikipedia_url.is_some());
    match igdb {
        Some(i) if !complete => Some(Details { partial: true, ..i }),
        _ => kept,
    }
}

/// Whether to look a game's details up again: none kept, or old ones, and
/// not refused lately.
pub fn wanted(catalog: &Catalog, console: impl Into<Platform>, title: &str, overrides: Option<&Overrides>) -> bool {
    let console = console.into();
    catalog.online && !details_fresh(&details_path(catalog, console, title, overrides)) && !failed_recently(title)
}

/// Wikipedia (summary) and Wikidata (genres, companies, modes, date).
mod wikipedia {
    use std::collections::HashMap;

    use serde::Deserialize;
    use serde_json::Value;

    use super::{Details, Names, encode_path_segment};

    #[derive(Deserialize)]
    struct Summary {
        title: String,
        description: Option<String>,
        extract: Option<String>,
        wikibase_item: Option<String>,
        content_urls: Option<Urls>,
    }

    #[derive(Deserialize)]
    struct Urls {
        desktop: Url,
    }

    #[derive(Deserialize)]
    struct Url {
        page: String,
    }

    /// The words of a title, to compare titles: lowercase, accents folded,
    /// punctuation dropped.
    pub(super) fn words(s: &str) -> Vec<String> {
        let folded: String = s
            .to_lowercase()
            .chars()
            .map(|c| match c {
                'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
                'ç' => 'c',
                'è' | 'é' | 'ê' | 'ë' => 'e',
                'ì' | 'í' | 'î' | 'ï' => 'i',
                'ñ' => 'n',
                'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => 'o',
                'ù' | 'ú' | 'û' | 'ü' => 'u',
                'ý' | 'ÿ' => 'y',
                c => c,
            })
            .collect();
        folded
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// How well an article title matches the game's title: the words they
    /// share, out of all their words (without the article's "(video game)"
    /// qualifier), at least 3/4. The article "Crash Bandicoot: Warped"
    /// matches the game "Crash Bandicoot 3 - Warped", and "Dragon Ball GT:
    /// Final Bout" matches "Dragon Ball - Final Bout"; "Crash Bandicoot"
    /// does not match the former, nor "Destruction Derby" the game
    /// "Destruction Derby 2". A number the game's title lacks rules an
    /// article out (a sequel). A leading possessive brand may be left out:
    /// "Disney's Tarzan" is "Tarzan (1999 video game)".
    pub(super) fn coverage(wanted: &[String], article: &str) -> Option<f64> {
        use std::collections::HashSet;
        let found = words(article.split(" (").next().unwrap_or(article));
        let found: HashSet<&String> = found.iter().collect();
        let number = |w: &str| {
            w.bytes().all(|b| b.is_ascii_digit()) || ["ii", "iii", "iv", "vi", "vii", "viii", "ix"].contains(&w)
        };
        let score = |wanted: &[String]| -> Option<f64> {
            let wanted: HashSet<&String> = wanted.iter().collect();
            if found.is_empty() || found.iter().any(|w| number(w) && !wanted.contains(w)) {
                return None;
            }
            let share = wanted.intersection(&found).count() as f64 / wanted.union(&found).count() as f64;
            (share >= 0.75).then_some(share)
        };
        let full = score(wanted);
        // "disney" "s" "tarzan": without the possessive brand.
        let branded = (wanted.len() > 2 && wanted[1] == "s")
            .then(|| score(&wanted[2..]))
            .flatten();
        full.into_iter().chain(branded).reduce(f64::max)
    }

    /// "Disney's Action Game featuring Hercules" → "Disney's Action Game
    /// Featuring Hercules": redirects often use title case.
    fn title_case(s: &str) -> String {
        s.split(' ')
            .map(|w| {
                let mut c = w.chars();
                c.next()
                    .map(|f| f.to_uppercase().chain(c).collect())
                    .unwrap_or_default()
            })
            .collect::<Vec<String>>()
            .join(" ")
    }

    /// "video game" in the languages of the regions Redump names.
    fn game_word(lang: &str) -> &'static str {
        match lang {
            "fr" => "jeu vidéo",
            "de" => "Videospiel",
            "es" => "videojuego",
            "it" => "videogioco",
            "nl" => "computerspel",
            "sv" => "datorspel",
            "pt" => "jogo eletrônico",
            _ => "video game",
        }
    }

    /// Whether an article's short description is a game's (not a series').
    pub(super) fn is_game(description: &str) -> bool {
        let d = description.to_lowercase();
        // "1999 action role-playing game", "1997 platform game": in English,
        // a game of a genre is a video game, unless said otherwise.
        let english = (d.contains(" game") || d.starts_with("game"))
            && ![
                "board game",
                "card game",
                "tabletop",
                "game show",
                "dice game",
                "gamebook",
            ]
            .iter()
            .any(|w| d.contains(w));
        let game = english
            || [
                "video game",
                "jeu vidéo",
                "videospiel",
                "computerspiel",
                "videojuego",
                "videogioco",
                "videogame",
                "computerspel",
                "datorspel",
                "jogo eletrônico",
            ]
            .iter()
            .any(|w| d.contains(w));
        let series = [
            "game series",
            "series of",
            "franchise",
            "série de jeux",
            "spielereihe",
            "videospielreihe",
            "serie de videojuegos",
            "serie di videogiochi",
        ]
        .iter()
        .any(|w| d.contains(w));
        game && !series
    }

    /// The Wikipedia languages worth searching for a game of these Redump
    /// tags, besides English: those of single-country releases, when the
    /// disc has no English.
    pub fn languages(tags: &[String]) -> Vec<&'static str> {
        let english = tags.iter().any(|t| t.split(',').any(|l| l.trim() == "En"));
        if english {
            return Vec::new();
        }
        tags.iter()
            .flat_map(|t| t.split(", "))
            .filter_map(|region| match region {
                "France" => Some("fr"),
                "Germany" => Some("de"),
                "Spain" => Some("es"),
                "Italy" => Some("it"),
                "Netherlands" => Some("nl"),
                "Sweden" => Some("sv"),
                "Brazil" | "Portugal" => Some("pt"),
                _ => None,
            })
            .collect()
    }

    async fn summary(http: &reqwest::Client, lang: &str, page: &str) -> anyhow::Result<Option<Summary>> {
        // Follows redirects: "Crash Bandicoot 3: Warped" leads to its article.
        let url = format!(
            "https://{lang}.wikipedia.org/api/rest_v1/page/summary/{}",
            encode_path_segment(&page.replace(' ', "_"))
        );
        let resp = http.get(&url).send().await?;
        // No such article; anything else (rate limits: 429) is an error, so
        // that the lookup is retried rather than cached as "nothing found".
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Ok(Some(resp.error_for_status()?.json().await?))
    }

    /// The game's article on one Wikipedia: from a search, or the title
    /// itself as a page name (with the colon Redump writes as " - ").
    /// Whether an article mentions the console: "PlayStation", but not as
    /// part of "PlayStation 2" (or 3...).
    pub(super) fn mentions(text: &str, name: &str) -> bool {
        text.match_indices(name).any(|(at, _)| {
            let rest = text[at + name.len()..].trim_start_matches(' ');
            !rest.starts_with(|c: char| c.is_ascii_digit())
        })
    }

    async fn find(http: &reqwest::Client, platform: Names, lang: &str, title: &str) -> anyhow::Result<Option<Summary>> {
        let search: Value = http
            .get(format!("https://{lang}.wikipedia.org/w/api.php"))
            .query(&[
                ("action", "query"),
                ("list", "search"),
                ("srsearch", &format!("{title} {}", game_word(lang))),
                ("srlimit", "6"),
                ("srnamespace", "0"),
                ("format", "json"),
            ])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let wanted = words(title);
        // (page, is the game's own title): found by searching, or the title
        // itself, whose redirect is trusted ("Spyro 2: Gateway to Glimmer",
        // the European title, leads to "Spyro 2: Ripto's Rage!").
        let mut pages: Vec<(String, bool)> = search["query"]["search"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| r["title"].as_str())
            .filter(|t| coverage(&wanted, t).is_some())
            .take(4)
            .map(|t| (t.to_owned(), false))
            .collect();
        let colon = title.replace(" - ", ": ");
        for page in [title_case(&colon), title_case(title), colon, title.to_owned()] {
            pages.retain(|(p, _)| *p != page);
            pages.push((page, true));
        }
        let mut best: Option<(f64, Summary)> = None;
        for (page, own_title) in pages {
            let Some(summary) = summary(http, lang, &page).await? else {
                continue;
            };
            if !is_game(summary.description.as_deref().unwrap_or_default()) {
                continue;
            }
            let share = if own_title {
                1.0
            } else {
                match coverage(&wanted, &summary.title) {
                    Some(share) => share,
                    None => continue,
                }
            };
            let extract = summary.extract.as_deref().unwrap_or_default();
            // "Gran Turismo (1997 video game)" rather than a later remake.
            let score = share * 10.0
                + if mentions(extract, platform.name) { 2.0 } else { 0.0 }
                + if summary.title.contains('(') { 1.0 } else { 0.0 };
            if best.as_ref().is_none_or(|(s, _)| score > *s) {
                best = Some((score, summary));
            }
        }
        Ok(best.map(|(_, s)| s))
    }

    /// A game Wikipedia has no article on (in English, or the language of
    /// its release) may still have a Wikidata item: "Disney's The Little
    /// Mermaid II" only has a Russian article. Searched by label and alias,
    /// also without a possessive brand; details without a summary.
    async fn wikidata_only(http: &reqwest::Client, platform: Names, title: &str) -> anyhow::Result<Option<Details>> {
        let wanted = words(title);
        let colon = title.replace(" - ", ": ");
        // "Disney's The Little Mermaid II" → "The Little Mermaid II".
        let unbranded = title
            .split_once(' ')
            .filter(|(first, _)| first.ends_with("'s"))
            .map(|(_, rest)| rest.to_owned());
        let mut queries = vec![title.to_owned()];
        for q in [Some(colon), unbranded].into_iter().flatten() {
            if !queries.contains(&q) {
                queries.push(q);
            }
        }
        let mut best: Option<(f64, String, String)> = None;
        for query in queries {
            let resp: Value = http
                .get("https://www.wikidata.org/w/api.php")
                .query(&[
                    ("action", "wbsearchentities"),
                    ("search", query.as_str()),
                    ("language", "en"),
                    ("uselang", "en"),
                    ("type", "item"),
                    // Games come after series, films, episodes… of the same
                    // name ("Sitting Ducks": the eighth).
                    ("limit", "20"),
                    ("format", "json"),
                ])
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            for hit in resp["search"].as_array().into_iter().flatten() {
                let description = hit["description"].as_str().unwrap_or_default();
                if !is_game(description) {
                    continue;
                }
                // The label, or the alias the search matched.
                let names = [hit["label"].as_str(), hit["match"]["text"].as_str()];
                let Some(share) = names
                    .into_iter()
                    .flatten()
                    .filter_map(|n| coverage(&wanted, n))
                    .reduce(f64::max)
                else {
                    continue;
                };
                let Some(id) = hit["id"].as_str() else { continue };
                if best.as_ref().is_none_or(|(s, _, _)| share > *s) {
                    best = Some((share, id.to_owned(), description.to_owned()));
                }
            }
        }
        let Some((_, item, description)) = best else {
            return Ok(None);
        };
        // None when the item is for other platforms only.
        Ok(wikidata(http, platform, &item, false).await?.map(|d| Details {
            tagline: Some(description),
            ..d
        }))
    }

    /// A Wikidata item's English Wikipedia article and description.
    async fn entity_info(http: &reqwest::Client, item: &str) -> anyhow::Result<(Option<String>, Option<String>)> {
        let entity: Value = http
            .get(format!("https://www.wikidata.org/wiki/Special:EntityData/{item}.json"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let e = &entity["entities"][item];
        let article = e["sitelinks"]["enwiki"]["title"].as_str().map(str::to_owned);
        let description = e["descriptions"]["en"]["value"].as_str().map(str::to_owned);
        Ok((article, description))
    }

    /// The details from the pages a game's YAML file gives: its Wikipedia
    /// article, else its Wikidata item (and that item's English article,
    /// if any). Nothing is searched.
    pub async fn pinned(
        http: &reqwest::Client,
        platform: Names,
        o: &crate::overrides::Overrides,
    ) -> anyhow::Result<Option<Details>> {
        if let Some((lang, title)) = o.wikipedia_page() {
            let Some(page) = summary(http, &lang, &title).await? else {
                tracing::warn!(
                    lang,
                    title,
                    "the Wikipedia article a game's YAML file gives does not exist"
                );
                return Ok(None);
            };
            return finish(http, platform, page, (lang != "en").then_some(lang), true).await;
        }
        let Some(item) = o.wikidata_item() else { return Ok(None) };
        let (article, description) = entity_info(http, &item).await?;
        if let Some(title) = article
            && let Some(page) = summary(http, "en", &title).await?
        {
            return finish(http, platform, page, None, true).await;
        }
        Ok(wikidata(http, platform, &item, true).await?.map(|d| Details {
            tagline: description,
            ..d
        }))
    }

    /// Searches English Wikipedia for the game's article, then those of the
    /// game's other `languages`, going back to the English article of what
    /// they find when there is one.
    pub async fn lookup(
        http: &reqwest::Client,
        platform: Names,
        title: &str,
        languages: &[&str],
    ) -> anyhow::Result<Option<Details>> {
        let mut found = find(http, platform, "en", title).await?.map(|s| (s, None));
        for lang in languages {
            if found.is_some() {
                break;
            }
            let Some(local) = find(http, platform, lang, title).await? else {
                continue;
            };
            let english = match &local.wikibase_item {
                Some(item) => match entity_info(http, item).await?.0 {
                    Some(en) => summary(http, "en", &en).await?,
                    None => None,
                },
                None => None,
            };
            found = Some(match english {
                Some(en) => (en, None),
                None => (local, Some((*lang).to_owned())),
            });
        }
        let Some((summary, lang)) = found else {
            // No article: Wikidata may still know the game.
            return wikidata_only(http, platform, title).await;
        };
        finish(http, platform, summary, lang, false).await
    }

    /// The details of an article: its summary, its Wikidata item's data,
    /// and what that lacks from its infobox (English articles). `lang`:
    /// the article's language, when not English. `any_platform`: the
    /// article was given, not searched (see `wikidata`).
    async fn finish(
        http: &reqwest::Client,
        platform: Names,
        summary: Summary,
        lang: Option<String>,
        any_platform: bool,
    ) -> anyhow::Result<Option<Details>> {
        let page = summary.title.clone();
        let source = match &lang {
            Some(lang) => format!("Wikipedia ({lang})"),
            None => "Wikipedia".to_owned(),
        };
        let mut details = Details {
            summary_source: summary.extract.as_ref().map(|_| source),
            summary: summary.extract,
            tagline: summary.description,
            wikipedia_url: summary.content_urls.map(|u| u.desktop.page),
            ..Details::default()
        };
        if let Some(item) = summary.wikibase_item {
            // Wikidata is a bonus: a failure there keeps the summary.
            match wikidata(http, platform, &item, any_platform).await {
                Ok(Some(d)) => details = details.merge(d),
                Ok(None) => return Ok(None),
                Err(e) => {
                    tracing::warn!(item, error = %e, "Wikidata lookup failed");
                    details.partial = true;
                }
            }
        }
        // What Wikidata lacks, from the English article's infobox.
        let lacking = details.developers.is_empty()
            || details.publishers.is_empty()
            || details.genres.is_empty()
            || details.modes.is_empty();
        if lacking && lang.is_none() {
            match wikitext(http, &page).await {
                Ok(Some(text)) => details = details.merge(from_infobox(&text)),
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(page, error = %e, "reading the article's infobox failed");
                    details.partial = true;
                }
            }
        }
        Ok(Some(details))
    }

    /// The wikitext of an English article's lead section (with its infobox).
    async fn wikitext(http: &reqwest::Client, page: &str) -> anyhow::Result<Option<String>> {
        let resp: Value = http
            .get("https://en.wikipedia.org/w/api.php")
            .query(&[
                ("action", "query"),
                ("prop", "revisions"),
                ("rvprop", "content"),
                ("rvslots", "main"),
                ("rvsection", "0"),
                ("titles", page),
                ("redirects", "1"),
                ("format", "json"),
                ("formatversion", "2"),
            ])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(resp["query"]["pages"][0]["revisions"][0]["slots"]["main"]["content"]
            .as_str()
            .map(str::to_owned))
    }

    fn from_infobox(text: &str) -> Details {
        let get = |name: &str| {
            crate::infobox::field(text, name)
                .map(|v| crate::infobox::values(&v))
                .unwrap_or_default()
        };
        Details {
            developers: get("developer"),
            publishers: get("publisher"),
            genres: get("genre"),
            modes: get("modes"),
            ..Details::default()
        }
    }

    /// Reads genres, companies, modes and the release date of an item.
    /// Returns `None` when the item is for other platforms only, unless
    /// `any_platform` (an item given by the game's YAML file).
    async fn wikidata(
        http: &reqwest::Client,
        platform: Names,
        item: &str,
        any_platform: bool,
    ) -> anyhow::Result<Option<Details>> {
        let entity: Value = http
            .get(format!("https://www.wikidata.org/wiki/Special:EntityData/{item}.json"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let claims = &entity["entities"][item]["claims"];
        let values = |prop: &str| -> Vec<Value> {
            claims[prop]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| {
                    c["mainsnak"]["datavalue"]["value"]
                        .as_object()
                        .cloned()
                        .map(Value::Object)
                })
                .collect()
        };
        let ids = |prop: &str| -> Vec<String> {
            values(prop)
                .iter()
                .filter_map(|v| v["id"].as_str().map(str::to_owned))
                .collect()
        };
        let platforms = ids("P400");
        if !any_platform && !platforms.is_empty() && !platforms.iter().any(|p| p == platform.wikidata) {
            return Ok(None);
        }
        let (genres, developers, publishers, modes) = (ids("P136"), ids("P178"), ids("P123"), ids("P404"));
        let all: Vec<&String> = genres
            .iter()
            .chain(&developers)
            .chain(&publishers)
            .chain(&modes)
            .collect();
        let mut labels: HashMap<String, String> = HashMap::new();
        for chunk in all.chunks(50) {
            let joined = chunk.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("|");
            let resp: Value = http
                .get("https://www.wikidata.org/w/api.php")
                .query(&[
                    ("action", "wbgetentities"),
                    ("ids", joined.as_str()),
                    ("props", "labels"),
                    // Names (companies) often only have a language-neutral label.
                    ("languages", "en|mul"),
                    ("format", "json"),
                ])
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            for id in chunk {
                let labels_of = &resp["entities"][id.as_str()]["labels"];
                if let Some(label) = labels_of["en"]["value"].as_str().or(labels_of["mul"]["value"].as_str()) {
                    labels.insert((*id).clone(), label.to_owned());
                }
            }
        }
        let names = |ids: &[String], tidy: fn(&str) -> String| -> Vec<String> {
            let mut out: Vec<String> = ids.iter().filter_map(|i| labels.get(i)).map(|l| tidy(l)).collect();
            out.dedup();
            out
        };
        let genre = |l: &str| capitalize(l.trim_end_matches(" video game").trim_end_matches(" game"));
        let mode = |l: &str| capitalize(l.trim_end_matches(" video game"));
        let release_date = values("P577")
            .iter()
            .filter_map(|v| v["time"].as_str())
            // "+1997-12-23T00:00:00Z"; precision below a day shows as -00.
            .filter_map(|t| t.get(1..11))
            .map(|d| d.replace("-00", ""))
            .min();
        Ok(Some(Details {
            genres: names(&genres, genre),
            developers: names(&developers, str::to_owned),
            publishers: names(&publishers, str::to_owned),
            modes: names(&modes, mode),
            release_date,
            ..Details::default()
        }))
    }

    fn capitalize(s: &str) -> String {
        let mut c = s.chars();
        c.next()
            .map(|f| f.to_uppercase().chain(c).collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_without_asking() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let known = |path: &std::path::Path| rt.block_on(known_at(path, "A Game Of This Test"));
        let path = std::env::temp_dir().join(format!("texel-known-{}.json", std::process::id()));
        let of = |name: &str| Details {
            summary: Some(name.to_owned()),
            ..Details::default()
        };
        // Nobody looked yet; then, refused in part.
        let k = known(&path);
        assert!(!k.looked_up && k.details.is_none());
        set_failed("A Game Of This Test", true, Some((path.clone(), of("part"))));
        let k = known(&path);
        assert!(!k.looked_up);
        assert_eq!(k.details.unwrap().summary.as_deref(), Some("part"));
        // (Another console's game of that title is not it.)
        assert!(known(&path.with_extension("other")).details.is_none());
        set_failed("A Game Of This Test", false, None);
        // Looked for, and not found; then found.
        std::fs::write(&path, "null").unwrap();
        let k = known(&path);
        assert!(k.looked_up && k.details.is_none());
        std::fs::write(&path, serde_json::to_vec(&Some(of("all"))).unwrap()).unwrap();
        assert_eq!(known(&path).details.unwrap().summary.as_deref(), Some("all"));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn editions_are_left_out_of_searches() {
        assert_eq!(
            without_edition("Dragon Ball Z - Budokai 3 - Collector's Edition"),
            "Dragon Ball Z - Budokai 3"
        );
        assert_eq!(without_edition("Gran Turismo - Platinum"), "Gran Turismo");
        assert_eq!(
            without_edition("Crash Bandicoot 3 - Warped"),
            "Crash Bandicoot 3 - Warped"
        );
        assert_eq!(without_edition("Sitting Ducks"), "Sitting Ducks");
        assert_eq!(
            search_titles("Bomberman - Party Edition"),
            ["Bomberman - Party Edition", "Bomberman"]
        );
        assert_eq!(search_titles("Sitting Ducks"), ["Sitting Ducks"]);
    }

    /// IGDB's answer, as it sends it: names and types.
    fn igdb(games: &[(&str, &str, &[&str])]) -> Vec<IgdbGame> {
        let games: Vec<_> = games
            .iter()
            .enumerate()
            .map(|(i, (name, kind, others))| {
                let others: Vec<_> = others
                    .iter()
                    .map(|n| serde_json::json!({ "id": 1, "name": n }))
                    .collect();
                serde_json::json!({
                    "id": i, "name": name, "url": format!("https://igdb/{i}"),
                    "game_type": { "id": 0, "type": kind }, "alternative_names": others,
                })
            })
            .collect();
        serde_json::from_value(games.into()).unwrap()
    }

    #[test]
    fn igdb_answers_are_compared_by_name() {
        let found = |title: &str, games: &[(&str, &str, &[&str])]| best_match(title, igdb(games)).map(|g| g.name);
        let waker = "The Legend of Zelda: The Wind Waker";
        let with_mod: &[(&str, &str, &[&str])] = &[
            ("The Legend of Zelda: The Wind Waker Multiplayer", "Mod", &[waker]),
            (waker, "Main Game", &[]),
        ];
        assert_eq!(found("The Legend of Zelda - The Wind Waker", with_mod).unwrap(), waker);
        assert!(found("The Legend of Zelda - The Wind Waker", &with_mod[..1]).is_none());
        // Sequels, listed first or alone.
        let sequel: &[(&str, &str, &[&str])] = &[
            ("Super Mario 64 2", "Main Game", &[]),
            ("Super Mario 64", "Main Game", &[]),
        ];
        assert_eq!(found("Super Mario 64", sequel).unwrap(), "Super Mario 64");
        assert!(found("Super Mario 64", &sequel[..1]).is_none());
        assert!(found("Daxter", &[("Jak and Daxter: The Lost Frontier", "Main Game", &[])]).is_none());
        // Another name does, after the game's own.
        let ports: &[(&str, &str, &[&str])] = &[
            ("Virtua Fighter PC", "Port", &["Virtua Fighter"]),
            ("Virtua Fighter", "Main Game", &[]),
        ];
        assert_eq!(found("Virtua Fighter", ports).unwrap(), "Virtua Fighter");
        assert_eq!(found("Virtua Fighter", &ports[..1]).unwrap(), "Virtua Fighter PC");
    }

    #[test]
    fn igdb_alone_is_partial_when_wikipedia_refuses() {
        let from = |wikipedia: bool, summary: &str| Details {
            summary: Some(summary.to_owned()),
            wikipedia_url: wikipedia.then(String::new),
            ..Details::default()
        };
        let shown = without_wikipedia(None, Some(from(false, "new"))).unwrap();
        assert!(shown.partial && shown.summary.as_deref() == Some("new"));
        let shown = without_wikipedia(Some(from(false, "old")), Some(from(false, "new"))).unwrap();
        assert!(shown.partial && shown.summary.as_deref() == Some("new"));
        let shown = without_wikipedia(Some(from(true, "old")), Some(from(false, "new"))).unwrap();
        assert_eq!(shown.summary.as_deref(), Some("old"));
        assert!(without_wikipedia(Some(from(false, "old")), None).is_some());
        assert!(without_wikipedia(None, None).is_none());
    }

    #[test]
    fn details_kept_before_names_were_compared_are_looked_up_again() {
        let path = std::env::temp_dir().join(format!("texel-details-{}.json", std::process::id()));
        let fresh = |json: &str| {
            std::fs::write(&path, json).unwrap();
            details_fresh(&path)
        };
        assert!(!fresh(r#"{"summary":"a mod","igdbUrl":"https://igdb/1"}"#));
        assert!(fresh(r#"{"igdbUrl":"https://igdb/1","igdbName":"Daxter"}"#));
        assert!(fresh(r#"{"wikipediaUrl":"https://wikipedia/1"}"#));
        assert!(fresh("null"));
        std::fs::remove_file(&path).unwrap();
        assert!(!details_fresh(&path));
    }

    #[test]
    fn console_mentions() {
        assert!(wikipedia::mentions(
            "released for the PlayStation and Sega Saturn",
            "PlayStation"
        ));
        assert!(wikipedia::mentions("for the PlayStation.", "PlayStation"));
        assert!(!wikipedia::mentions(
            "released for the PlayStation 2 in 2003",
            "PlayStation"
        ));
        assert!(wikipedia::mentions(
            "released for the PlayStation 2 in 2003",
            "PlayStation 2"
        ));
    }

    #[test]
    fn title_matching() {
        let wanted = wikipedia::words("Crash Bandicoot 3 - Warped");
        assert!(wikipedia::coverage(&wanted, "Crash Bandicoot: Warped").is_some());
        assert!(wikipedia::coverage(&wanted, "Crash Bandicoot").is_none());
        let wanted = wikipedia::words("Destruction Derby 2");
        assert!(wikipedia::coverage(&wanted, "Destruction Derby (video game)").is_none());
        assert_eq!(wikipedia::coverage(&wanted, "Destruction Derby 2"), Some(1.0));
        let wanted = wikipedia::words("Nickelodeon Les Razmoket a Paris - Le Film");
        assert!(wikipedia::coverage(&wanted, "Les Razmoket à Paris, le film (jeu vidéo)").is_some());
        let wanted = wikipedia::words("Gran Turismo");
        assert_eq!(
            wikipedia::coverage(&wanted, "Gran Turismo (1997 video game)"),
            Some(1.0)
        );
        assert!(wikipedia::coverage(&wanted, "Gran Turismo 2").is_none());
        let wanted = wikipedia::words("Disney's Tarzan");
        assert_eq!(wikipedia::coverage(&wanted, "Tarzan (1999 video game)"), Some(1.0));
        let wanted = wikipedia::words("Dragon Ball - Final Bout");
        assert!(wikipedia::coverage(&wanted, "Dragon Ball GT: Final Bout").is_some());
        assert!(wikipedia::coverage(&wanted, "Dragon Ball Z: Ultimate Battle 22").is_none());
        let wanted = wikipedia::words("Crash Bandicoot");
        assert!(wikipedia::coverage(&wanted, "Crash Bandicoot 2: Cortex Strikes Back").is_none());
    }

    #[test]
    fn game_descriptions() {
        for d in [
            "1997 video game",
            "1999 action role-playing game",
            "1997 platform game",
            "jeu vidéo sorti en 2000",
        ] {
            assert!(wikipedia::is_game(d), "{d}");
        }
        for d in [
            "video game series",
            "1993 board game",
            "American game show",
            "media franchise",
            "2000 film",
        ] {
            assert!(!wikipedia::is_game(d), "{d}");
        }
    }

    #[test]
    fn languages() {
        let tags = |t: &[&str]| t.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(wikipedia::languages(&tags(&["France"])), ["fr"]);
        assert!(wikipedia::languages(&tags(&["Europe", "En,Fr,De"])).is_empty());
        assert!(wikipedia::languages(&tags(&["France", "En,Fr"])).is_empty());
    }

    #[test]
    fn dates() {
        assert_eq!(format_date(0), "1970-01-01");
        assert_eq!(format_date(810_000_000), "1995-09-02");
    }
}
