//! HTTP routes: the JSON API, file downloads and the web app.

use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Serialize;
use tower::ServiceExt;
use tower_http::compression::CompressionLayer;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::set_header::SetResponseHeaderLayer;

use crate::artwork::{self, ImageKind};
use crate::auth::{self, Admin, CurrentUser, Viewer};
use crate::cartridge::Kind;
use crate::details;
use crate::library::{Console, Game, Platform};
use crate::limits::Client;
use std::collections::HashMap;
use texel_library::preview;

use crate::state::{AppState, DiscGroup, Identity};

type AppStateRef = State<Arc<AppState>>;

const MEMCARD_SIZE: usize = texel_ps1::MEMCARD_SIZE;
/// A PlayStation 2 memory card: 16384 pages of 512 bytes and 16 of ECC
/// (`texel_ps2::memcard::SIZE`).
const PS2_MEMCARD_SIZE: usize = 16_384 * (512 + 16);
/// The largest cartridge memory, 128 KiB, with a clock's data or four
/// Controller Paks.
const MAX_CARTRIDGE_SAVE: usize = (256 << 10) + 48;
/// Save states are compressed by the browser; their content is opaque here.
const MAX_STATE: usize = 32 << 20;
const MAX_SCREENSHOT: usize = 8 << 20;
const STATE_SLOTS: u8 = 4;

/// Where the page opens netplay's datagram sessions (`webtransport`),
/// when the server listens for them: `https://` the public name (any,
/// without `TEXEL_PUBLIC_URL`) and the port browsers reach.
fn datagram_source(state: &AppState) -> Option<String> {
    let port = *state.datagram_port.get()?;
    let host = state
        .config
        .public_url
        .as_deref()
        .and_then(|u| reqwest::Url::parse(u).ok())
        .and_then(|u| u.host_str().map(str::to_owned));
    Some(format!("https://{}:{port}", host.as_deref().unwrap_or("*")))
}

pub fn router(state: Arc<AppState>) -> Router {
    let web = state.config.web.clone();
    let api = Router::new()
        .route("/auth/config", get(auth::config))
        .route("/auth/login", post(auth::password_login))
        .route("/auth/register", post(auth::register))
        .route("/auth/invites/{token}", get(auth::invite))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/app", post(auth::allow_app).layer(DefaultBodyLimit::max(1024)))
        .route("/me", get(auth::me).patch(auth::update_me))
        .route("/users/{id}/avatar", get(auth::user_avatar))
        .route("/admin/users", get(auth::list_users))
        .route("/admin/users/{id}", axum::routing::delete(auth::delete_user))
        .route("/admin/users/{id}/reset", post(auth::reset_user))
        .route("/admin/invites", get(auth::list_invites).post(auth::create_invite))
        .route("/admin/invites/{id}", axum::routing::delete(auth::delete_invite))
        .route(
            "/admin/tokens",
            get(crate::access::list)
                .post(crate::access::create)
                .layer(DefaultBodyLimit::max(4096)),
        )
        .route("/admin/tokens/{id}", axum::routing::delete(crate::access::delete))
        .route("/admin/settings", get(crate::settings::get).put(crate::settings::put))
        .route("/admin/folders", get(unopened_folders))
        .route("/admin/activity", get(crate::activity::list))
        .route("/admin/played", get(crate::activity::played))
        .route("/admin/diagnostics", get(crate::diagnostics::list))
        .route("/admin/diagnostics/{id}", get(crate::diagnostics::get))
        .route(
            "/diagnostics",
            post(crate::diagnostics::start).layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/diagnostics/events",
            post(crate::diagnostics::events).layer(DefaultBodyLimit::max(256 << 10)),
        )
        .route(
            "/cards",
            get(list_cards).post(create_card).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/cards/{id}",
            axum::routing::patch(rename_card)
                .delete(delete_card)
                .layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/cards/{id}/data",
            get(get_card_data)
                .put(put_card_data)
                .layer(DefaultBodyLimit::max(PS2_MEMCARD_SIZE + 1024)),
        )
        .route("/cards/{id}/icons", get(get_card_icons))
        .route("/cards/{id}/saves/{save}", axum::routing::delete(delete_save))
        .route(
            "/cards/{id}/saves/{save}/copy",
            post(copy_save).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/bios", get(list_bios))
        .route("/bios/open", get(list_open_bios))
        .route("/catalog/{console}/{serial}", get(catalog))
        .route("/catalog/{console}/{serial}/images/{kind}", get(catalog_image))
        .route("/catalog/{console}/{serial}/codes", get(catalog_codes))
        .route("/catalog/{console}/{serial}/sbi", get(catalog_sbi))
        .route("/catalog/{console}/{serial}/details", get(catalog_details))
        .route("/firmware", get(list_firmware))
        .route("/bios/{id}/data", get(bios_data))
        .route("/games", get(list_games).layer(CompressionLayer::new()))
        .route("/cartridges", get(cartridge_counts))
        .route(
            "/cartridges/{console}",
            get(list_cartridges).layer(CompressionLayer::new()),
        )
        .route("/games/{id}", get(game_detail))
        .route("/games/{id}/files/{index}", get(game_file))
        .route("/games/{id}/files/{index}/blocks/{block}", get(game_block))
        .route(
            "/games/{id}/reads",
            get(crate::reads::get_reads)
                .post(crate::reads::add_reads)
                .layer(DefaultBodyLimit::max(64 << 10)),
        )
        .route("/games/{id}/sbi", get(game_sbi))
        .route("/games/{id}/codes", get(game_codes))
        .route("/games/{id}/images/{kind}", get(game_image))
        .route(
            "/games/{id}/cards",
            axum::routing::put(put_game_cards).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/games/{id}/played", post(crate::activity::game_started))
        .route("/games/{id}/states", get(list_states))
        .route("/games/{id}/bios", axum::routing::put(put_bios))
        .route("/games/{id}/last", get(last_used))
        .route(
            "/games/{id}/states/{slot}",
            get(get_state)
                .put(put_state)
                .delete(delete_state)
                .layer(DefaultBodyLimit::max(MAX_STATE)),
        )
        .route(
            "/games/{id}/states/{slot}/screenshot",
            get(get_screenshot)
                .put(put_screenshot)
                .layer(DefaultBodyLimit::max(MAX_SCREENSHOT)),
        )
        .route("/cartridge-saves", get(list_cartridge_saves))
        .route(
            "/games/{id}/save",
            get(get_cartridge_save)
                .put(put_cartridge_save)
                .delete(delete_cartridge_save)
                .layer(DefaultBodyLimit::max(MAX_CARTRIDGE_SAVE)),
        )
        .route("/library/rescan", post(rescan))
        .route("/netplay/host", get(crate::netplay::host))
        .route("/netplay/host/check", get(crate::netplay::may_host))
        .route("/netplay/ice", get(crate::netplay::ice))
        .route("/netplay/rooms/{code}", get(crate::netplay::room))
        .route("/netplay/join/{code}", get(crate::netplay::join));
    // The page connects to its own origin, and to netplay's datagram
    // endpoint when the server listens for it (another port: another
    // origin, which the policy must name).
    let connect = match datagram_source(&state) {
        Some(source) => format!("'self' {source}"),
        None => "'self'".to_owned(),
    };
    let csp = format!(
        "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; \
         img-src 'self' data: blob:; connect-src {connect}; worker-src 'self' blob:; object-src 'none'; \
         base-uri 'none'; frame-ancestors 'none'"
    );
    let headers = [
        // Cross-origin isolation, for SharedArrayBuffer (audio ring buffer).
        ("cross-origin-opener-policy", "same-origin".to_owned()),
        ("cross-origin-embedder-policy", "require-corp".to_owned()),
        ("cross-origin-resource-policy", "same-origin".to_owned()),
        ("x-content-type-options", "nosniff".to_owned()),
        ("referrer-policy", "no-referrer".to_owned()),
        ("content-security-policy", csp),
    ];
    let app = Router::new()
        .nest("/api", api)
        .route("/auth/oidc/login", get(auth::oidc_login))
        .route("/auth/oidc/callback", get(auth::oidc_callback))
        .route("/mcp", post(crate::mcp::serve).layer(DefaultBodyLimit::max(64 << 10)))
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(readyz));
    let mut app = web_app(app, &web)
        .layer(axum::middleware::from_fn(cache_control))
        .layer(axum::middleware::from_fn_with_state(state.clone(), auth::same_origin))
        .with_state(state);
    for (name, value) in headers {
        let name = HeaderName::from_static(name);
        let value = HeaderValue::from_str(&value).expect("the headers are ASCII");
        // A response may set a stricter policy of its own (users' pictures).
        app = if name == header::CONTENT_SECURITY_POLICY {
            app.layer(SetResponseHeaderLayer::if_not_present(name, value))
        } else {
            app.layer(SetResponseHeaderLayer::overriding(name, value))
        };
    }
    app.layer(tower_http::trace::TraceLayer::new_for_http())
}

/// The web app: its built files, and the page (`index.html`) for every path
/// it does not know. A built file that is not there (an older build's, asked
/// for by a page opened before an update) is not found: answered with the
/// page, it was taken for a broken one.
fn web_app<S: Clone + Send + Sync + 'static>(app: Router<S>, web: &std::path::Path) -> Router<S> {
    app.nest_service("/assets", ServeDir::new(web.join("assets")))
        .fallback_service(ServeDir::new(web).fallback(ServeFile::new(web.join("index.html"))))
}

/// The web app's caching: its built files (`/assets/`) are named by their
/// content's hash, so browsers keep them for good (the WebAssembly cores
/// are megabytes); the page itself (`index.html`, served for every other
/// path) is checked again each time, to pick up a new build, as is that an
/// asset is not found. The API sets its own.
async fn cache_control(req: Request, next: axum::middleware::Next) -> Response {
    let path = req.uri().path();
    let web =
        !path.starts_with("/api/") && !path.starts_with("/auth/") && !matches!(path, "/healthz" | "/readyz" | "/mcp");
    let asset = path.starts_with("/assets/");
    let mut resp = next.run(req).await;
    if !web || resp.headers().contains_key(header::CACHE_CONTROL) {
        return resp;
    }
    let html = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.starts_with("text/html"));
    let value = if asset && !html && (resp.status().is_success() || resp.status() == StatusCode::NOT_MODIFIED) {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(value));
    resp
}

fn forbidden() -> Response {
    (StatusCode::UNAUTHORIZED, "sign in first").into_response()
}

fn not_found(what: &str) -> Response {
    (StatusCode::NOT_FOUND, format!("{what} not found")).into_response()
}

/// The answer for a picture that does not exist: a success without content,
/// not a 404. Libraries have many games without pictures, asked for a
/// screenful at a time, and what guards servers against scanners (CrowdSec)
/// takes a burst of 404s for one. An `<img>` fails on it all the same.
fn no_picture() -> Response {
    (StatusCode::NO_CONTENT, [(header::CACHE_CONTROL, "no-cache")]).into_response()
}

async fn readyz(State(state): AppStateRef) -> Response {
    if !state.ready.load(Ordering::Relaxed) {
        (StatusCode::SERVICE_UNAVAILABLE, "scanning").into_response()
    } else if !state.db.ping().await {
        (StatusCode::SERVICE_UNAVAILABLE, "database unreachable").into_response()
    } else {
        "ready".into_response()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BiosJson {
    id: String,
    console: Platform,
    file: String,
    sha1: String,
    version: Option<String>,
    date: Option<String>,
    region: Cow<'static, str>,
    /// Redump's description, e.g. "SCPH-1002/DTL-H1002 (Version 2.0 05/10/95 E)",
    /// when the image is a known-good dump.
    model: Option<String>,
    /// Whether the SHA-1 is a known-good dump; `None` without the DAT.
    verified: Option<bool>,
    /// Who lists it as good: "Redump", or "libretro" for BIOSes Redump
    /// does not cover.
    verified_by: Option<&'static str>,
    /// What a non-console BIOS comes from, e.g. "PSP firmware 6.60".
    variant: Option<Cow<'static, str>>,
    /// For OpenBIOS: the PCSX-Redux commit it was built from.
    commit: Option<String>,
}

fn open_source(b: &crate::library::Bios) -> bool {
    b.open_source()
}

async fn list_bios(State(state): AppStateRef, _: CurrentUser, Query(q): Query<ListQuery>) -> Json<Vec<BiosJson>> {
    let lib = state.library.read().await.clone();
    Json(bios_json(&state, lib.bios.iter().filter(|b| q.lists(b.console))).await)
}

/// A visitor past their address's requests per minute (see `limits`):
/// the 429 to answer. Users are not limited.
fn visitor_limited(state: &AppState, viewer: &Viewer, client: Option<std::net::IpAddr>) -> Option<Response> {
    (viewer.user.is_none() && !state.visitor_limits.requests.allow(client)).then(|| {
        (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, "60")],
            "too many requests from this address: try again in a minute",
        )
            .into_response()
    })
}

/// The open-source BIOSes, for visitors (`Settings::visitors`): the only
/// part of the library they read.
async fn list_open_bios(State(state): AppStateRef, viewer: Viewer, Client(client): Client) -> Response {
    if !state.settings.read().await.visitors {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(limited) = visitor_limited(&state, &viewer, client) {
        return limited;
    }
    let lib = state.library.read().await.clone();
    Json(bios_json(&state, lib.bios.iter().filter(|b| open_source(b))).await).into_response()
}

pub async fn bios_json<'a>(state: &AppState, list: impl Iterator<Item = &'a crate::library::Bios>) -> Vec<BiosJson> {
    let mut out = Vec::new();
    for b in list {
        let (model, dat_loaded) = state.bios_model(b.console, &b.sha1).await;
        // OpenBIOS is built from source: no list of checksums can vouch for it.
        let checked = dat_loaded && !open_source(b);
        out.push(BiosJson {
            verified: checked.then_some(model.is_some()),
            verified_by: model.as_ref().map(|(_, by)| *by),
            model: model.map(|(m, _)| m),
            variant: b.variant.clone(),
            commit: b.commit.clone(),
            id: b.id.clone(),
            console: b.console,
            file: b.file.clone(),
            sha1: b.sha1.clone(),
            version: b.version.clone(),
            date: b.date.clone(),
            region: b.region.clone(),
        });
    }
    out
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CatalogJson {
    /// Redump's name, e.g. "Final Fantasy VII (Europe) (Disc 1)".
    name: String,
    title: String,
    tags: Vec<String>,
}

/// A cartridge's checksum and size, as `save_key` writes them:
/// `rom-<crc>-<size>`.
pub fn rom_key(key: &str) -> Option<(u32, u64)> {
    let (crc, size) = key.strip_prefix("rom-")?.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if crc.len() != 8 || !digits(crc) || !digits(size) || size.len() > 8 || size.starts_with('0') {
        return None;
    }
    Some((u32::from_str_radix(crc, 16).ok()?, u64::from_str_radix(size, 16).ok()?))
}

/// The console and Redump name of a serial (e.g. SLUS-01234), for the
/// catalog's routes, which describe a disc a player chose on their
/// computer: users, and visitors when they are allowed (names, covers,
/// codes, SBIs; never a game's file), so many requests a minute.
async fn catalog_name(
    state: &AppState,
    viewer: &Viewer,
    client: Option<std::net::IpAddr>,
    console: &str,
    serial: &str,
) -> Result<(Platform, String), Response> {
    if viewer.user.is_none() && !state.settings.read().await.visitors {
        return Err(StatusCode::UNAUTHORIZED.into_response());
    }
    if let Some(limited) = visitor_limited(state, viewer, client) {
        return Err(limited);
    }
    let console = Platform::ALL
        .into_iter()
        .find(|p| p.key() == console && (p.is_cartridge() || p.console().is_some()));
    let Some(console) = console.filter(|_| serial.len() <= 20) else {
        return Err(StatusCode::NOT_FOUND.into_response());
    };
    let dats = state.dats.read().await.clone();
    let dats = dats.get(console);
    let name = if console.is_cartridge() {
        rom_key(serial)
            .and_then(|(crc, size)| dats.by_crc(crc, size))
            .map(|(_, rom)| texel_library::cartridge::stem(&rom.name).to_owned())
    } else {
        dats.identify(Some(serial), &[], "")
    };
    match name {
        Some(name) => Ok((console, name)),
        None => Err(StatusCode::NOT_FOUND.into_response()),
    }
}

async fn catalog(
    State(state): AppStateRef,
    viewer: Viewer,
    Client(client): Client,
    Path((console, serial)): Path<(String, String)>,
) -> Response {
    match catalog_name(&state, &viewer, client, &console, &serial).await {
        Ok((_, name)) => {
            let (title, tags) = crate::state::split_name(&name);
            Json(CatalogJson { name, title, tags }).into_response()
        }
        Err(r) => r,
    }
}

/// A serial's Redump name, title, tags and details (description, genres,
/// developers...), as a library game's: for discs from the players'
/// computers.
async fn catalog_details(
    State(state): AppStateRef,
    viewer: Viewer,
    Client(client): Client,
    Path((console, serial)): Path<(String, String)>,
    Query(q): Query<DetailsQuery>,
) -> Response {
    let (console, name) = match catalog_name(&state, &viewer, client, &console, &serial).await {
        Ok(found) => found,
        Err(r) => return r,
    };
    let (title, tags) = crate::state::split_name(&name);
    let identity = (title.as_str(), tags.as_slice());
    let (details, pending) = find_details(&state, console, identity, None, q.wait).await;
    // A cartridge's lists, for what was not found.
    let facts = match rom_key(&serial) {
        Some((crc, _)) => state.dats.read().await.get(console).facts(crc),
        None => None,
    };
    let details = match (details, facts) {
        (Some(d), Some(f)) => Some(d.or(f)),
        (d, f) => d.or(f),
    };
    Json(serde_json::json!({ "name": name, "title": title, "tags": tags, "details": details, "detailsPending": pending })).into_response()
}

/// A serial's cover (or other picture), as a library game's: for discs
/// from the players' computers.
async fn catalog_image(
    State(state): AppStateRef,
    viewer: Viewer,
    Client(client): Client,
    Path((console, serial, kind)): Path<(String, String, String)>,
    Query(size): Query<PictureQuery>,
    req: Request,
) -> Response {
    let Some(kind) = ImageKind::parse(&kind) else {
        return not_found("image kind");
    };
    let (console, name) = match catalog_name(&state, &viewer, client, &console, &serial).await {
        Ok(found) => found,
        // A serial nobody lists: homebrew, say.
        Err(r) if r.status() == StatusCode::NOT_FOUND => return no_picture(),
        Err(r) => return r,
    };
    match artwork::image(
        &state.catalog(),
        &state.dats.read().await.clone(),
        console,
        &name,
        None,
        kind,
    )
    .await
    {
        Some(path) => serve_picture(path, size, req).await,
        None => no_picture(),
    }
}

#[derive(serde::Deserialize)]
struct BuildQuery {
    /// DuckStation's hash of the disc's build (16 hex digits).
    build: Option<String>,
}

/// A PlayStation serial's cheat and patch codes, as a library game's: for
/// discs from the players' computers, whose build hash the page computes.
async fn catalog_codes(
    State(state): AppStateRef,
    viewer: Viewer,
    Client(client): Client,
    Path((console, serial)): Path<(String, String)>,
    Query(q): Query<BuildQuery>,
) -> Response {
    let (console, _) = match catalog_name(&state, &viewer, client, &console, &serial).await {
        Ok(found) => found,
        Err(r) => return r,
    };
    if console != Console::Ps1 {
        return Json(crate::codes::GameCodes::default()).into_response();
    }
    let build = q
        .build
        .filter(|b| b.len() == 16 && b.bytes().all(|c| c.is_ascii_hexdigit()));
    Json(crate::codes::for_serial(&state.codes.read().await.clone(), &serial, async move || build).await)
        .into_response()
}

/// A PlayStation serial's LibCrypt subchannel data (Redump's), for discs
/// from the players' computers chosen without their SBI file: when every
/// disc with that serial has the same (else 404: the page cannot tell).
async fn catalog_sbi(
    State(state): AppStateRef,
    viewer: Viewer,
    Client(client): Client,
    Path((console, serial)): Path<(String, String)>,
) -> Response {
    let (console, _) = match catalog_name(&state, &viewer, client, &console, &serial).await {
        Ok(found) => found,
        Err(r) => return r,
    };
    if console != Console::Ps1 {
        return StatusCode::NOT_FOUND.into_response();
    }
    match state.serial_sbi(&serial).await {
        Some(bytes) => ([(header::CONTENT_TYPE, "application/octet-stream")], bytes.to_vec()).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Firmware other than BIOSes, checked against Redump.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FirmwareJson {
    id: String,
    console: Platform,
    /// "dvd", "arcade", "mechacon" or "gamecube-drive".
    kind: &'static str,
    file: String,
    sha1: String,
    version: String,
    date: Option<String>,
    /// Redump's description, when the image is a known-good dump.
    model: Option<String>,
    /// Whether the SHA-1 is a known-good dump; `None` without the DAT.
    verified: Option<bool>,
}

async fn list_firmware(
    State(state): AppStateRef,
    _: CurrentUser,
    Query(q): Query<ListQuery>,
) -> Json<Vec<FirmwareJson>> {
    let lib = state.library.read().await.clone();
    // (Asked without `all`, by older desktop apps: the PS2's alone.)
    Json(firmware_json(&state, lib.firmware.iter().filter(|f| q.lists(f.kind.console()))).await)
}

pub async fn firmware_json<'a>(
    state: &AppState,
    list: impl Iterator<Item = &'a texel_library::scan::Firmware>,
) -> Vec<FirmwareJson> {
    let mut out = Vec::new();
    for f in list {
        let console = f.kind.console();
        let (model, dat_loaded) = state.bios_model(console, &f.sha1).await;
        out.push(FirmwareJson {
            id: f.id.clone(),
            console,
            kind: f.kind.as_str(),
            file: f.file.clone(),
            sha1: f.sha1.clone(),
            version: f.version.clone(),
            date: f.date.clone(),
            verified: dat_loaded.then_some(model.is_some()),
            model: model.map(|(m, _)| m),
        });
    }
    out
}

async fn serve_path(path: std::path::PathBuf, req: Request, content_type: &'static str) -> Response {
    // ServeFile handles Range and conditional requests.
    let mut resp = match ServeFile::new(path).oneshot(req).await {
        Ok(resp) => resp.into_response(),
        Err(e) => match e {},
    };
    if resp.status().is_success() {
        resp.headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    }
    resp
}

#[derive(serde::Deserialize)]
struct PictureQuery {
    /// `small`: for a list.
    size: Option<String>,
}

async fn serve_picture(path: std::path::PathBuf, size: PictureQuery, req: Request) -> Response {
    if size.size.as_deref() != Some("small") {
        return serve_path(path, req, "image/png").await;
    }
    let (path, kind) = texel_library::small::small(path).await;
    let mut resp = serve_path(path, req, kind).await;
    if resp.status().is_success() {
        // A list asks for hundreds: not again each time it is scrolled.
        resp.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=86400"),
        );
    }
    resp
}

async fn bios_data(
    State(state): AppStateRef,
    viewer: Viewer,
    Client(client): Client,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    let lib = state.library.read().await.clone();
    // The open-source ones, for visitors when they are allowed.
    let open = lib.bios(&id).is_some_and(open_source) && state.settings.read().await.visitors;
    let readable = viewer.may_read(&state, None, Some(&id));
    if !open && !readable {
        return forbidden();
    }
    // Visitors reading them as visitors (not as a room's members).
    if !readable && let Some(limited) = visitor_limited(&state, &viewer, client) {
        return limited;
    }
    match lib.bios(&id) {
        Some(b) if b.entry.is_none() => serve_path(b.path.clone(), req, "application/octet-stream").await,
        // In a zip: decompressed whole (a few MiB at most).
        Some(b) => {
            let b = b.clone();
            match tokio::task::spawn_blocking(move || crate::library::read_bios(&b)).await {
                Ok(Ok(rom)) => ([(header::CONTENT_TYPE, "application/octet-stream")], rom).into_response(),
                Ok(Err(e)) => {
                    tracing::warn!(error = %e, "reading a zipped BIOS failed");
                    StatusCode::INTERNAL_SERVER_ERROR.into_response()
                }
                Err(e) => {
                    tracing::warn!(error = %e, "reading a zipped BIOS failed");
                    StatusCode::INTERNAL_SERVER_ERROR.into_response()
                }
            }
        }
        None => not_found("BIOS"),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameJson {
    pub id: String,
    pub console: Platform,
    pub path: String,
    pub serial: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    pub error: Option<String>,
    /// Every disc of a multi-disc game in the library, this one included;
    /// empty otherwise.
    pub discs: Vec<crate::state::DiscRef>,
    /// The numbers of its other discs that Redump lists, not in the
    /// library.
    pub missing_discs: Vec<u32>,
    /// Listed apart.
    pub net_yaroze: bool,
    /// Its image keeps the disc's content, not its bytes: not verified.
    pub converted: bool,
}

pub async fn game_json(state: &AppState, g: &Game, groups: &HashMap<String, DiscGroup>) -> GameJson {
    GameJson {
        id: g.id.clone(),
        console: g.console,
        path: g.rel.clone(),
        serial: g.serial.clone(),
        identity: state.identify(g).await,
        error: g.error.clone(),
        discs: groups.get(&g.id).map(|gr| gr.discs.clone()).unwrap_or_default(),
        missing_discs: groups.get(&g.id).map(|gr| gr.missing.clone()).unwrap_or_default(),
        net_yaroze: g.net_yaroze,
        converted: g.converted(),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GameListJson {
    #[serde(flatten)]
    game: GameJson,
    /// From the cache only: the list never waits for third parties.
    details: Option<details::Details>,
    size: u64,
}

/// Which consoles' BIOSes and games to list: those Texel emulates, or
/// (`?all=true`) every one the library has (cartridge games excepted:
/// `list_cartridges`). Desktop applications from before
/// the others would fail to read a list with a console they do not know.
#[derive(serde::Deserialize)]
struct ListQuery {
    #[serde(default)]
    all: bool,
}

impl ListQuery {
    fn lists(&self, platform: Platform) -> bool {
        self.all || platform.console().is_some()
    }
}

async fn list_games(State(state): AppStateRef, _: CurrentUser, Query(q): Query<ListQuery>) -> Json<Vec<GameListJson>> {
    let lib = state.library.read().await.clone();
    let groups = state.disc_groups().await;
    let mut out = Vec::with_capacity(lib.games.len());
    for g in lib
        .games
        .iter()
        .filter(|g| q.lists(g.console) && !g.console.is_cartridge())
    {
        let game = game_json(&state, g, &groups).await;
        let details = if g.looked_up(game.identity.name.as_deref()) {
            details::cached(&state.catalog(), g.console, &game.identity.title, g.overrides.as_ref()).await
        } else {
            None
        };
        out.push(GameListJson {
            game,
            details,
            size: g.files.iter().map(|f| f.size).sum(),
        });
    }
    out.sort_by_key(|a| a.game.identity.title.to_lowercase());
    Json(out)
}

/// A console's cartridges: how many titles of each kind.
#[derive(Serialize)]
struct CartridgeCounts {
    console: Platform,
    /// Changes with the list: a page keeps the one it has until then.
    version: String,
    release: usize,
    prototype: usize,
    homebrew: usize,
}

async fn cartridge_counts(State(state): AppStateRef, _: CurrentUser) -> Json<Vec<CartridgeCounts>> {
    let titles = state.titles.read().await.clone();
    let counts = Platform::ALL.into_iter().filter(|p| p.is_cartridge()).map(|console| {
        let count = |kind| titles.of(console).iter().filter(|t| t.kind == kind).count();
        CartridgeCounts {
            console,
            version: titles.version.clone(),
            release: count(Kind::Release),
            prototype: count(Kind::Prototype),
            homebrew: count(Kind::Homebrew),
        }
    });
    Json(counts.collect())
}

/// A title, as the version shown for all of them.
#[derive(Serialize)]
struct TitleJson {
    #[serde(flatten)]
    game: GameListJson,
    kind: Kind,
    /// How many versions of it there are.
    versions: usize,
    /// All of theirs.
    regions: Vec<String>,
}

async fn list_cartridges(
    State(state): AppStateRef,
    _: CurrentUser,
    Path(console): Path<Platform>,
) -> Json<Vec<TitleJson>> {
    let lib = state.library.read().await.clone();
    let titles = state.titles.read().await.clone();
    let of: HashMap<&str, &Game> = lib
        .games
        .iter()
        .filter(|g| g.console == console)
        .map(|g| (g.id.as_str(), g))
        .collect();
    let mut out = Vec::new();
    for t in titles.of(console) {
        let Some(g) = t.versions.first().and_then(|id| of.get(id.as_str())) else {
            continue;
        };
        out.push(TitleJson {
            game: GameListJson {
                game: game_json(&state, g, &HashMap::new()).await,
                details: t.details.clone(),
                size: g.files.iter().map(|f| f.size).sum(),
            },
            kind: t.kind,
            versions: t.versions.len(),
            regions: t.regions.clone(),
        });
    }
    Json(out)
}

/// A version of a cartridge game.
#[derive(Serialize)]
struct VersionJson {
    id: String,
    tags: Vec<String>,
    verified: Option<bool>,
}

/// Every version of a cartridge's title, itself included, and what is known
/// of the title.
async fn versions_of(
    state: &AppState,
    lib: &crate::library::Library,
    g: &Game,
) -> (Vec<VersionJson>, Option<details::Details>, Option<Kind>) {
    let titles = state.titles.read().await.clone();
    let Some(title) = titles.of(g.console).iter().find(|t| t.versions.contains(&g.id)) else {
        return (Vec::new(), None, None);
    };
    let mut out = Vec::with_capacity(title.versions.len());
    for v in title.versions.iter().filter_map(|id| lib.game(id)) {
        let identity = state.identify(v).await;
        out.push(VersionJson {
            id: v.id.clone(),
            tags: identity.tags,
            verified: identity.verified,
        });
    }
    (out, title.details.clone(), Some(title.kind))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GameDetailJson {
    #[serde(flatten)]
    game: GameJson,
    volume_id: Option<String>,
    /// The CUE sheet; absent for single-file images.
    cue: Option<String>,
    /// The image files, checked against Redump.
    files: Vec<texel_library::verify::FileCheck>,
    /// How many tracks the matching Redump entry has.
    redump_tracks: Option<usize>,
    details: Option<details::Details>,
    /// The BIOS the game was last started with, or its save states use.
    last_bios: Option<String>,
    /// The memory cards the game was last played with (ids), in its slots.
    last_cards: [Option<u64>; 2],
    /// When the game last saved in its cartridge (Unix seconds).
    saved_at: Option<u64>,
    /// Whether the disc has an SBI file (LibCrypt protection).
    sbi: bool,
    /// Other pages about the game, from its YAML file: name → URL.
    links: std::collections::BTreeMap<String, String>,
    /// Why the game's YAML file was not used, when it is wrong.
    overrides_error: Option<String>,
    /// A cartridge's versions, itself included; none for discs.
    versions: Vec<VersionJson>,
    /// Its details are still being looked up: worth asking again.
    details_pending: bool,
    /// Wikipedia refused the last search: tried again some minutes later.
    details_refused: bool,
}

/// How long an answer waits for a game's details, when asked to.
const DETAILS_WAIT: std::time::Duration = std::time::Duration::from_millis(1500);

#[derive(serde::Deserialize)]
struct DetailsQuery {
    /// `false`: what is known now, and the rest when asked again. Desktop
    /// applications ask once.
    #[serde(default = "yes")]
    wait: bool,
}

fn yes() -> bool {
    true
}

static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A lookup under way, until dropped.
struct Looking((Platform, String));

static LOOKING: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<(Platform, String)>>> =
    std::sync::LazyLock::new(Default::default);

impl Looking {
    /// None when somebody else is at it.
    fn up(what: (Platform, String)) -> Option<Self> {
        let mut all = LOOKING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // (Made only then: dropped, it would end the other.)
        all.insert(what.clone()).then(|| Self(what))
    }
}

impl Drop for Looking {
    fn drop(&mut self) {
        let mut all = LOOKING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        all.remove(&self.0);
    }
}

/// A game's details, and whether they are still being looked up. What was
/// kept is shown however old it is: others are asked (Wikipedia may take its
/// time, or refuse) after the answer, for the next time. Only a game nobody
/// looked up yet is worth a wait, or asking again.
async fn find_details(
    state: &std::sync::Arc<AppState>,
    console: impl Into<Platform>,
    (title, tags): (&str, &[String]),
    overrides: Option<&texel_library::overrides::Overrides>,
    wait: bool,
) -> (Option<details::Details>, bool) {
    let (catalog, console) = (state.catalog(), console.into());
    let mut lookup = None;
    if details::wanted(&catalog, console, title, overrides)
        && let Some(looking) = Looking::up((console, title.to_owned()))
    {
        let (catalog, state) = (catalog.clone(), state.clone());
        let (title, tags, overrides) = (title.to_owned(), tags.to_vec(), overrides.cloned());
        lookup = Some(tokio::spawn(async move {
            let _looking = looking;
            // One after the other, however fast pages are opened: Wikimedia
            // refuses bursts.
            let _turn = TURN.lock().await;
            let igdb = state.igdb.as_ref();
            details::details(&catalog, igdb, console, &title, &tags, overrides.as_ref()).await
        }));
    }
    let mut known = details::known(&catalog, console, title, overrides).await;
    if wait
        && !known.looked_up
        && let Some(lookup) = lookup
        && tokio::time::timeout(DETAILS_WAIT, lookup).await.is_ok()
    {
        known = details::known(&catalog, console, title, overrides).await;
    }
    if known.looked_up || !details::wanted(&catalog, console, title, overrides) {
        // (Again: the lookup may have ended since.)
        let details = details::known(&catalog, console, title, overrides).await.details;
        return (details, false);
    }
    (known.details, true)
}

async fn game_detail(
    State(state): AppStateRef,
    viewer: Viewer,
    Path(id): Path<String>,
    Query(q): Query<DetailsQuery>,
) -> Response {
    if !viewer.may_read(&state, Some(&id), None) {
        return forbidden();
    }
    let lib = state.library.read().await.clone();
    let Some(g) = lib.game(&id) else {
        return not_found("game");
    };
    let game = game_json(&state, g, &state.disc_groups().await).await;
    let (versions, facts, kind) = if g.console.is_cartridge() {
        versions_of(&state, &lib, g).await
    } else {
        (Vec::new(), None, None)
    };
    // (A homebrew game's title finds others'.)
    let (details, details_pending) = if !g.looked_up(game.identity.name.as_deref()) || kind == Some(Kind::Homebrew) {
        (None, false)
    } else {
        let identity = (game.identity.title.as_str(), game.identity.tags.as_slice());
        find_details(&state, g.console, identity, g.overrides.as_ref(), q.wait).await
    };
    let details_refused = details::failed_recently(&game.identity.title);
    let details = match (details, facts) {
        (Some(found), Some(facts)) => Some(found.or(facts)),
        (found, facts) => found.or(facts),
    };
    let files = state.file_checks(g, game.identity.name.as_deref()).await;
    let redump_tracks = match &game.identity.name {
        Some(name) => state
            .dats
            .read()
            .await
            .get(g.console)
            .game(name)
            .map(|r| r.bins().count()),
        None => None,
    };
    let last_bios = match (save_keys(&state, &id).await, &viewer.user) {
        (Some(keys), Some(user)) => state
            .db
            .last_bios(user.id, &keys.cards, &keys.states)
            .await
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "reading the BIOS of a game failed");
                None
            })
            // Gone from the library since.
            .filter(|b| kept_bios(&lib, b).is_some()),
        _ => None,
    };
    let last_cards = match (save_keys(&state, &id).await, &viewer.user) {
        (Some(keys), Some(user)) => state.db.last_cards(user.id, &keys.cards).await.unwrap_or_else(|e| {
            tracing::warn!(error = %e, "reading the cards of a game failed");
            [None, None]
        }),
        _ => [None, None],
    };
    let saved_at = match (cartridge_key(&state, &id).await, &viewer.user) {
        (Some(key), Some(user)) => state.db.cartridge_saved_at(user.id, &key).await.unwrap_or_else(|e| {
            tracing::warn!(error = %e, "reading when a cartridge was saved failed");
            None
        }),
        _ => None,
    };
    Json(GameDetailJson {
        game,
        volume_id: g.volume_id.clone(),
        cue: g.cue.clone(),
        files,
        redump_tracks,
        details,
        last_bios,
        last_cards,
        saved_at,
        sbi: state.sbi(g).await.is_some(),
        links: g.overrides.as_ref().map(|o| o.links.clone()).unwrap_or_default(),
        overrides_error: g.overrides_error.clone(),
        versions,
        details_pending,
        details_refused,
    })
    .into_response()
}

/// A PlayStation game's cheat and patch codes (see `codes`).
async fn game_codes(State(state): AppStateRef, viewer: Viewer, Path(id): Path<String>) -> Response {
    if !viewer.may_read(&state, Some(&id), None) {
        return forbidden();
    }
    let lib = state.library.read().await.clone();
    let Some(game) = lib.game(&id) else {
        return not_found("game");
    };
    Json(crate::codes::for_game(&state.codes.read().await.clone(), game).await).into_response()
}

/// The SBI file of a protected disc, for the emulator.
async fn game_sbi(State(state): AppStateRef, viewer: Viewer, Path(id): Path<String>, req: Request) -> Response {
    if !viewer.may_read(&state, Some(&id), None) {
        return forbidden();
    }
    let lib = state.library.read().await.clone();
    let Some(game) = lib.game(&id) else {
        return not_found("game");
    };
    match state.sbi(game).await {
        Some(crate::state::Sbi::Own(crate::library::SbiFile::File(path))) => {
            serve_path(path, req, "application/octet-stream").await
        }
        Some(crate::state::Sbi::Redump(data)) => (
            [(header::CONTENT_TYPE, "application/octet-stream")],
            data.as_ref().clone(),
        )
            .into_response(),
        // In a zip: a few KiB, decompressed.
        Some(crate::state::Sbi::Own(zipped)) => match tokio::task::spawn_blocking(move || zipped.read()).await {
            Ok(Ok(data)) => ([(header::CONTENT_TYPE, "application/octet-stream")], data).into_response(),
            Ok(Err(e)) => {
                tracing::warn!(error = %e, "reading a zipped SBI file failed");
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
            Err(e) => {
                tracing::warn!(error = %e, "reading a zipped SBI file failed");
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        },
        None => not_found("SBI file"),
    }
}

async fn game_file(
    State(state): AppStateRef,
    viewer: Viewer,
    Path((id, index)): Path<(String, usize)>,
    req: Request,
) -> Response {
    if !viewer.may_read(&state, Some(&id), None) {
        return forbidden();
    }
    let lib = state.library.read().await.clone();
    match lib.game(&id).and_then(|g| g.files.get(index)) {
        Some(f) if f.virt.is_none() => serve_path(f.path.clone(), req, "application/octet-stream").await,
        Some(f) => {
            let range = req
                .headers()
                .get(header::RANGE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            serve_virtual(&state, f.clone(), range).await
        }
        None => not_found("file"),
    }
}

/// The size of a file's blocks (`game_block`): 112 raw sectors, what the
/// emulator reads at once (`CHUNK` in texel-web-disc, `BLOCK` in
/// disc-reader.ts).
pub const BLOCK: u64 = 2352 * 112;

#[derive(serde::Deserialize)]
struct BlockQuery {
    /// The file's version, as the game's details gave it.
    v: String,
    /// Several blocks from this one on, for a disc being downloaded: then
    /// only of that version, and not for the browser's cache.
    n: Option<u64>,
}

/// Blocks served at once, at most.
const MAX_BLOCKS: u64 = 16;

/// Where `n` blocks from block `block` on of a file of `size` bytes start,
/// and their length (the file's end cuts it); none past the end.
fn block_range(size: u64, block: u64, n: u64) -> Option<(u64, usize)> {
    let start = block.checked_mul(BLOCK).filter(|&s| s < size)?;
    Some((start, (n * BLOCK).min(size - start) as usize))
}

/// A block of a game's file, which the browser keeps for good: games read
/// the same places again and again, and a read not kept stops the game for
/// a round trip. (A range of the whole file would do in some browsers only.)
/// Kept whoever is signed in (no `Vary: Cookie`): joining a room or signing
/// in again changes the cookies, and what was read would be read again.
async fn game_block(
    State(state): AppStateRef,
    viewer: Viewer,
    Path((id, index, block)): Path<(String, usize, u64)>,
    Query(q): Query<BlockQuery>,
) -> Response {
    if !viewer.may_read(&state, Some(&id), None) {
        return forbidden();
    }
    let lib = state.library.read().await.clone();
    let Some(f) = lib.game(&id).and_then(|g| g.files.get(index)).cloned() else {
        return not_found("file");
    };
    let several = q.n.unwrap_or(1);
    if !(1..=MAX_BLOCKS).contains(&several) {
        return (StatusCode::BAD_REQUEST, "too many blocks at once").into_response();
    }
    let Some((start, len)) = block_range(f.size, block, several) else {
        return not_found("block");
    };
    if q.n.is_some() && q.v != f.version() {
        return (StatusCode::CONFLICT, "the file changed").into_response();
    }
    // Of another version of the file: not to be kept under this address.
    let kept = if q.n.is_none() && q.v == f.version() {
        "private, max-age=31536000, immutable"
    } else {
        "no-store"
    };
    match read_part(&state, f, start, len).await {
        Ok(buf) => (
            [
                (header::CONTENT_TYPE, "application/octet-stream"),
                (header::CACHE_CONTROL, kept),
            ],
            buf,
        )
            .into_response(),
        Err(r) => *r,
    }
}

/// Reads `len` bytes of a game's file, plain or in a container.
async fn read_part(
    state: &AppState,
    f: crate::library::GameFile,
    start: u64,
    len: usize,
) -> Result<Vec<u8>, Box<Response>> {
    let failed = || Box::new((StatusCode::INTERNAL_SERVER_ERROR, "read error").into_response());
    // A zipped image not indexed yet: built here, before taking the shared
    // lock of the open images (other players' reads go on meanwhile).
    if let Some(crate::images::Virtual::Zip(entry)) = &f.virt {
        let (zip, entry) = (f.path.clone(), entry.clone());
        if let Ok(Err(e)) = tokio::task::spawn_blocking(move || crate::zipimage::ensure_index(&zip, &entry)).await {
            tracing::warn!(error = format!("{e:#}"), "indexing a zipped image failed");
            return Err(failed());
        }
    }
    let images = state.images.clone();
    let read = tokio::task::spawn_blocking(move || {
        let mut buf = vec![0u8; len];
        if f.virt.is_none() {
            // Not behind the images' lock.
            use std::io::{Read, Seek, SeekFrom};
            let mut file = std::fs::File::open(&f.path)?;
            file.seek(SeekFrom::Start(start))?;
            file.read_exact(&mut buf)?;
            return Ok(buf);
        }
        let mut cache = images.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::library::read_file(&mut cache, &f, start, &mut buf).map(|()| buf)
    })
    .await;
    match read {
        Ok(Ok(buf)) => Ok(buf),
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "reading a game's file failed");
            Err(failed())
        }
        Err(e) => {
            tracing::warn!(error = %e, "reading a game's file failed");
            Err(failed())
        }
    }
}

/// Serves a range of a track inside a CHD/PBP container. Only single
/// ranges are supported, which is what the emulator sends.
async fn serve_virtual(state: &AppState, f: crate::library::GameFile, range: Option<String>) -> Response {
    /// Larger reads are refused: the data is decompressed in memory.
    const MAX_RANGE: u64 = 16 << 20;
    let range = range
        .as_deref()
        .and_then(|v| v.strip_prefix("bytes="))
        .and_then(|v| v.split_once('-'))
        .and_then(|(a, b)| {
            let start: u64 = a.parse().ok()?;
            let end: u64 = if b.is_empty() { f.size - 1 } else { b.parse().ok()? };
            Some((start, end.min(f.size.saturating_sub(1))))
        });
    let Some((start, end)) = range.filter(|(s, e)| s <= e && e - s < MAX_RANGE) else {
        return (
            StatusCode::RANGE_NOT_SATISFIABLE,
            [(header::CONTENT_RANGE, format!("bytes */{}", f.size))],
            "this file is decompressed on the fly: request ranges of at most 16 MiB",
        )
            .into_response();
    };
    let (len, size) = ((end - start + 1) as usize, f.size);
    match read_part(state, f, start, len).await {
        Ok(buf) => (
            StatusCode::PARTIAL_CONTENT,
            [
                (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
                (header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}")),
                (header::ACCEPT_RANGES, "bytes".to_owned()),
            ],
            buf,
        )
            .into_response(),
        Err(r) => *r,
    }
}

async fn game_image(
    State(state): AppStateRef,
    viewer: Viewer,
    Path((id, kind)): Path<(String, String)>,
    Query(size): Query<PictureQuery>,
    req: Request,
) -> Response {
    if !viewer.may_read(&state, Some(&id), None) {
        return forbidden();
    }
    let Some(kind) = ImageKind::parse(&kind) else {
        return not_found("image kind");
    };
    let lib = state.library.read().await.clone();
    let Some(g) = lib.game(&id) else {
        return not_found("game");
    };
    // The YAML file's thumbnails name, when it gives one, needs no
    // identification.
    let pinned = g.overrides.as_ref().and_then(|o| o.thumbnails_name());
    let catalog = state.catalog();
    // A cartridge's: under the name libretro gives it, which leaves some
    // tags of No-Intro's out.
    let name = if g.console.is_cartridge() {
        state.dats.read().await.get(g.console).artwork_name(g)
    } else {
        state.identify(g).await.name
    };
    let found = match name.or_else(|| pinned.clone()) {
        Some(name) => {
            let dats = state.dats.read().await.clone();
            artwork::image(&catalog, &dats, g.console, &name, pinned.as_deref(), kind).await
        }
        None => None,
    };
    // Net Yaroze games have no covers: a picture of the game.
    let found = found.or_else(|| {
        (kind == ImageKind::Boxart)
            .then(|| preview::image(&catalog.cache, g))
            .flatten()
    });
    match found {
        Some(path) => serve_picture(path, size, req).await,
        None => no_picture(),
    }
}

/// The keys of a game's saves (see db.rs): the disc's serial, which stays
/// the same whatever the image format or dump ("SLES-00049"), or
/// "file-<id>" for discs without one. Multi-disc games keep their settings
/// (BIOS, memory cards) with the first disc's, so that every disc shares
/// them; save states stay with their disc.
struct SaveKeys {
    cards: String,
    states: String,
}

fn save_key(g: &Game) -> String {
    // A cartridge has no serial: its ROM, so that renaming or zipping its
    // file loses nothing.
    if g.console.is_cartridge()
        && let Some((crc, size)) = g.rom()
    {
        return format!("rom-{crc:08x}-{size:x}");
    }
    match g.serial.as_deref() {
        Some(s) if crate::db::valid_key(s) => s.to_owned(),
        _ => format!("file-{}", g.id),
    }
}

/// A disc from the player's computer, as save states and cards know it:
/// `serial-<serial>` (shared with the library's copies of that serial), or
/// `disc-<hash>` for one without a serial (40 hex digits of its hash); or a
/// cartridge (`rom_key`), shared with the library's copies of it.
fn local_save_key(id: &str) -> Option<String> {
    if let Some(serial) = id.strip_prefix("serial-") {
        return crate::db::valid_key(serial).then(|| serial.to_owned());
    }
    if rom_key(id).is_some() {
        return Some(id.to_owned());
    }
    let hash = id.strip_prefix("disc-")?;
    (hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then(|| id.to_ascii_lowercase())
}

/// A BIOS file of the player's own, as states and games keep it:
/// `local:` and the start of its hash (the column holds 64 characters).
fn local_bios(bios: &str) -> Option<String> {
    let hash = bios.strip_prefix("local:")?;
    (hash.len() >= 32 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("local:{}", hash[..hash.len().min(56)].to_ascii_lowercase()))
}

/// The BIOS a state or game keeps: the library's (or the open-source
/// one), or a file of the player's own.
fn kept_bios(lib: &crate::library::Library, bios: &str) -> Option<String> {
    local_bios(bios).or_else(|| lib.bios(bios).map(|_| bios.to_owned()))
}

async fn save_keys(state: &AppState, id: &str) -> Option<SaveKeys> {
    if let Some(key) = local_save_key(id) {
        return Some(SaveKeys {
            cards: key.clone(),
            states: key,
        });
    }
    let lib = state.library.read().await.clone();
    let game = lib.game(id)?;
    let groups = state.disc_groups().await;
    let first_disc = groups
        .get(id)
        .and_then(|g| g.discs.first())
        .and_then(|d| lib.game(&d.id));
    Some(SaveKeys {
        cards: save_key(first_disc.unwrap_or(game)),
        states: save_key(game),
    })
}

fn db_error(what: &str, e: &anyhow::Error) -> Response {
    tracing::error!(error = %e, "{what} failed");
    (StatusCode::INTERNAL_SERVER_ERROR, format!("{what} failed")).into_response()
}

/// Bytes from the database, never cached by the browser.
fn blob(data: Vec<u8>, mime: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(mime)),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        data,
    )
        .into_response()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StateJson {
    slot: u8,
    size: u64,
    /// Unix seconds.
    saved_at: u64,
    screenshot: bool,
    /// The BIOS it was saved with (it loads only with it), when known.
    bios: Option<String>,
}

async fn list_states(State(state): AppStateRef, CurrentUser(user, _): CurrentUser, Path(id): Path<String>) -> Response {
    let Some(keys) = save_keys(&state, &id).await else {
        return not_found("game");
    };
    match state.db.states(user.id, &keys.states).await {
        Ok(states) => {
            let out: Vec<StateJson> = states
                .into_iter()
                .filter(|s| (1..=STATE_SLOTS).contains(&s.slot))
                .map(|s| StateJson {
                    slot: s.slot,
                    size: s.size,
                    saved_at: s.saved_at,
                    screenshot: s.screenshot,
                    bios: s.bios,
                })
                .collect();
            let mut resp = Json(out).into_response();
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            resp
        }
        Err(e) => db_error("listing save states", &e),
    }
}

async fn get_state(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Path((id, slot)): Path<(String, u8)>,
) -> Response {
    let Some(keys) = save_keys(&state, &id).await else {
        return not_found("game");
    };
    match state.db.state(user.id, &keys.states, slot).await {
        Ok(Some(data)) => blob(data, "application/gzip"),
        Ok(None) => not_found("save state"),
        Err(e) => db_error("reading a save state", &e),
    }
}

async fn get_screenshot(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Path((id, slot)): Path<(String, u8)>,
) -> Response {
    let Some(keys) = save_keys(&state, &id).await else {
        return not_found("game");
    };
    match state.db.screenshot(user.id, &keys.states, slot).await {
        Ok(Some(data)) => blob(data, "image/png"),
        Ok(None) => not_found("screenshot"),
        Err(e) => db_error("reading a screenshot", &e),
    }
}

#[derive(serde::Deserialize)]
struct StateQuery {
    /// The BIOS the state was saved with.
    bios: Option<String>,
}

async fn put_state(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Path((id, slot)): Path<(String, u8)>,
    Query(q): Query<StateQuery>,
    body: Bytes,
) -> Response {
    if !(1..=STATE_SLOTS).contains(&slot) {
        return not_found("save state slot");
    }
    // Gzip, as compressed by the browser.
    if !body.starts_with(&[0x1f, 0x8b]) {
        return (StatusCode::BAD_REQUEST, "a save state is sent gzip-compressed").into_response();
    }
    let Some(keys) = save_keys(&state, &id).await else {
        return not_found("game");
    };
    let lib = state.library.read().await.clone();
    let bios = q.bios.and_then(|b| kept_bios(&lib, &b));
    match state
        .db
        .put_state(user.id, &keys.states, slot, &body, bios.as_deref())
        .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => db_error("saving a save state", &e),
    }
}

async fn put_screenshot(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Path((id, slot)): Path<(String, u8)>,
    body: Bytes,
) -> Response {
    if !body.starts_with(b"\x89PNG") {
        return (StatusCode::BAD_REQUEST, "a screenshot is a PNG image").into_response();
    }
    let Some(keys) = save_keys(&state, &id).await else {
        return not_found("game");
    };
    match state.db.put_screenshot(user.id, &keys.states, slot, &body).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => not_found("save state"),
        Err(e) => db_error("saving a screenshot", &e),
    }
}

async fn delete_state(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Path((id, slot)): Path<(String, u8)>,
) -> Response {
    let Some(keys) = save_keys(&state, &id).await else {
        return not_found("game");
    };
    match state.db.delete_state(user.id, &keys.states, slot).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => db_error("deleting a save state", &e),
    }
}

/// The key of a cartridge's save; none for a disc.
async fn cartridge_key(state: &AppState, id: &str) -> Option<String> {
    if rom_key(id).is_some() {
        return Some(id.to_owned());
    }
    let lib = state.library.read().await.clone();
    lib.game(id).filter(|g| g.console.is_cartridge()).map(save_key)
}

async fn get_cartridge_save(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Path(id): Path<String>,
    Query(q): Query<OwnerQuery>,
) -> Response {
    let owner = match card_owner(&user, q.user) {
        Ok(o) => o,
        Err(r) => return *r,
    };
    let Some(key) = cartridge_key(&state, &id).await else {
        return not_found("cartridge");
    };
    match state.db.cartridge_save(owner, &key).await {
        Ok(Some(data)) => blob(data, "application/octet-stream"),
        // (Not an error: a game that never saved.)
        Ok(None) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => db_error("reading a cartridge's save", &e),
    }
}

/// A cartridge's save changed by the user, not by the game: in the activity
/// log.
async fn cartridge_changed(state: &AppState, user: u64, owner: u64, key: &str, kind: crate::activity::Kind) {
    let told = cartridge_of(state, key).await;
    let entry = crate::activity::Entry {
        game_id: told.as_ref().and_then(|t| t.game.as_deref()).or(Some(key)),
        subject: told.as_ref().map(|t| t.title.as_str()),
        owner: Some(owner),
        ..Default::default()
    };
    crate::activity::record(&state.db, user, kind, entry).await;
}

/// What a save's key says of its cartridge.
struct CartridgeOf {
    console: Platform,
    title: String,
    tags: Vec<String>,
    /// In the library.
    game: Option<String>,
}

/// The cartridge of a save: in the library, else in No-Intro's lists.
async fn cartridge_of(state: &AppState, key: &str) -> Option<CartridgeOf> {
    let (crc, size) = rom_key(key)?;
    let lib = state.library.read().await.clone();
    let there = |g: &&Game| g.console.is_cartridge() && g.rom() == Some((crc, size));
    if let Some(g) = lib.games.iter().find(there) {
        let i = state.identify(g).await;
        return Some(CartridgeOf {
            console: g.console,
            title: i.title,
            tags: i.tags,
            game: Some(g.id.clone()),
        });
    }
    let dats = state.dats.read().await.clone();
    Platform::ALL
        .into_iter()
        .filter(|p| p.is_cartridge())
        .find_map(|console| {
            let (_, rom) = dats.get(console).by_crc(crc, size)?;
            let (title, tags) = crate::state::split_name(texel_library::cartridge::stem(&rom.name));
            Some(CartridgeOf {
                console,
                title,
                tags,
                game: None,
            })
        })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CartridgeSaveJson {
    /// `rom_key`: what its routes take as a game's id.
    key: String,
    /// None: a cartridge nobody lists.
    console: Option<Platform>,
    title: Option<String>,
    tags: Vec<String>,
    /// The library's game, if it is there.
    game: Option<String>,
    size: u64,
    saved_at: u64,
}

/// What the user's games saved in their cartridges, the latest first.
async fn list_cartridge_saves(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Query(q): Query<OwnerQuery>,
) -> Response {
    let owner = match card_owner(&user, q.user) {
        Ok(o) => o,
        Err(r) => return *r,
    };
    let saves = match state.db.cartridge_saves(owner).await {
        Ok(s) => s,
        Err(e) => return db_error("listing cartridges' saves", &e),
    };
    let mut out = Vec::with_capacity(saves.len());
    for (key, size, saved_at) in saves {
        let told = cartridge_of(&state, &key).await;
        out.push(CartridgeSaveJson {
            key,
            size,
            saved_at,
            console: told.as_ref().map(|t| t.console),
            game: told.as_ref().and_then(|t| t.game.clone()),
            tags: told.as_ref().map(|t| t.tags.clone()).unwrap_or_default(),
            title: told.map(|t| t.title),
        });
    }
    no_store(Json(out).into_response())
}

async fn delete_cartridge_save(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Path(id): Path<String>,
    Query(q): Query<OwnerQuery>,
) -> Response {
    let owner = match card_owner(&user, q.user) {
        Ok(o) => o,
        Err(r) => return *r,
    };
    let Some(key) = cartridge_key(&state, &id).await else {
        return not_found("cartridge");
    };
    match state.db.delete_cartridge_save(owner, &key).await {
        Ok(true) => {
            cartridge_changed(&state, user.id, owner, &key, crate::activity::Kind::CartridgeDeleted).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => not_found("save"),
        Err(e) => db_error("deleting a cartridge's save", &e),
    }
}

async fn put_cartridge_save(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Path(id): Path<String>,
    Query(q): Query<OwnerQuery>,
    body: Bytes,
) -> Response {
    let owner = match card_owner(&user, q.user) {
        Ok(o) => o,
        Err(r) => return *r,
    };
    let Some(key) = cartridge_key(&state, &id).await else {
        return not_found("cartridge");
    };
    if body.is_empty() {
        return (StatusCode::BAD_REQUEST, "an empty save").into_response();
    }
    match state.db.put_cartridge_save(owner, &key, &body).await {
        Ok(()) => {
            if q.upload {
                cartridge_changed(&state, user.id, owner, &key, crate::activity::Kind::CartridgeReplaced).await;
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => db_error("keeping a cartridge's save", &e),
    }
}

/// Records the BIOS a game is started with: it is preselected next time.
async fn put_bios(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Path(id): Path<String>,
    body: String,
) -> Response {
    let bios = body.trim();
    let bios = match local_bios(bios) {
        Some(own) => own,
        None => {
            let lib = state.library.read().await;
            let Some(b) = lib.bios(bios) else {
                return not_found("BIOS");
            };
            if lib.game(&id).is_some_and(|g| g.console != b.console) {
                return (StatusCode::BAD_REQUEST, "a BIOS of another console").into_response();
            }
            bios.to_owned()
        }
    };
    let Some(keys) = save_keys(&state, &id).await else {
        return not_found("game");
    };
    match state.db.set_bios(user.id, &keys.cards, &bios).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => db_error("saving the BIOS of a game", &e),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LastUsedJson {
    last_bios: Option<String>,
    last_cards: [Option<u64>; 2],
    /// When it last saved in its cartridge.
    saved_at: Option<u64>,
}

/// The BIOS and memory cards a game (or a disc from the user's computer,
/// see `local_save_key`) was last played with, or its states use.
async fn last_used(State(state): AppStateRef, CurrentUser(user, _): CurrentUser, Path(id): Path<String>) -> Response {
    let Some(keys) = save_keys(&state, &id).await else {
        return not_found("game");
    };
    let lib = state.library.read().await.clone();
    let last_bios = match state.db.last_bios(user.id, &keys.cards, &keys.states).await {
        Ok(b) => b.filter(|b| kept_bios(&lib, b).is_some()),
        Err(e) => return db_error("reading the BIOS of a game", &e),
    };
    let last_cards = match state.db.last_cards(user.id, &keys.cards).await {
        Ok(c) => c,
        Err(e) => return db_error("reading the cards of a game", &e),
    };
    let saved_at = match state.db.cartridge_saved_at(user.id, &keys.states).await {
        Ok(at) => at,
        Err(e) => return db_error("reading when a game saved", &e),
    };
    Json(LastUsedJson {
        last_bios,
        last_cards,
        saved_at,
    })
    .into_response()
}

/// The library's directories the last scan could not open, among those the
/// configuration names: not every library has the default ones.
async fn unopened_folders(State(state): AppStateRef, _: Admin) -> Response {
    let lib = state.library.read().await.clone();
    Json(unopened(&lib)).into_response()
}

pub fn unopened(lib: &crate::library::Library) -> Vec<&texel_library::scan::Unopened> {
    lib.unopened.iter().filter(|u| !crate::is_default_dir(&u.dir)).collect()
}

/// Rescans the library and answers once it is done (on network storage, a
/// scan takes seconds), so that the page shows the new list; the DATs are
/// refreshed in the background after.
async fn rescan(State(state): AppStateRef, _: Admin) -> StatusCode {
    state.rescan().await;
    if state.config.fetch_metadata {
        let s = state.clone();
        tokio::spawn(async move {
            if s.refresh_dats(false).await {
                s.rescan().await;
            }
            s.refresh_codes().await;
        });
    }
    StatusCode::NO_CONTENT
}

// --- Memory cards ------------------------------------------------------------------
// The user's own cards: named, of one console, inserted in whichever game
// the user plays. The server reads them (the saves on them), edits them
// (deleting a save, copying one to another card) and formats new ones.

/// Cards a user may have, per console.
const MAX_CARDS: u64 = 100;
const MAX_CARD_NAME: usize = 64;

fn console_key(c: Console) -> &'static str {
    match c {
        Console::Ps1 => "ps1",
        Console::Ps2 => "ps2",
    }
}

fn console_of(key: &str) -> Console {
    if key == "ps2" { Console::Ps2 } else { Console::Ps1 }
}

fn card_size(c: Console) -> usize {
    match c {
        Console::Ps1 => MEMCARD_SIZE,
        Console::Ps2 => PS2_MEMCARD_SIZE,
    }
}

/// A card's name: no control characters, at most MAX_CARD_NAME characters.
fn card_name(name: &str) -> Option<String> {
    let name: String = name.chars().filter(|c| !c.is_control()).take(MAX_CARD_NAME).collect();
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CardJson {
    id: u64,
    name: String,
    console: Console,
    /// Unix seconds.
    created_at: u64,
    updated_at: u64,
    #[serde(flatten)]
    info: Option<texel_cards::CardInfo>,
    /// Why the card could not be read.
    error: Option<String>,
}

fn card_json(meta: crate::db::CardMeta, data: &[u8]) -> CardJson {
    let console = console_of(&meta.console);
    let (info, error) = match texel_cards::list(console.into(), data) {
        Ok(i) => (Some(i), None),
        Err(e) => (None, Some(e.to_string())),
    };
    CardJson {
        id: meta.id,
        name: meta.name,
        console,
        created_at: meta.created_at,
        updated_at: meta.updated_at,
        info,
        error,
    }
}

fn no_store(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

#[derive(serde::Deserialize)]
struct CardsQuery {
    console: Option<Console>,
    /// Another user's (administrators).
    user: Option<u64>,
}

/// Whose cards a request is about.
#[derive(serde::Deserialize)]
struct OwnerQuery {
    /// Another user's (administrators); else the user's own.
    user: Option<u64>,
    /// A card's image: a file the user chose (logged), not the emulator's.
    #[serde(default)]
    upload: bool,
}

/// The user whose cards, or cartridges' saves, a request is about: the user's own, or, for an
/// administrator, anyone's.
fn card_owner(user: &auth::User, asked: Option<u64>) -> Result<u64, Box<Response>> {
    match asked {
        None => Ok(user.id),
        Some(id) if id == user.id || user.role == auth::Role::Admin => Ok(id),
        Some(_) => Err(Box::new(
            (StatusCode::FORBIDDEN, "another user's saves: for administrators").into_response(),
        )),
    }
}

/// A change to a card, in the activity log.
async fn card_changed(
    state: &AppState,
    user: u64,
    owner: u64,
    kind: crate::activity::Kind,
    card: &str,
    detail: Option<&str>,
) {
    let entry = crate::activity::Entry {
        subject: Some(card),
        detail,
        owner: Some(owner),
        ..Default::default()
    };
    crate::activity::record(&state.db, user, kind, entry).await;
}

/// The user's cards (of a console, or all), with their saves.
async fn list_cards(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Query(q): Query<CardsQuery>,
) -> Response {
    let owner = match card_owner(&user, q.user) {
        Ok(o) => o,
        Err(r) => return *r,
    };
    let consoles = match q.console {
        Some(c) => vec![c],
        None => vec![Console::Ps1, Console::Ps2],
    };
    let mut out = Vec::new();
    for c in consoles {
        match state.db.cards(owner, console_key(c)).await {
            Ok(cards) => out.extend(cards.into_iter().map(|(meta, data)| card_json(meta, &data))),
            Err(e) => return db_error("listing memory cards", &e),
        }
    }
    no_store(Json(out).into_response())
}

#[derive(serde::Deserialize)]
struct NewCard {
    console: Console,
    name: String,
}

/// A new card, formatted, as the console would.
async fn create_card(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Query(q): Query<OwnerQuery>,
    Json(req): Json<NewCard>,
) -> Response {
    let owner = match card_owner(&user, q.user) {
        Ok(o) => o,
        Err(r) => return *r,
    };
    let Some(name) = card_name(&req.name) else {
        return (StatusCode::BAD_REQUEST, "a card needs a name").into_response();
    };
    let console = console_key(req.console);
    match state.db.count_cards(owner, console).await {
        Ok(n) if n >= MAX_CARDS => {
            return (StatusCode::CONFLICT, format!("at most {MAX_CARDS} cards per console")).into_response();
        }
        Ok(_) => {}
        Err(e) => return db_error("counting memory cards", &e),
    }
    let data = texel_cards::blank(req.console.into());
    match state.db.create_card(owner, console, &name, &data).await {
        Ok(id) => match state.db.card(owner, id).await {
            Ok(Some((meta, data))) => {
                card_changed(&state, user.id, owner, crate::activity::Kind::CardCreated, &name, None).await;
                (StatusCode::CREATED, Json(card_json(meta, &data))).into_response()
            }
            Ok(None) => not_found("memory card"),
            Err(e) => db_error("reading a memory card", &e),
        },
        Err(e) => db_error("creating a memory card", &e),
    }
}

#[derive(serde::Deserialize)]
struct CardRename {
    name: String,
}

async fn rename_card(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Path(id): Path<u64>,
    Query(q): Query<OwnerQuery>,
    Json(req): Json<CardRename>,
) -> Response {
    let owner = match card_owner(&user, q.user) {
        Ok(o) => o,
        Err(r) => return *r,
    };
    let Some(name) = card_name(&req.name) else {
        return (StatusCode::BAD_REQUEST, "a card needs a name").into_response();
    };
    let before = state.db.card_name(owner, id).await.ok().flatten();
    match state.db.rename_card(owner, id, &name).await {
        Ok(true) => {
            let old = before.as_deref().unwrap_or(&name);
            card_changed(
                &state,
                user.id,
                owner,
                crate::activity::Kind::CardRenamed,
                old,
                Some(&name),
            )
            .await;
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => not_found("memory card"),
        Err(e) => db_error("renaming a memory card", &e),
    }
}

async fn delete_card(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Path(id): Path<u64>,
    Query(q): Query<OwnerQuery>,
) -> Response {
    let owner = match card_owner(&user, q.user) {
        Ok(o) => o,
        Err(r) => return *r,
    };
    let name = state.db.card_name(owner, id).await.ok().flatten();
    match state.db.delete_card(owner, id).await {
        Ok(true) => {
            let name = name.as_deref().unwrap_or("?");
            card_changed(&state, user.id, owner, crate::activity::Kind::CardDeleted, name, None).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => not_found("memory card"),
        Err(e) => db_error("deleting a memory card", &e),
    }
}

/// A card's image: what the emulator inserts, or a download.
async fn get_card_data(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Path(id): Path<u64>,
    Query(q): Query<OwnerQuery>,
) -> Response {
    let owner = match card_owner(&user, q.user) {
        Ok(o) => o,
        Err(r) => return *r,
    };
    match state.db.card(owner, id).await {
        Ok(Some((_, data))) => blob(data, "application/octet-stream"),
        Ok(None) => not_found("memory card"),
        Err(e) => db_error("reading a memory card", &e),
    }
}

/// The icons of a PS2 card's saves, for the page to turn and animate. Its
/// address has the time the card was written: browsers may keep them.
async fn get_card_icons(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Path(id): Path<u64>,
    Query(q): Query<OwnerQuery>,
) -> Response {
    let owner = match card_owner(&user, q.user) {
        Ok(o) => o,
        Err(r) => return *r,
    };
    let (console, card) = match card_of(&state, owner, id).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    if console != Console::Ps2 {
        return not_found("icons");
    }
    let icons = match texel_cards::ps2::icons(&card) {
        Ok(i) => i,
        Err(e) => return card_error(&e),
    };
    // A card may have megabytes of them; they pack to half or less.
    let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    match std::io::Write::write_all(&mut z, &icons).and_then(|()| z.finish()) {
        Ok(packed) => (
            [
                (header::CONTENT_TYPE, "application/octet-stream"),
                (header::CONTENT_ENCODING, "gzip"),
                (header::CACHE_CONTROL, "private, max-age=86400"),
            ],
            packed,
        )
            .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// Replaces a card's image: what the emulator wrote, or an uploaded file.
async fn put_card_data(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Path(id): Path<u64>,
    Query(q): Query<OwnerQuery>,
    body: Bytes,
) -> Response {
    let owner = match card_owner(&user, q.user) {
        Ok(o) => o,
        Err(r) => return *r,
    };
    let console = match state.db.card_console(owner, id).await {
        Ok(Some(c)) => console_of(&c),
        Ok(None) => return not_found("memory card"),
        Err(e) => return db_error("reading a memory card", &e),
    };
    if body.len() != card_size(console) {
        return (
            StatusCode::BAD_REQUEST,
            format!("this console's memory cards are {} bytes", card_size(console)),
        )
            .into_response();
    }
    match state.db.put_card(owner, id, &body).await {
        Ok(()) => {
            if q.upload {
                let name = state.db.card_name(owner, id).await.ok().flatten();
                let name = name.as_deref().unwrap_or("?");
                card_changed(&state, user.id, owner, crate::activity::Kind::CardReplaced, name, None).await;
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => db_error("saving a memory card", &e),
    }
}

/// One of the user's cards, for editing: its console and image.
async fn card_of(state: &AppState, user: u64, id: u64) -> Result<(Console, Vec<u8>), Box<Response>> {
    match state.db.card(user, id).await {
        Ok(Some((meta, data))) => Ok((console_of(&meta.console), data)),
        Ok(None) => Err(Box::new(not_found("memory card"))),
        Err(e) => Err(Box::new(db_error("reading a memory card", &e))),
    }
}

fn card_error(e: &texel_cards::CardError) -> Response {
    use texel_cards::CardError;
    let status = match e {
        CardError::NoSuchSave => StatusCode::NOT_FOUND,
        CardError::Exists | CardError::Full | CardError::Unformatted => StatusCode::CONFLICT,
        CardError::Corrupt(_) => StatusCode::UNPROCESSABLE_ENTITY,
    };
    (status, e.to_string()).into_response()
}

async fn delete_save(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Path((id, save)): Path<(u64, String)>,
    Query(q): Query<OwnerQuery>,
) -> Response {
    let owner = match card_owner(&user, q.user) {
        Ok(o) => o,
        Err(r) => return *r,
    };
    let (console, mut card) = match card_of(&state, owner, id).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    if let Err(e) = texel_cards::delete(console.into(), &mut card, &save) {
        return card_error(&e);
    }
    match state.db.put_card(owner, id, &card).await {
        Ok(()) => {
            let name = state.db.card_name(owner, id).await.ok().flatten();
            let name = name.as_deref().unwrap_or("?");
            card_changed(
                &state,
                user.id,
                owner,
                crate::activity::Kind::SaveDeleted,
                name,
                Some(&save),
            )
            .await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => db_error("saving a memory card", &e),
    }
}

#[derive(serde::Deserialize)]
struct CopyRequest {
    /// The destination card.
    to: u64,
    /// Delete it from its card once copied.
    #[serde(default)]
    r#move: bool,
}

/// Copies (or moves) a save to another of the user's cards, of the same
/// console.
async fn copy_save(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Path((id, save)): Path<(u64, String)>,
    Query(q): Query<OwnerQuery>,
    Json(req): Json<CopyRequest>,
) -> Response {
    let owner = match card_owner(&user, q.user) {
        Ok(o) => o,
        Err(r) => return *r,
    };
    if req.to == id {
        return (StatusCode::BAD_REQUEST, "the save is already on this card").into_response();
    }
    let (console, mut from) = match card_of(&state, owner, id).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let (to_console, to) = match card_of(&state, owner, req.to).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    if to_console != console {
        return (StatusCode::BAD_REQUEST, "a card of another console").into_response();
    }
    // A PS2 card never formatted (nothing on it) is formatted first.
    let mut to = match texel_cards::list(console.into(), &to) {
        Ok(i) if i.formatted => to,
        Ok(_) => texel_cards::blank(console.into()),
        Err(_) => {
            return (StatusCode::UNPROCESSABLE_ENTITY, "the destination card is damaged").into_response();
        }
    };
    if let Err(e) = texel_cards::copy(console.into(), &from, &save, &mut to) {
        return card_error(&e);
    }
    let written = if req.r#move {
        if let Err(e) = texel_cards::delete(console.into(), &mut from, &save) {
            return card_error(&e);
        }
        state.db.put_cards(owner, [(req.to, &to), (id, &from)]).await
    } else {
        state.db.put_card(owner, req.to, &to).await
    };
    match written {
        Ok(()) => {
            let name = |card| {
                let db = &state.db;
                async move {
                    db.card_name(owner, card)
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| "?".into())
                }
            };
            let (from_name, to_name) = (name(id).await, name(req.to).await);
            let kind = if req.r#move {
                crate::activity::Kind::SaveMoved
            } else {
                crate::activity::Kind::SaveCopied
            };
            let detail = format!("{save} → {to_name}");
            card_changed(&state, user.id, owner, kind, &from_name, Some(&detail)).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => db_error("saving a memory card", &e),
    }
}

#[derive(serde::Deserialize)]
struct GameCards {
    cards: [Option<u64>; 2],
}

/// Records the cards a game is played with: chosen again next time.
async fn put_game_cards(
    State(state): AppStateRef,
    CurrentUser(user, _): CurrentUser,
    Path(id): Path<String>,
    Json(req): Json<GameCards>,
) -> Response {
    let console = state.library.read().await.game(&id).map(|g| g.console);
    let Some(keys) = save_keys(&state, &id).await else {
        return not_found("game");
    };
    // A disc from the player's computer: its console is its cards' (one).
    let local = local_save_key(&id).is_some();
    if console.is_none() && !local {
        return not_found("game");
    }
    let mut console = console;
    for card in req.cards.iter().flatten() {
        match state.db.card_console(user.id, *card).await {
            Ok(Some(c)) if console.is_none_or(|k| k == console_of(&c)) => console = Some(console_of(&c).into()),
            Ok(Some(_)) => return (StatusCode::BAD_REQUEST, "a card of another console").into_response(),
            Ok(None) => return not_found("memory card"),
            Err(e) => return db_error("reading a memory card", &e),
        }
    }
    match state.db.set_last_cards(user.id, &keys.cards, req.cards).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => db_error("saving the cards of a game", &e),
    }
}

#[cfg(test)]
mod card_size_tests {
    #[test]
    fn ps2_card_size_matches() {
        assert_eq!(super::PS2_MEMCARD_SIZE, texel_ps2::memcard::SIZE);
    }

    #[test]
    fn looked_up_once() {
        let what = || (texel_library::platform::Platform::Gba, "A Game Of This Test".to_owned());
        let first = super::Looking::up(what());
        assert!(first.is_some());
        // Refused, without ending the first.
        assert!(super::Looking::up(what()).is_none());
        assert!(super::Looking::up(what()).is_none());
        drop(first);
        assert!(super::Looking::up(what()).is_some());
    }

    #[test]
    fn card_names() {
        assert_eq!(
            super::card_name("  Fighting\u{7} games "),
            Some("Fighting games".to_owned())
        );
        assert_eq!(super::card_name(" \n "), None);
        assert_eq!(
            super::card_name(&"x".repeat(100)).map(|n| n.len()),
            Some(super::MAX_CARD_NAME)
        );
    }
}

#[cfg(test)]
mod cache_tests {
    use axum::body::Body;
    use axum::http::{Request, header};
    use tower::ServiceExt;

    #[tokio::test]
    async fn assets_are_kept_the_page_is_checked() {
        let dir = std::env::temp_dir().join(format!("texel-cache-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("index.html"), "<!doctype html>").unwrap();
        std::fs::write(dir.join("assets/index-AbC123.js"), "1").unwrap();
        let app = super::web_app(axum::Router::new(), &dir).layer(axum::middleware::from_fn(super::cache_control));
        let cache = |path: &'static str| {
            let app = app.clone();
            async move {
                let resp = app
                    .oneshot(Request::get(path).body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                let cache = resp.headers()[header::CACHE_CONTROL].to_str().unwrap().to_owned();
                (resp.status().as_u16(), cache)
            }
        };
        assert_eq!(
            cache("/assets/index-AbC123.js").await,
            (200, "public, max-age=31536000, immutable".to_owned())
        );
        // An asset of an older build is not found, which is not kept.
        assert_eq!(cache("/assets/index-Old999.js").await, (404, "no-cache".to_owned()));
        assert_eq!(cache("/").await, (200, "no-cache".to_owned()));
        assert_eq!(cache("/register").await, (200, "no-cache".to_owned()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_cut_in_blocks() {
        let size = 2 * BLOCK + 10;
        assert_eq!(block_range(size, 0, 1), Some((0, BLOCK as usize)));
        assert_eq!(block_range(size, 2, 1), Some((2 * BLOCK, 10)));
        assert_eq!(block_range(size, 1, 16), Some((BLOCK, BLOCK as usize + 10)));
        assert_eq!(block_range(size, 3, 1), None);
        assert_eq!(block_range(2 * BLOCK, 2, 1), None);
        assert_eq!(block_range(size, u64::MAX, 1), None);
    }

    #[test]
    fn a_missing_picture_is_no_error() {
        let r = no_picture();
        assert_eq!(r.status(), StatusCode::NO_CONTENT);
        assert!(!r.headers().contains_key(header::CONTENT_TYPE));
    }

    #[test]
    fn local_keys() {
        assert_eq!(local_save_key("serial-SLES-00704").as_deref(), Some("SLES-00704"));
        assert_eq!(local_save_key("serial-SLES 00704"), None, "not a key");
        let hash = "0123456789ABCDEF0123456789abcdef01234567";
        assert_eq!(
            local_save_key(&format!("disc-{hash}")),
            Some(format!("disc-{}", hash.to_lowercase()))
        );
        assert_eq!(local_save_key("disc-0123"), None, "too short");
        assert_eq!(local_save_key("abc123"), None, "a library game's id");
        assert_eq!(
            local_save_key("rom-0a1b2c3d-8000").as_deref(),
            Some("rom-0a1b2c3d-8000")
        );
        for wrong in [
            "rom-0A1B2C3D-8000",
            "rom-0a1b2c3d-08000",
            "rom-0a1b2c3d",
            "rom-0a1b2c3-8000",
            "rom-0a1b2c3d-",
        ] {
            assert_eq!(local_save_key(wrong), None, "{wrong}");
        }
        let own = format!("local:{}", "ab".repeat(32));
        let kept = local_bios(&own).unwrap();
        assert_eq!((kept.len(), kept.starts_with("local:abab")), (62, true));
        assert!(kept.len() <= 64, "fits the column");
        assert_eq!(local_bios("local:xyz"), None);
        assert_eq!(local_bios("scph1001"), None);
    }
}
