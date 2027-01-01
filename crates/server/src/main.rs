//! Texel server: the web app, the BIOS and game library, memory cards, and
//! game metadata from Redump, libretro and (optionally) IGDB.

mod access;
mod activity;
mod api;
mod auth;
mod db;
mod diagnostics;
mod ice;
mod limits;
mod mcp;
mod netplay;
mod previews;
mod reads;
mod settings;
mod state;
mod verify;
mod webtransport;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use axum::serve::ListenerExt;
use clap::Parser;
use texel_library::{artwork, cartridge, codes, dat, details, images, names, openbios, scan as library, zipimage};

#[derive(Parser, Debug, Clone)]
#[command(version, about)]
pub struct Config {
    /// Address to listen on.
    #[arg(long, env = "TEXEL_LISTEN", default_value = "0.0.0.0:8080")]
    pub listen: SocketAddr,

    /// PlayStation BIOS images (read-only; any layout of subdirectories,
    /// zipped or not). Several directories: separated by `:`, or the option
    /// repeated.
    #[arg(
        long,
        env = "TEXEL_PS1_BIOS",
        value_delimiter = ':',
        default_value = "/library/ps1/bios"
    )]
    pub ps1_bios: Vec<PathBuf>,

    /// PlayStation games (read-only): CUE/BIN, ISO, CHD, PBP, zipped images.
    /// Several directories: as for `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_PS1_GAMES",
        value_delimiter = ':',
        default_value = "/library/ps1/games"
    )]
    pub ps1_games: Vec<PathBuf>,

    /// PlayStation 2 BIOS images (read-only; any layout of subdirectories,
    /// zipped or not). Several directories: as for `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_PS2_BIOS",
        value_delimiter = ':',
        default_value = "/library/ps2/bios"
    )]
    pub ps2_bios: Vec<PathBuf>,

    /// PlayStation 2 games (read-only): ISO, CHD, zipped images. Several
    /// directories: as for `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_PS2_GAMES",
        value_delimiter = ':',
        default_value = "/library/ps2/games"
    )]
    pub ps2_games: Vec<PathBuf>,

    /// PlayStation Portable games (read-only; listed, not played): ISO,
    /// CHD, zipped images. Several directories: as for `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_PSP_GAMES",
        value_delimiter = ':',
        default_value = "/library/psp/games"
    )]
    pub psp_games: Vec<PathBuf>,

    /// NES and Famicom cartridges (read-only): `.nes`, with their header,
    /// zipped or not; and their `[BIOS]` files. Several directories: as for
    /// `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_NES_GAMES",
        value_delimiter = ':',
        default_value = "/library/nes/games"
    )]
    pub nes_games: Vec<PathBuf>,

    /// Game Boy cartridges (read-only): `.gb`,
    /// zipped or not; and their `[BIOS]` files. Several directories: as for
    /// `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_GB_GAMES",
        value_delimiter = ':',
        default_value = "/library/gb/games"
    )]
    pub gb_games: Vec<PathBuf>,

    /// Super Nintendo cartridges (read-only; listed, not played): `.sfc`, `.smc`,
    /// zipped or not; and their `[BIOS]` files. Several directories: as for
    /// `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_SNES_GAMES",
        value_delimiter = ':',
        default_value = "/library/snes/games"
    )]
    pub snes_games: Vec<PathBuf>,

    /// Nintendo 64 cartridges (read-only; listed, not played): `.z64`, `.n64`, `.v64`,
    /// zipped or not; and their `[BIOS]` files. Several directories: as for
    /// `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_N64_GAMES",
        value_delimiter = ':',
        default_value = "/library/n64/games"
    )]
    pub n64_games: Vec<PathBuf>,

    /// Game Boy Color cartridges (read-only): `.gbc`,
    /// zipped or not; and their `[BIOS]` files. Several directories: as for
    /// `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_GBC_GAMES",
        value_delimiter = ':',
        default_value = "/library/gbc/games"
    )]
    pub gbc_games: Vec<PathBuf>,

    /// Game Boy Advance cartridges (read-only): `.gba`,
    /// zipped or not; and their `[BIOS]` files. Several directories: as for
    /// `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_GBA_GAMES",
        value_delimiter = ':',
        default_value = "/library/gba/games"
    )]
    pub gba_games: Vec<PathBuf>,

    /// SG-1000 cartridges (read-only; listed, not played): `.sg`, `.sc`, `.sf`,
    /// zipped or not; and their `[BIOS]` files. Several directories: as for
    /// `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_SG1000_GAMES",
        value_delimiter = ':',
        default_value = "/library/sg1000/games"
    )]
    pub sg1000_games: Vec<PathBuf>,

    /// Master System cartridges (read-only; listed, not played): `.sms`,
    /// zipped or not; and their `[BIOS]` files. Several directories: as for
    /// `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_MASTERSYSTEM_GAMES",
        value_delimiter = ':',
        default_value = "/library/mastersystem/games"
    )]
    pub mastersystem_games: Vec<PathBuf>,

    /// Mega Drive cartridges (read-only; listed, not played): `.md`, `.gen`,
    /// zipped or not; and their `[BIOS]` files. Several directories: as for
    /// `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_MEGADRIVE_GAMES",
        value_delimiter = ':',
        default_value = "/library/megadrive/games"
    )]
    pub megadrive_games: Vec<PathBuf>,

    /// GameCube BIOS images (read-only). Several directories: as for
    /// `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_GAMECUBE_BIOS",
        value_delimiter = ':',
        default_value = "/library/gamecube/bios"
    )]
    pub gamecube_bios: Vec<PathBuf>,

    /// GameCube games (read-only; listed, not played): ISO, GCM, RVZ, WIA,
    /// zipped images. Several directories: as for `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_GAMECUBE_GAMES",
        value_delimiter = ':',
        default_value = "/library/gamecube/games"
    )]
    pub gamecube_games: Vec<PathBuf>,

    /// Saturn BIOS images (read-only). Several directories: as for
    /// `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_SATURN_BIOS",
        value_delimiter = ':',
        default_value = "/library/saturn/bios"
    )]
    pub saturn_bios: Vec<PathBuf>,

    /// Saturn games (read-only; listed, not played): CUE/BIN, CHD, zipped
    /// images. Several directories: as for `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_SATURN_GAMES",
        value_delimiter = ':',
        default_value = "/library/saturn/games"
    )]
    pub saturn_games: Vec<PathBuf>,

    /// Dreamcast BIOS images (read-only). Several directories: as for
    /// `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_DREAMCAST_BIOS",
        value_delimiter = ':',
        default_value = "/library/dreamcast/bios"
    )]
    pub dreamcast_bios: Vec<PathBuf>,

    /// Dreamcast games (read-only; listed, not played): CUE/BIN, CHD,
    /// zipped images. Several directories: as for `--ps1-bios`.
    #[arg(
        long,
        env = "TEXEL_DREAMCAST_GAMES",
        value_delimiter = ':',
        default_value = "/library/dreamcast/games"
    )]
    pub dreamcast_games: Vec<PathBuf>,

    /// Writable state: memory cards and the metadata cache.
    #[arg(long, env = "TEXEL_STATE", default_value = "/state")]
    pub state: PathBuf,

    /// The built web app.
    #[arg(long, env = "TEXEL_WEB", default_value = "/usr/share/texel/web")]
    pub web: PathBuf,

    /// Fetch metadata (DATs, artwork, IGDB) from third-party websites.
    #[arg(long, env = "TEXEL_FETCH_METADATA", default_value_t = true, action = clap::ArgAction::Set)]
    pub fetch_metadata: bool,

    /// Download the open-source BIOSes (OpenBIOS for the PlayStation,
    /// OpenPS2BIOS for the PlayStation 2) when a newer one is published,
    /// checked at start: games then start without a BIOS dumped from a
    /// console.
    #[arg(long, env = "TEXEL_FETCH_OPEN_BIOS", default_value_t = true, action = clap::ArgAction::Set)]
    pub fetch_open_bios: bool,

    /// Hash game files in the background to verify them against Redump.
    #[arg(long, env = "TEXEL_VERIFY", default_value_t = true, action = clap::ArgAction::Set)]
    pub verify: bool,

    /// Take pictures of Net Yaroze games in the background, by running each
    /// for a while: nobody collects pictures of them.
    #[arg(long, env = "TEXEL_PREVIEWS", default_value_t = true, action = clap::ArgAction::Set)]
    pub previews: bool,

    /// Rescan the library this often, in minutes (0: only at start and on
    /// request).
    #[arg(long, env = "TEXEL_RESCAN_MINUTES", default_value_t = 30)]
    pub rescan_minutes: u64,

    /// IGDB (Twitch) client ID, for descriptions, genres and companies.
    #[arg(long, env = "TEXEL_IGDB_CLIENT_ID")]
    pub igdb_client_id: Option<String>,

    /// IGDB (Twitch) client secret.
    #[arg(long, env = "TEXEL_IGDB_CLIENT_SECRET", hide_env_values = true)]
    pub igdb_client_secret: Option<String>,

    /// Proxies whose `X-Forwarded-For` names the client (an Ingress, a
    /// reverse proxy): addresses or networks, comma-separated
    /// (`10.0.0.0/8,192.168.1.2`). Behind one, set it: visitors' limits
    /// count by address, and would otherwise all count as the proxy.
    #[arg(long, env = "TEXEL_TRUSTED_PROXIES", value_delimiter = ',', value_parser = limits::parse_proxy)]
    pub trusted_proxies: Vec<ipnet::IpNet>,

    /// Rooms a visitor's address may have open at once (0: no limit).
    #[arg(long, env = "TEXEL_VISITOR_ROOMS_AT_ONCE", default_value_t = 2)]
    pub visitor_rooms_at_once: usize,

    /// Rooms a visitor's address may open per hour (0: no limit).
    #[arg(long, env = "TEXEL_VISITOR_ROOMS_PER_HOUR", default_value_t = 10)]
    pub visitor_rooms_per_hour: u32,

    /// Requests per minute a visitor's address may make to the routes
    /// open to visitors: the catalog (covers, codes, SBIs) and the
    /// open-source BIOSes (0: no limit).
    #[arg(long, env = "TEXEL_VISITOR_REQUESTS_PER_MINUTE", default_value_t = 300)]
    pub visitor_requests_per_minute: u32,

    /// Check that a server listening on `--listen` is healthy, and exit.
    #[arg(long)]
    pub healthcheck: bool,

    /// MariaDB (or MySQL) database for saves, settings and hashes:
    /// `mysql://user:password@host:3306/database`.
    #[arg(long, env = "TEXEL_DATABASE_URL", hide_env_values = true)]
    pub database_url: String,

    /// The address users reach Texel at, e.g. `https://texel.example.com`:
    /// for OpenID Connect's redirect URI (`<this>/auth/oidc/callback`),
    /// secure cookies (https), and the check that requests come from
    /// Texel's own pages. Without it, the request's Host is used, over http.
    #[arg(long, env = "TEXEL_PUBLIC_URL")]
    pub public_url: Option<String>,

    /// Netplay's datagrams (WebTransport, over HTTP/3): the UDP address to
    /// listen at, e.g. `[::]:4433`. Needs a certificate and its key for the
    /// name users reach Texel at; rooms then use them (their host may turn
    /// them off).
    #[arg(long, env = "TEXEL_WEBTRANSPORT_LISTEN", requires_all = ["webtransport_cert", "webtransport_key"])]
    pub webtransport_listen: Option<std::net::SocketAddr>,

    /// The certificate chain (PEM), read again when it changes.
    #[arg(long, env = "TEXEL_WEBTRANSPORT_CERT")]
    pub webtransport_cert: Option<PathBuf>,

    /// The certificate's private key (PEM).
    #[arg(long, env = "TEXEL_WEBTRANSPORT_KEY")]
    pub webtransport_key: Option<PathBuf>,

    /// The UDP port browsers reach it at, when a load balancer maps another
    /// to the one listened at (e.g. 443).
    #[arg(long, env = "TEXEL_WEBTRANSPORT_PORT")]
    pub webtransport_port: Option<u16>,

    /// Netplay's direct connections (WebRTC, between members): STUN servers,
    /// e.g. `stun:turn.example.org:3478`. With these or TURN, rooms offer
    /// them (their host may turn them off).
    #[arg(long, env = "TEXEL_STUN_URLS", value_delimiter = ',')]
    pub stun_urls: Vec<String>,

    /// TURN relays for members no direct path reaches, e.g.
    /// `turn:turn.example.org:3478?transport=udp,turns:turn.example.org:5349`:
    /// logins made from their shared secret.
    #[arg(long, env = "TEXEL_TURN_URLS", value_delimiter = ',', requires = "turn_secret")]
    pub turn_urls: Vec<String>,

    /// The TURN servers' shared secret (coturn's `static-auth-secret`).
    #[arg(long, env = "TEXEL_TURN_SECRET", hide_env_values = true)]
    pub turn_secret: Option<String>,

    /// How long a TURN login lasts, in hours (a member's, from joining).
    #[arg(long, env = "TEXEL_TURN_HOURS", default_value_t = 12)]
    pub turn_hours: u64,

    /// OpenID Connect: the provider's issuer URL (sign-in with it is offered
    /// when set, with the client id).
    #[arg(long, env = "TEXEL_OIDC_ISSUER")]
    pub oidc_issuer: Option<String>,

    #[arg(long, env = "TEXEL_OIDC_CLIENT_ID")]
    pub oidc_client_id: Option<String>,

    /// Absent for a public client (PKCE only).
    #[arg(long, env = "TEXEL_OIDC_CLIENT_SECRET", hide_env_values = true)]
    pub oidc_client_secret: Option<String>,

    #[arg(long, env = "TEXEL_OIDC_SCOPES", default_value = "openid profile email")]
    pub oidc_scopes: String,

    /// The claim listing a user's groups (in the ID token or userinfo).
    #[arg(long, env = "TEXEL_OIDC_GROUPS_CLAIM", default_value = "groups")]
    pub oidc_groups_claim: String,

    /// Who may sign in with OpenID Connect: members of any of these groups
    /// (comma-separated). Empty: anyone the provider accepts.
    #[arg(long, env = "TEXEL_OIDC_USER_GROUPS", value_delimiter = ',')]
    pub oidc_user_groups: Vec<String>,

    /// Administrators: members of any of these groups (comma-separated).
    #[arg(long, env = "TEXEL_OIDC_ADMIN_GROUPS", value_delimiter = ',')]
    pub oidc_admin_groups: Vec<String>,

    /// Administrators by subject, e-mail address or user name
    /// (comma-separated).
    #[arg(long, env = "TEXEL_OIDC_ADMIN_USERS", value_delimiter = ',')]
    pub oidc_admin_users: Vec<String>,

    /// The provider's name, on the sign-in button.
    #[arg(long, env = "TEXEL_OIDC_NAME", default_value = "single sign-on")]
    pub oidc_name: String,

    /// Sessions last this many days.
    #[arg(long, env = "TEXEL_SESSION_DAYS", default_value_t = 30)]
    pub session_days: u64,

    /// Invitation and reset tokens expire after this many days.
    #[arg(long, env = "TEXEL_INVITE_DAYS", default_value_t = 7)]
    pub invite_days: u64,

    /// Prints a new invitation token (noted with this text) and exits: to
    /// invite someone without an administrator (no OpenID Connect).
    #[arg(long, value_name = "NOTE")]
    pub create_invite: Option<String>,

    /// Log format.
    #[arg(long, env = "TEXEL_LOG_FORMAT", default_value = "text", value_parser = ["text", "json"])]
    pub log_format: String,
}

impl Config {
    /// OpenID Connect's settings, when configured.
    pub fn oidc(&self) -> Option<auth::oidc::OidcConfig> {
        let list = |v: &[String]| -> Vec<String> {
            v.iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        };
        Some(auth::oidc::OidcConfig {
            issuer: self.oidc_issuer.clone().filter(|s| !s.is_empty())?,
            client_id: self.oidc_client_id.clone().filter(|s| !s.is_empty())?,
            client_secret: self.oidc_client_secret.clone().filter(|s| !s.is_empty()),
            scopes: self.oidc_scopes.clone(),
            groups_claim: self.oidc_groups_claim.clone(),
            user_groups: list(&self.oidc_user_groups),
            admin_groups: list(&self.oidc_admin_groups),
            admin_users: list(&self.oidc_admin_users),
            name: self.oidc_name.clone(),
        })
    }

    /// Each console's BIOS and game directories (empty paths, as in
    /// `a::b`, skipped).
    pub fn library_roots(&self) -> Vec<library::Root> {
        use library::{Platform, Root};
        let dirs = |given: &[PathBuf]| given.iter().filter(|p| !p.as_os_str().is_empty()).cloned().collect();
        // Not every library has these: a default directory that is not there
        // is left out, without the scan's warning.
        let listed = |given: &[PathBuf]| {
            let mut dirs: Vec<PathBuf> = dirs(given);
            dirs.retain(|d| !is_default_dir(d) || d.is_dir());
            dirs
        };
        vec![
            Root {
                console: Platform::Ps1,
                bios: dirs(&self.ps1_bios),
                games: dirs(&self.ps1_games),
            },
            Root {
                console: Platform::Ps2,
                bios: dirs(&self.ps2_bios),
                games: dirs(&self.ps2_games),
            },
            Root {
                console: Platform::Psp,
                bios: Vec::new(),
                games: listed(&self.psp_games),
            },
            Root {
                console: Platform::Nes,
                bios: Vec::new(),
                games: listed(&self.nes_games),
            },
            Root {
                console: Platform::Gb,
                bios: Vec::new(),
                games: listed(&self.gb_games),
            },
            Root {
                console: Platform::Snes,
                bios: Vec::new(),
                games: listed(&self.snes_games),
            },
            Root {
                console: Platform::N64,
                bios: Vec::new(),
                games: listed(&self.n64_games),
            },
            Root {
                console: Platform::Gbc,
                bios: Vec::new(),
                games: listed(&self.gbc_games),
            },
            Root {
                console: Platform::Gba,
                bios: Vec::new(),
                games: listed(&self.gba_games),
            },
            Root {
                console: Platform::GameCube,
                bios: listed(&self.gamecube_bios),
                games: listed(&self.gamecube_games),
            },
            Root {
                console: Platform::Sg1000,
                bios: Vec::new(),
                games: listed(&self.sg1000_games),
            },
            Root {
                console: Platform::MasterSystem,
                bios: Vec::new(),
                games: listed(&self.mastersystem_games),
            },
            Root {
                console: Platform::MegaDrive,
                bios: Vec::new(),
                games: listed(&self.megadrive_games),
            },
            Root {
                console: Platform::Saturn,
                bios: listed(&self.saturn_bios),
                games: listed(&self.saturn_games),
            },
            Root {
                console: Platform::Dreamcast,
                bios: listed(&self.dreamcast_bios),
                games: listed(&self.dreamcast_games),
            },
        ]
    }
}

/// Is this where a console's BIOSes or games are when the configuration does
/// not say (`/library/ps1/games`...)?
pub fn is_default_dir(dir: &std::path::Path) -> bool {
    library::Platform::ALL.iter().any(|p| {
        let of = std::path::Path::new("/library").join(p.key());
        dir == of.join("bios") || dir == of.join("games")
    })
}

/// The TLS backend (outgoing connections: OpenID Connect, avatars, the
/// database): aws-lc-rs, with post-quantum key exchange (rustls deprecates
/// *ring*'s provider for lacking it).
pub fn tls_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::aws_lc_rs::default_provider()
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config = Config::parse();
    if config.healthcheck {
        return healthcheck(config.listen).await;
    }
    let provider = tls_provider().install_default();
    if let Some(note) = &config.create_invite {
        // Only the invitation on the output.
        let db = db::Db::connect(&config.database_url).await?;
        let token = auth::create_invite_cli(&db, note, config.invite_days).await?;
        let base = config
            .public_url
            .as_deref()
            .unwrap_or("http://<texel>")
            .trim_end_matches('/');
        println!(
            "{token}\n{base}/register?token={token}\n(valid {} days)",
            config.invite_days
        );
        return Ok(());
    }
    init_logging(&config.log_format);
    if provider.is_err() {
        tracing::warn!("a rustls crypto provider was already installed");
    }

    let cache = config.state.join("cache");
    std::fs::create_dir_all(&cache).with_context(|| format!("creating {}", cache.display()))?;

    for root in config.library_roots() {
        let list = |dirs: &[PathBuf]| {
            dirs.iter()
                .map(|d| d.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        };
        tracing::info!(
            console = root.console.name(),
            bios = %list(&root.bios),
            games = %list(&root.games),
            "library"
        );
    }

    let db = db::Db::connect(&config.database_url).await?;
    if config.oidc().is_none() && (config.oidc_issuer.is_some() || config.oidc_client_id.is_some()) {
        anyhow::bail!("OpenID Connect needs both TEXEL_OIDC_ISSUER and TEXEL_OIDC_CLIENT_ID");
    }
    let hashes = db.hashes().await.context("loading hashes")?;
    let settings = settings::load(&db).await.context("loading the settings")?;
    let state = Arc::new(state::AppState::new(config.clone(), db, hashes, settings)?);
    state.load_cached_dats().await;
    {
        let catalog = state.catalog();
        let db = tokio::task::spawn_blocking(move || codes::CodeDb::load(&catalog)).await?;
        *state.codes.write().await = Arc::new(db);
    }

    // Serving at once: the first scan runs in the background (`/readyz`
    // says so until it is done), and zipped images' seek indexes after it.
    tokio::spawn(background(state.clone()));
    if state.config.previews {
        tokio::spawn(previews::run(state.clone()));
    }
    tokio::spawn(state::index_zips(state.clone()));
    tokio::spawn(diagnostics::run(state.clone()));
    if let (Some(listen), Some(cert), Some(key)) = (
        config.webtransport_listen,
        config.webtransport_cert.clone(),
        config.webtransport_key.clone(),
    ) {
        let setup = webtransport::Setup {
            listen,
            cert,
            key,
            public_port: config.webtransport_port.unwrap_or(listen.port()),
        };
        // Netplay works without: a warning, not a failure.
        if let Err(e) = webtransport::start(state.clone(), setup).await {
            tracing::warn!(error = format!("{e:#}"), "netplay's datagrams are off");
        }
    }

    let app = api::router(state.clone());
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("binding {}", config.listen))?
        // Rooms' inputs are small messages, wanted at once: not held back
        // to go with the next.
        .tap_io(|stream| {
            if let Err(e) = stream.set_nodelay(true) {
                tracing::debug!(error = %e, "small messages may wait");
            }
        });
    tracing::info!(listen = %config.listen, "serving");
    // The connection's address: visitors' limits (see `limits`).
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown())
    .await?;
    Ok(())
}

/// The first scan, DAT refreshes, verification and periodic rescans.
async fn background(state: Arc<state::AppState>) {
    state.rescan().await;
    // New DATs bring CUE sheets for BIN files found without one, a new
    // open-source BIOS a BIOS: scanned again.
    let mut again = state.config.fetch_metadata && state.refresh_dats(false).await;
    if state.config.fetch_metadata {
        state.refresh_codes().await;
    }
    if state.config.fetch_open_bios {
        again |= openbios::refresh(&state.http, &state.open_bios_dir()).await;
    }
    if again {
        state.rescan().await;
    }
    let mut last_scan = tokio::time::Instant::now();
    loop {
        if let Err(e) = state.db.clean_auth().await {
            tracing::warn!(error = %e, "cleaning sessions up failed");
        }
        if let Err(e) = state.db.prune_activity().await {
            tracing::warn!(error = %e, "pruning activity failed");
        }
        if let Err(e) = state.db.prune_diagnostics().await {
            tracing::warn!(error = %e, "pruning diagnostics failed");
        }
        fetch_details(&state).await;
        if state.config.verify {
            verify::run(&state).await;
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
        let every = state.config.rescan_minutes;
        if every > 0 && last_scan.elapsed() >= Duration::from_secs(every * 60) {
            state.rescan().await;
            if state.config.fetch_metadata && state.refresh_dats(false).await {
                state.rescan().await;
            }
            if state.config.fetch_metadata {
                state.refresh_codes().await;
            }
            last_scan = tokio::time::Instant::now();
        }
    }
}

/// Looks up the details of every game that has none kept, one at a time.
async fn fetch_details(state: &state::AppState) {
    let (catalog, lib) = (state.catalog(), state.library.read().await.clone());
    let mut fetched = 0;
    // Cartridges come by the thousand, with facts of their own: the rest is
    // looked up as they are looked at.
    for game in lib.games.iter().filter(|g| !g.console.is_cartridge()) {
        let identity = state.identify(game).await;
        let (title, overrides) = (&identity.title, game.overrides.as_ref());
        if game.looked_up(identity.name.as_deref()) && details::wanted(&catalog, game.console, title, overrides) {
            details::details(
                &catalog,
                state.igdb.as_ref(),
                game.console,
                title,
                &identity.tags,
                overrides,
            )
            .await;
            fetched += 1;
            // Gently: each lookup is several requests, and Wikimedia
            // rate-limits bursts.
            let refused = details::failed_recently(title);
            tokio::time::sleep(if refused {
                details::REFUSED
            } else {
                Duration::from_secs(3)
            })
            .await;
        }
    }
    if fetched > 0 {
        tracing::info!(games = fetched, "game details fetched");
    }
}

/// A minimal HTTP probe of /healthz, for container health checks (the
/// runtime image has no shell or curl).
async fn healthcheck(mut addr: SocketAddr) -> anyhow::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    if addr.ip().is_unspecified() {
        addr.set_ip(std::net::Ipv4Addr::LOCALHOST.into());
    }
    let probe = async {
        let mut stream = tokio::net::TcpStream::connect(addr).await?;
        stream
            .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await?;
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await?;
        anyhow::ensure!(response.starts_with(b"HTTP/1.1 200"), "unhealthy");
        Ok(())
    };
    tokio::time::timeout(Duration::from_secs(5), probe).await?
}

fn init_logging(format: &str) {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    if format == "json" {
        builder.json().init();
    } else {
        builder.init();
    }
}

async fn shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = term => {},
    }
    tracing::info!("shutting down");
}
