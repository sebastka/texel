//! A Texel server the user signed in to: its library beside the one here,
//! its memory cards and save states, which the web app plays with too.
//!
//! The browser signs in (`connect`): the application opens the server's
//! page, listens on this computer for its answer, and gets a session of
//! its own, which is worth nothing without a secret that never left it.

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::{Method, StatusCode, Url};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::Digest;
use texel_library::codes::GameCodes;
use texel_library::details::Details;
use texel_library::platform::Platform;
use texel_library::scan::Console;
use texel_library::verify::FileCheck;

use crate::reads::Told;
use crate::{App, Entry, Event, StateSlot, lock};

/// What sets the server's things apart from those here, before their ids.
pub(crate) const PREFIX: &str = "server:";
/// The server's slots for save states come after those here.
pub(crate) const SLOTS_FROM: u8 = 100;

/// The server's id in one of ours, if it is the server's.
pub(crate) fn id_of(id: &str) -> Option<&str> {
    id.strip_prefix(PREFIX)
}

/// The session kept between runs: like the browser's cookie, a file of the
/// user's only.
#[derive(Clone, Serialize, Deserialize)]
struct Kept {
    url: String,
    token: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteGame {
    pub id: String,
    pub console: Platform,
    pub serial: Option<String>,
    pub title: String,
    pub tags: Vec<String>,
    pub error: Option<String>,
    pub discs: Vec<RemoteDisc>,
    #[serde(default)]
    pub size: u64,
    /// Redump's name for it.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub verified: Option<bool>,
    #[serde(default)]
    pub missing_discs: Vec<u32>,
    /// (Servers before D266 do not say.)
    #[serde(default)]
    pub net_yaroze: bool,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub details: Option<Details>,
    /// A cartridge's: all its versions'.
    #[serde(default)]
    pub regions: Vec<String>,
}

/// A cartridge, from its page there (`RemoteDetail` is the rest).
#[derive(Deserialize)]
pub(crate) struct RemoteVersion {
    #[serde(flatten)]
    pub game: RemoteGame,
    #[serde(skip)]
    pub details: Option<Details>,
    pub files: Vec<FileCheck>,
}

/// Another version of a cartridge.
#[derive(Deserialize)]
pub(crate) struct OtherVersion {
    pub id: String,
    pub tags: Vec<String>,
}

/// A game of the server's, as its page there has it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteDetail {
    #[serde(default)]
    pub path: String,
    pub volume_id: Option<String>,
    pub files: Vec<FileCheck>,
    pub redump_tracks: Option<usize>,
    pub details: Option<Details>,
    #[serde(default)]
    pub sbi: bool,
    #[serde(default)]
    pub links: std::collections::BTreeMap<String, String>,
    pub overrides_error: Option<String>,
    #[serde(default)]
    pub versions: Vec<OtherVersion>,
}

/// PS2 firmware other than BIOSes.
#[derive(Clone, Deserialize)]
pub(crate) struct RemoteFirmware {
    pub kind: String,
    pub file: String,
    pub sha1: String,
    pub version: String,
    pub date: Option<String>,
    pub model: Option<String>,
    pub verified: Option<bool>,
}

#[derive(Clone, Deserialize)]
pub(crate) struct RemoteDisc {
    pub id: String,
    #[serde(default)]
    pub number: u32,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteBios {
    pub id: String,
    pub console: Console,
    pub version: Option<String>,
    pub date: Option<String>,
    pub region: String,
    pub model: Option<String>,
    pub verified: Option<bool>,
    pub variant: Option<String>,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub sha1: String,
    #[serde(default)]
    pub verified_by: Option<String>,
    #[serde(default)]
    pub commit: Option<String>,
}

/// The program of a cartridge's chip, among the server's BIOSes.
#[derive(Clone, Deserialize)]
pub(crate) struct RemoteChip {
    pub id: String,
    /// (Of any console, those not known here too.)
    pub console: String,
    pub file: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteCard {
    pub id: u64,
    pub name: String,
    pub console: Console,
    pub updated_at: u64,
}

/// A disc's files, as the server lists them.
#[derive(Deserialize)]
pub(crate) struct RemoteFiles {
    pub cue: Option<String>,
    pub files: Vec<RemoteFile>,
    pub sbi: bool,
}

#[derive(Deserialize)]
pub(crate) struct RemoteConsole {
    pub console: Platform,
}

#[derive(Deserialize)]
pub(crate) struct RemoteFile {
    pub name: String,
    pub size: u64,
    pub version: String,
}

#[derive(Deserialize)]
struct RemoteState {
    slot: u8,
    #[serde(rename = "savedAt")]
    saved_at: u64,
    screenshot: bool,
    bios: Option<String>,
}

#[derive(Deserialize)]
struct Me {
    name: String,
}

/// The chips' programs in a list of BIOSes.
pub(crate) fn chips_among(list: &[u8]) -> Vec<RemoteChip> {
    let all: Vec<RemoteChip> = serde_json::from_slice(list).unwrap_or_default();
    all.into_iter()
        .filter(|b| b.file.contains(crate::cartridges::CHIP))
        .collect()
}

/// What the server has, as last listed.
#[derive(Default)]
pub(crate) struct Remote {
    pub games: Vec<RemoteGame>,
    pub bioses: Vec<RemoteBios>,
    pub firmware: Vec<RemoteFirmware>,
    pub chips: Vec<RemoteChip>,
    /// It keeps what games save in their cartridges.
    pub cartridges: bool,
    /// It has the Game Boy Advance's BIOS (`texel_player::ADVANCE_BIOS`).
    pub advance_bios: bool,
}

/// The server signed in to.
pub(crate) struct Link {
    http: reqwest::Client,
    url: String,
    token: String,
}

/// What the games were last played with, by their ids (`App::listed`).
const LAST_CARDS: &str = "last-cards";

/// How things are with the server.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerStatus {
    pub url: Option<String>,
    /// Who is signed in.
    pub user: Option<String>,
    /// Waiting for the user's answer in the browser.
    pub asking: bool,
    /// Why it cannot be used now.
    pub error: Option<String>,
}

#[derive(Default)]
pub(crate) struct ServerState {
    pub(crate) link: Option<Arc<Link>>,
    status: ServerStatus,
    /// The sign-in under way: an older one stops.
    asking: Option<tokio::task::JoinHandle<()>>,
}

/// An error answer of the server's.
#[derive(Debug)]
struct Refused(StatusCode, String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            StatusCode::UNAUTHORIZED => f.write_str("the server no longer knows this application: sign in again"),
            _ if !self.1.is_empty() => write!(f, "the server says: {}", self.1),
            s => write!(f, "the server answered {s}"),
        }
    }
}

impl std::error::Error for Refused {}

/// Whether the server would answer the same if asked again.
pub(crate) fn refused(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Refused>().is_some_and(|r| r.0.is_client_error())
}

/// The status a request was refused with (None: it had no answer).
pub(crate) fn status_of(e: &anyhow::Error) -> Option<u16> {
    e.downcast_ref::<Refused>().map(|r| r.0.as_u16())
}

impl Link {
    /// To no server, for tests.
    #[cfg(test)]
    pub fn nowhere() -> Self {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        Self {
            http: reqwest::Client::new(),
            url: "http://127.0.0.1:1".into(),
            token: String::new(),
        }
    }

    /// To a test's own.
    #[cfg(test)]
    pub fn at(url: String) -> Self {
        Self { url, ..Self::nowhere() }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<(&'static str, Vec<u8>)>,
    ) -> anyhow::Result<reqwest::Response> {
        let mut r = self
            .http
            .request(method, format!("{}/api/{path}", self.url))
            .bearer_auth(&self.token);
        if let Some((kind, body)) = body {
            r = r.header(reqwest::header::CONTENT_TYPE, kind).body(body);
        }
        let r = r.send().await.map_err(reqwest::Error::without_url)?;
        if r.status().is_success() {
            return Ok(r);
        }
        let status = r.status();
        let text = r.text().await.unwrap_or_default();
        Err(Refused(status, text.chars().take(200).collect()).into())
    }

    pub async fn json<T: DeserializeOwned>(&self, path: &str) -> anyhow::Result<T> {
        Ok(self.send(Method::GET, path, None).await?.json().await?)
    }

    /// An answer to read as it comes.
    pub async fn open(&self, path: &str) -> anyhow::Result<reqwest::Response> {
        self.send(Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: &serde_json::Value) -> anyhow::Result<reqwest::Response> {
        let body = Some(("application/json", body.to_string().into_bytes()));
        self.send(Method::POST, path, body).await
    }

    /// Tells what a game read of its disc.
    pub async fn tell_reads(&self, game: &str, told: &Told) -> anyhow::Result<()> {
        let body = serde_json::to_value(told)?;
        self.change(Method::POST, &format!("games/{game}/reads"), &body).await
    }

    pub async fn bytes(&self, path: &str) -> anyhow::Result<Vec<u8>> {
        Ok(self.send(Method::GET, path, None).await?.bytes().await?.to_vec())
    }

    /// A file of `size` bytes: the server gives no more than 16 MB
    /// at once of those it unpacks.
    pub async fn whole(&self, path: &str, size: u64) -> anyhow::Result<Vec<u8>> {
        const PART: u64 = 8 << 20;
        let mut all = Vec::with_capacity(size as usize);
        while (all.len() as u64) < size {
            let from = all.len() as u64;
            let part = self.range(path, from, PART.min(size - from)).await?;
            if part.is_empty() {
                break;
            }
            all.extend(part);
        }
        Ok(all)
    }

    /// A part of a file.
    pub async fn range(&self, path: &str, from: u64, size: u64) -> anyhow::Result<Vec<u8>> {
        let r = self
            .http
            .get(format!("{}/api/{path}", self.url))
            .bearer_auth(&self.token)
            .header(
                reqwest::header::RANGE,
                format!("bytes={from}-{}", (from + size).saturating_sub(1)),
            );
        let r = r.send().await.map_err(reqwest::Error::without_url)?;
        if !r.status().is_success() {
            return Err(Refused(r.status(), String::new()).into());
        }
        Ok(r.bytes().await?.to_vec())
    }

    pub async fn delete(&self, path: &str) -> anyhow::Result<()> {
        self.send(Method::DELETE, path, None).await.map(drop)
    }

    pub async fn put(&self, path: &str, body: Vec<u8>) -> anyhow::Result<()> {
        let body = Some(("application/octet-stream", body));
        self.send(Method::PUT, path, body).await.map(drop)
    }

    async fn change(&self, method: Method, path: &str, body: &serde_json::Value) -> anyhow::Result<()> {
        let body = Some(("application/json", body.to_string().into_bytes()));
        self.send(method, path, body).await.map(drop)
    }
}

/// The address the user gave, as requests start with it.
fn clean_url(given: &str) -> anyhow::Result<String> {
    let given = given.trim();
    let given = if given.contains("://") {
        given.to_owned()
    } else {
        format!("https://{given}")
    };
    let url = Url::parse(&given).context("that is not an address")?;
    ensure!(
        matches!(url.scheme(), "https" | "http") && url.has_host(),
        "that is not a server's address"
    );
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "the address must not have a name or a password"
    );
    Ok(url.origin().ascii_serialization())
}

fn random<const N: usize>() -> anyhow::Result<String> {
    let mut b = [0; N];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
    Ok(URL_SAFE_NO_PAD.encode(b))
}

/// Waits for the browser's answer: the code, or None when refused.
/// Blocking; `deadline` ends it.
fn wait_for_answer(listener: &TcpListener, state: &str, deadline: Instant) -> anyhow::Result<Option<String>> {
    listener.set_nonblocking(true)?;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                if let Ok(Some(answer)) = read_answer(stream, state) {
                    return Ok(answer);
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                ensure!(Instant::now() < deadline, "no answer from the browser");
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// Reads a request: None when it is not the answer waited for (another
/// program's, the page's icon).
fn read_answer(mut stream: TcpStream, state: &str) -> anyhow::Result<Option<Option<String>>> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut head = Vec::new();
    let mut buf = [0; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut buf)?;
        ensure!(n > 0 && head.len() < 16 << 10, "not a request");
        head.extend_from_slice(&buf[..n]);
    }
    let head = String::from_utf8_lossy(&head);
    let path = head
        .strip_prefix("GET ")
        .and_then(|r| r.split(' ').next())
        .unwrap_or_default();
    let query = Url::parse("http://localhost").and_then(|u| u.join(path)).ok();
    let get = |name: &str| {
        let q = query.as_ref()?;
        q.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned())
    };
    let answer = (get("state").as_deref() == Some(state)).then(|| get("code"));
    let (status, text) = match &answer {
        Some(Some(_)) => ("200 OK", "Signed in. You can close this page and go back to Texel."),
        Some(None) => ("200 OK", "Texel was not let in. You can close this page."),
        None => ("404 Not Found", "Nothing here."),
    };
    let page = format!(
        "<!doctype html><meta charset=utf-8><meta name=color-scheme content='light dark'><title>Texel</title>\
         <p style='font:1.1rem sans-serif;margin:20vh auto;max-width:30em;text-align:center'>{text}</p>"
    );
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nReferrer-Policy: no-referrer\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{page}",
        page.len()
    )?;
    Ok(answer)
}

fn computer() -> String {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    name.trim().to_owned()
}

impl App {
    fn session_file(&self) -> PathBuf {
        self.places.data.join("session.json")
    }

    /// The server signed in to before, if any (at the start).
    pub(crate) fn sign_in_again(&self) {
        let kept = std::fs::read(self.session_file())
            .ok()
            .and_then(|t| serde_json::from_slice::<Kept>(&t).ok());
        if let Some(k) = kept {
            let mut s = lock(&self.server);
            s.status.url = Some(k.url.clone());
            s.link = Some(Arc::new(self.link_to(k)));
        }
    }

    fn link_to(&self, k: Kept) -> Link {
        Link {
            http: self.catalog().http,
            url: k.url,
            token: k.token,
        }
    }

    pub(crate) fn link(&self) -> Option<Arc<Link>> {
        lock(&self.server).link.clone()
    }

    pub(crate) fn need_link(&self) -> anyhow::Result<Arc<Link>> {
        self.link().context("sign in to the server first")
    }

    pub fn server(&self) -> ServerStatus {
        lock(&self.server).status.clone()
    }

    fn server_status(&self, f: impl FnOnce(&mut ServerStatus)) {
        f(&mut lock(&self.server).status);
        self.tell(Event::Server);
    }

    /// Signs in to a server, with the browser: the page to open.
    /// `Event::Server` tells what came of it. Blocking: a moment.
    pub fn connect(self: &Arc<Self>, server: &str) -> anyhow::Result<String> {
        let url = clean_url(server)?;
        let http = self.catalog().http;
        #[derive(Deserialize)]
        struct Config {
            #[serde(rename = "visitors")]
            _visitors: bool,
        }
        self.runtime
            .block_on(async {
                let r = http.get(format!("{url}/api/auth/config")).send().await?;
                r.error_for_status()?.json::<Config>().await
            })
            .map_err(|e| {
                tracing::warn!(error = %e, "looking for a Texel server failed");
                anyhow::anyhow!("no Texel server answers at {url}")
            })?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let (secret, state) = (random::<32>()?, random::<16>()?);
        let challenge = URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(&secret));
        let mut page = Url::parse(&url)?;
        page.set_fragment(Some(&format!("/link/{port}/{challenge}/{state}/{}", computer())));

        let app = self.clone();
        let task = self.runtime.spawn(async move {
            let until = Instant::now() + Duration::from_secs(600);
            let answer = tokio::task::spawn_blocking(move || wait_for_answer(&listener, &state, until)).await;
            let done = match answer {
                Ok(Ok(Some(code))) => {
                    app.signed_in(Kept {
                        url,
                        token: format!("{code}.{secret}"),
                    })
                    .await
                }
                Ok(Ok(None)) => Err(anyhow::anyhow!("the browser refused")),
                Ok(Err(e)) => Err(e),
                Err(e) => Err(e.into()),
            };
            match done {
                Ok(()) => app.rescan(),
                Err(e) => {
                    app.server_status(|s| s.asking = false);
                    app.problem(format!("Signing in failed: {e:#}"));
                }
            }
        });
        if let Some(old) = lock(&self.server).asking.replace(task) {
            old.abort();
        }
        self.server_status(|s| s.asking = true);
        Ok(page.into())
    }

    async fn signed_in(&self, k: Kept) -> anyhow::Result<()> {
        let link = self.link_to(k.clone());
        let me: Me = link.json("me").await?;
        write_private(&self.session_file(), &serde_json::to_vec(&k)?)?;
        {
            let mut s = lock(&self.server);
            s.link = Some(Arc::new(link));
            s.status = ServerStatus {
                url: Some(k.url),
                user: Some(me.name),
                ..ServerStatus::default()
            };
        }
        self.tell(Event::Server);
        Ok(())
    }

    /// Signs out: the server forgets this application.
    pub fn disconnect(self: &Arc<Self>) {
        self.leave_room();
        let link = {
            let mut s = lock(&self.server);
            s.status = ServerStatus::default();
            s.link.take()
        };
        let _ = std::fs::remove_file(self.session_file());
        self.forget_listed();
        self.forget_bases();
        lock(&self.others).clear();
        self.tell(Event::Server);
        if let Some(link) = link {
            self.runtime.spawn(async move {
                if let Err(e) = link.send(Method::POST, "auth/logout", None).await {
                    tracing::warn!(error = %e, "signing out of the server failed");
                }
            });
        }
        self.rescan();
    }

    /// Lists what the server has; what goes wrong is in the status.
    pub(crate) async fn list_remote(&self) -> Option<Remote> {
        let link = self.link()?;
        let listed = async {
            let me: Me = link.json("me").await?;
            let (games, bioses) = tokio::try_join!(link.bytes("games"), link.bytes("bios"))?;
            // (Only listed: a server without it is as good.)
            let firmware = link.json("firmware").await.unwrap_or_default();
            let chips = link.bytes("bios?all=true").await.unwrap_or_default();
            let mut remote = Remote {
                games: serde_json::from_slice(&games)?,
                bioses: serde_json::from_slice(&bioses)?,
                firmware,
                chips: chips_among(&chips),
                cartridges: false,
                advance_bios: false,
            };
            // (Not in the list above, which older versions of this read.)
            let every: Vec<serde_json::Value> = link.json("bios?all=true").await.unwrap_or_default();
            remote.advance_bios = every.iter().any(|b| b["id"] == texel_player::ADVANCE_BIOS);
            for p in crate::cartridges::played().filter(|p| p.is_cartridge()) {
                let what = format!("cartridges-{}", p.key());
                // (Older servers have none.)
                match link.bytes(&format!("cartridges/{}", p.key())).await {
                    Ok(list) => {
                        remote.games.extend(serde_json::from_slice::<Vec<RemoteGame>>(&list)?);
                        remote.cartridges = true;
                        self.keep_listed(&what, &list);
                    }
                    Err(e) if refused(&e) => {}
                    Err(e) => return Err(e),
                }
            }
            self.keep_listed("games", &games);
            self.keep_listed("bios", &bioses);
            self.keep_listed("chips", &chips);
            if let Ok(cards) = link.bytes("cards").await {
                self.keep_listed("cards", &cards);
            }
            anyhow::Ok((me, remote))
        }
        .await;
        match listed {
            Ok((me, remote)) => {
                self.server_status(|s| {
                    s.user = Some(me.name);
                    s.error = None;
                });
                self.send_cards(&link).await;
                self.send_saves(&link).await;
                Some(remote)
            }
            Err(e) => {
                tracing::warn!(error = format!("{e:#}"), "listing the server's library failed");
                self.server_status(|s| {
                    s.error = Some(match e.downcast_ref::<Refused>() {
                        Some(r) => r.to_string(),
                        None => "the server does not answer".into(),
                    });
                });
                None
            }
        }
    }

    /// A game's picture on the server, kept here.
    pub(crate) async fn remote_cover(&self, id: &str) -> Option<PathBuf> {
        self.remote_image(id, "boxart").await
    }

    /// The same, of another kind: "title", "snap".
    pub(crate) async fn remote_image(&self, id: &str, kind: &str) -> Option<PathBuf> {
        let dir = if kind == "boxart" { "covers" } else { kind };
        let path = self.places.cache.join("server").join(dir).join(plain(id));
        if picture_kept(&path) {
            return Some(path);
        }
        let image = self.link()?.bytes(&format!("games/{id}/images/{kind}")).await.ok()?;
        // Without one, the server answers with nothing (older ones: a 404).
        if !is_picture(&image) {
            return None;
        }
        crate::write(&path, &image).ok()?;
        Some(path)
    }

    /// A game's codes; those kept with its download when the server does not
    /// answer.
    pub(crate) fn remote_codes(&self, id: &str) -> anyhow::Result<GameCodes> {
        let kept = self.kept_codes(id);
        let asked = if kept.is_some() && !self.server_answers() {
            Err(anyhow::anyhow!("the server does not answer"))
        } else {
            let link = self.need_link()?;
            self.runtime.block_on(link.bytes(&format!("games/{id}/codes")))
        };
        let codes = match asked {
            Ok(codes) => {
                self.keep_codes(id, &codes);
                codes
            }
            Err(e) => kept.ok_or(e)?,
        };
        Ok(serde_json::from_slice(&codes)?)
    }

    pub(crate) fn bios_file(&self, id: &str) -> PathBuf {
        self.places.cache.join("server/bios").join(plain(id))
    }

    /// The BIOS of this id: 16 digits of its SHA-1.
    pub(crate) fn remote_bios(&self, id: &str) -> anyhow::Result<Vec<u8>> {
        let good = |rom: &[u8]| hex::encode(sha1::Sha1::digest(rom)).starts_with(id);
        let path = self.bios_file(id);
        if let Ok(rom) = std::fs::read(&path)
            && good(&rom)
        {
            return Ok(rom);
        }
        let link = self.need_link()?;
        let rom = self.runtime.block_on(link.bytes(&format!("bios/{id}/data")))?;
        ensure!(good(&rom), "the server's BIOS came damaged");
        crate::write(&path, &rom)?;
        Ok(rom)
    }

    /// Tells the server a game starts: its activity page lists it.
    pub(crate) fn remote_played(&self, id: String) {
        if let Some(link) = self.link() {
            self.runtime.spawn(async move {
                let _ = link.send(Method::POST, &format!("games/{id}/played"), None).await;
            });
        }
    }

    // --- Save states ------------------------------------------------------------

    /// The server's states of a game, their pictures here. Blocking.
    pub fn server_states(&self, id: &str) -> anyhow::Result<Vec<StateSlot>> {
        let (Some(game), Some(link)) = (self.entry(id).and_then(|e| e.server), self.link()) else {
            return Ok(Vec::new());
        };
        self.runtime.block_on(async {
            let states: Vec<RemoteState> = link.json(&format!("games/{game}/states")).await?;
            let mut out = Vec::new();
            for slot in 1..=crate::SLOTS {
                let state = states.iter().find(|s| s.slot == slot);
                let mut picture = None;
                if let Some(s) = state.filter(|s| s.screenshot) {
                    let dir = self.places.cache.join("server/states").join(plain(&game));
                    let path = dir.join(format!("{slot}-{}.png", s.saved_at));
                    if !path.is_file() {
                        let shot = link.bytes(&format!("games/{game}/states/{slot}/screenshot")).await?;
                        crate::write(&path, &shot)?;
                    }
                    picture = Some(path);
                }
                out.push(StateSlot {
                    slot: SLOTS_FROM + slot,
                    saved: state.map(|s| s.saved_at),
                    picture,
                    bios: state.and_then(|s| s.bios.clone()),
                });
            }
            Ok(out)
        })
    }

    pub(crate) fn server_state(&self, game: &str, slot: u8) -> anyhow::Result<Vec<u8>> {
        let link = self.need_link()?;
        let path = format!("games/{game}/states/{}", slot - SLOTS_FROM);
        self.runtime.block_on(link.bytes(&path))
    }

    pub(crate) async fn put_server_state(
        &self,
        game: &str,
        slot: u8,
        saved: texel_player::Saved,
        bios: &str,
    ) -> anyhow::Result<()> {
        let link = self.need_link()?;
        let path = format!("games/{game}/states/{}", slot - SLOTS_FROM);
        let played_with = if bios.is_empty() {
            String::new()
        } else {
            format!("?bios={bios}")
        };
        link.put(&format!("{path}{played_with}"), saved.state).await?;
        if let Some(p) = saved.picture {
            link.put(&format!("{path}/screenshot"), p).await?;
        }
        Ok(())
    }

    pub(crate) fn delete_server_state(&self, game: &str, slot: u8) -> anyhow::Result<()> {
        let link = self.need_link()?;
        let path = format!("games/{game}/states/{}", slot - SLOTS_FROM);
        self.runtime.block_on(link.send(Method::DELETE, &path, None)).map(drop)
    }

    // --- Memory cards -------------------------------------------------------------

    /// Lists the server's cards of a console, in order. Blocking.
    pub(crate) fn server_cards(&self, console: Console) -> anyhow::Result<Vec<RemoteCard>> {
        let Some(link) = self.link() else {
            return Ok(Vec::new());
        };
        let asked = if self.server_answers() {
            self.runtime.block_on(link.bytes("cards"))
        } else {
            Err(anyhow::anyhow!("the server does not answer"))
        };
        let mut cards: Vec<RemoteCard> = match asked {
            Ok(cards) => {
                self.keep_listed("cards", &cards);
                serde_json::from_slice(&cards)?
            }
            // Those that are here too.
            Err(e) => {
                let mut kept: Vec<RemoteCard> = self.listed("cards").ok_or(e)?;
                kept.retain(|c| self.kept_card(&c.id.to_string()).is_file());
                kept
            }
        };
        cards.retain(|c| c.console == console);
        Ok(cards)
    }

    /// The memory cards a game was last played with on the server, as last
    /// asked: they are its cards here too.
    pub(crate) fn last_cards(&self, e: &Entry) -> Option<[String; 2]> {
        let id = e.server.as_ref()?;
        self.link()?;
        let all: HashMap<String, [Option<u64>; 2]> = self.listed(LAST_CARDS)?;
        let cards = all.get(id).filter(|c| c.iter().any(Option::is_some))?;
        Some(cards.map(|c| c.map(|c| format!("{PREFIX}{c}")).unwrap_or_default()))
    }

    /// Asks the server for them; whether they are others than before.
    pub(crate) async fn ask_last_cards(&self, e: &Entry) -> bool {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Last {
            last_cards: [Option<u64>; 2],
        }
        let (Some(id), Some(link)) = (&e.server, self.link().filter(|_| self.server_answers() && !e.cartridge)) else {
            return false;
        };
        let path = format!("games/{id}/last");
        // (A game does not wait long for it.)
        match tokio::time::timeout(Duration::from_secs(5), link.json::<Last>(&path)).await {
            Ok(Ok(last)) => self.keep_last_cards(id, last.last_cards),
            Ok(Err(e)) => {
                tracing::warn!(error = format!("{e:#}"), "asking which memory cards a game has failed");
                false
            }
            Err(_) => false,
        }
    }

    fn keep_last_cards(&self, id: &str, cards: [Option<u64>; 2]) -> bool {
        // (One at a time: it is read, changed and written.)
        static ONE: Mutex<()> = Mutex::new(());
        let _one = lock(&ONE);
        let mut all: HashMap<String, [Option<u64>; 2]> = self.listed(LAST_CARDS).unwrap_or_default();
        let new = all.insert(id.to_owned(), cards) != Some(cards);
        if new && let Ok(json) = serde_json::to_vec(&all) {
            self.keep_listed(LAST_CARDS, &json);
        }
        new
    }

    /// A game's page is shown: asks for its cards in the background;
    /// `Event::Game` tells when they are others.
    pub fn look_up_cards(self: &Arc<Self>, e: &Entry) {
        let (app, e) = (self.clone(), e.clone());
        self.runtime.spawn(async move {
            if app.ask_last_cards(&e).await {
                app.tell(Event::Game { id: e.id });
            }
        });
    }

    /// A game is played with these cards: the server's website puts them in
    /// its slots too, when they are all there.
    pub(crate) fn tell_cards(&self, e: &Entry, names: &[String; 2]) {
        let (Some(id), Some(link)) = (e.server.clone(), self.link().filter(|_| self.server_answers())) else {
            return;
        };
        let cards = names.each_ref().map(|n| id_of(n).and_then(|n| n.parse::<u64>().ok()));
        let there = names.iter().zip(&cards).all(|(n, c)| n.is_empty() || c.is_some());
        if !there || cards == [None, None] || !self.keep_last_cards(&id, cards) {
            return;
        }
        self.runtime.spawn(async move {
            let body = serde_json::json!({"cards": cards});
            if let Err(e) = link.change(Method::PUT, &format!("games/{id}/cards"), &body).await {
                tracing::warn!(error = format!("{e:#}"), "telling which memory cards a game has failed");
            }
        });
    }

    /// Changes not on the server yet: written here first, so that a save
    /// made while it does not answer is never lost.
    fn unsent(&self) -> PathBuf {
        self.places.data.join("unsent-cards")
    }

    pub(crate) fn server_card(&self, id: &str) -> anyhow::Result<Vec<u8>> {
        let link = self.need_link()?;
        self.runtime.block_on(async {
            self.send_cards(&link).await;
            // What could not be sent is newer than the server's.
            if let Ok(image) = std::fs::read(self.unsent().join(plain(id))) {
                return Ok(image);
            }
            let kept = self.kept_card(id);
            let asked = if self.server_answers() || !kept.is_file() {
                link.bytes(&format!("cards/{id}/data")).await
            } else {
                Err(anyhow::anyhow!("the server does not answer"))
            };
            match asked {
                Ok(image) => {
                    crate::write(&kept, &image)?;
                    // (A game being played goes on with the new one.)
                    if lock(&self.running).is_none() {
                        lock(&self.moved).remove(id);
                    }
                    Ok(image)
                }
                Err(e) => {
                    let image = std::fs::read(&kept).map_err(|_| e)?;
                    self.card_left(id);
                    Ok(image)
                }
            }
        })
    }

    /// A card as the server last had it, as far as is known here.
    fn kept_card(&self, id: &str) -> PathBuf {
        self.places.data.join("server-cards").join(plain(id))
    }

    /// The server was away while this card was used: it may have changed
    /// there since.
    fn card_left(&self, id: &str) {
        let _ = crate::write(&self.kept_card(id).with_extension("left"), b"");
    }

    /// Keeps a card's new image, and sends it in the background.
    pub(crate) fn put_server_card(self: &Arc<Self>, id: &str, image: &[u8]) -> anyhow::Result<()> {
        ensure!(id.bytes().all(|b| b.is_ascii_digit()), "not a card of the server's");
        let id = lock(&self.moved).get(id).cloned().unwrap_or_else(|| id.to_owned());
        crate::write(&self.unsent().join(id), image)?;
        let app = self.clone();
        self.runtime.spawn(async move {
            if let Some(link) = app.link() {
                app.send_cards(&link).await;
            }
        });
        Ok(())
    }

    /// Sends the cards changed, one sender at a time: the last image of
    /// each.
    async fn send_cards(&self, link: &Link) {
        let _one = self.sending.lock().await;
        let Ok(dir) = std::fs::read_dir(self.unsent()) else {
            return;
        };
        let mut told = false;
        for path in dir.flatten().map(|e| e.path()) {
            let Some(id) = path
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
            else {
                continue;
            };
            let Ok(image) = std::fs::read(&path) else { continue };
            match self.send_card(link, id, &image).await {
                // Unless it changed meanwhile: another sender comes.
                Ok(()) => {
                    if std::fs::read(&path).is_ok_and(|now| now == image) {
                        let _ = std::fs::remove_file(&path);
                    }
                }
                // (The others may still go: this one may be refused.)
                Err(e) => {
                    self.card_left(id);
                    if !told {
                        told = true;
                        self.problem(format!(
                            "A memory card is not on the server yet, and is kept here until it is: {e:#}"
                        ));
                    }
                }
            }
        }
    }

    /// Sends a card's image. When the server was away and the card changed
    /// there since: to a new card, so that both stay.
    async fn send_card(&self, link: &Link, id: &str, image: &[u8]) -> anyhow::Result<()> {
        let kept = self.kept_card(id);
        let left = kept.with_extension("left");
        if left.exists()
            && let Ok(base) = std::fs::read(&kept)
        {
            let theirs = link.bytes(&format!("cards/{id}/data")).await?;
            if theirs != base && theirs != image {
                return self.send_apart(link, id, image, &theirs).await;
            }
        }
        link.put(&format!("cards/{id}/data"), image.to_vec()).await?;
        crate::write(&kept, image)?;
        let _ = std::fs::remove_file(left);
        Ok(())
    }

    async fn send_apart(&self, link: &Link, id: &str, image: &[u8], theirs: &[u8]) -> anyhow::Result<()> {
        let cards: Vec<RemoteCard> = link.json("cards").await?;
        let card = cards.iter().find(|c| c.id.to_string() == id);
        let card = card.context("the card is no longer on the server")?;
        let on = computer();
        let name: String = card.name.chars().take(35).collect();
        let name = if on.is_empty() {
            format!("{name} (played offline)")
        } else {
            format!("{name} ({})", on.chars().take(20).collect::<String>())
        };
        let body = serde_json::json!({"console": card.console, "name": name});
        let new: RemoteCard = link.post("cards", &body).await?.json().await?;
        let there = new.id.to_string();
        link.put(&format!("cards/{there}/data"), image.to_vec()).await?;
        crate::write(&self.kept_card(&there), image)?;
        crate::write(&self.kept_card(id), theirs)?;
        let _ = std::fs::remove_file(self.kept_card(id).with_extension("left"));
        // A game that still plays with it saves to the new one.
        lock(&self.moved).insert(id.to_owned(), there);
        self.problem(format!(
            "The memory card {} changed on the server while it was out of reach. Your saves made here are on a new \
             card there: {name}.",
            card.name
        ));
        Ok(())
    }

    pub(crate) fn change_server_card(&self, id: Option<&str>, change: &CardChange<'_>) -> anyhow::Result<()> {
        let link = self.need_link()?;
        let path = id.map_or_else(|| "cards".to_owned(), |id| format!("cards/{id}"));
        let (method, body) = match change {
            CardChange::New(console, name) => (Method::POST, serde_json::json!({"console": console, "name": name})),
            CardChange::Rename(name) => (Method::PATCH, serde_json::json!({"name": name})),
            CardChange::Delete => (Method::DELETE, serde_json::Value::Null),
        };
        self.runtime.block_on(link.change(method, &path, &body))
    }
}

pub(crate) enum CardChange<'a> {
    New(Console, &'a str),
    Rename(&'a str),
    Delete,
}

/// An id of the server's as a file's name.
pub(crate) fn plain(id: &str) -> String {
    id.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' })
        .collect()
}

/// Whether an answer is a picture: the server's are PNG.
fn is_picture(data: &[u8]) -> bool {
    data.starts_with(b"\x89PNG")
}

/// Whether a picture is kept there. (Versions before D267 kept the server's
/// empty answers too.)
fn picture_kept(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

/// Writes a file only the user may read.
fn write_private(path: &Path, data: &[u8]) -> anyhow::Result<()> {
    let _ = std::fs::remove_file(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let Some(dir) = path.parent() else {
        bail!("no directory for the session");
    };
    std::fs::create_dir_all(dir)?;
    let mut f = options.open(path)?;
    f.write_all(data)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_origins() {
        let ok = |a: &str| clean_url(a).unwrap();
        assert_eq!(ok("texel.example.com"), "https://texel.example.com");
        assert_eq!(ok(" https://texel.example.com/#/games "), "https://texel.example.com");
        assert_eq!(ok("http://localhost:8080/"), "http://localhost:8080");
        for bad in ["", "ftp://x", "https://a:b@example.com", "https://"] {
            assert!(clean_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_empty_answer_is_no_picture() {
        assert!(is_picture(b"\x89PNG\r\n\x1a\n..."));
        assert!(!is_picture(b""));
        assert!(!is_picture(b"<!doctype html>"));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cover");
        assert!(!picture_kept(&path));
        std::fs::write(&path, b"").unwrap();
        assert!(!picture_kept(&path), "kept by an older version");
        std::fs::write(&path, b"\x89PNG").unwrap();
        assert!(picture_kept(&path));
    }

    #[test]
    fn only_the_answer_waited_for_counts() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let ask = move |path: &str| {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            let mut answer = String::new();
            let _ = s.read_to_string(&mut answer);
            answer
        };
        let browser = std::thread::spawn(move || {
            assert!(ask("/favicon.ico").starts_with("HTTP/1.1 404"));
            assert!(ask("/?code=bad&state=other").starts_with("HTTP/1.1 404"));
            ask("/?code=good&state=mine")
        });
        let until = Instant::now() + Duration::from_secs(10);
        let answer = wait_for_answer(&listener, "mine", until).unwrap();
        assert_eq!(answer.as_deref(), Some("good"));
        assert!(browser.join().unwrap().contains("Signed in"));
        assert!(wait_for_answer(&listener, "mine", Instant::now()).is_err());
    }
}
