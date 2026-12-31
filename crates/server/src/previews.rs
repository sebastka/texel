//! Pictures of Net Yaroze games, taken in the background by running them
//! (`texel_library::preview`), one at a time.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::state::AppState;
use texel_library::preview;
use texel_library::scan::{Console, read_bios};

/// Takes the pictures missing, then looks again every minute: the library
/// changes, and a BIOS may only just have been downloaded.
pub async fn run(state: Arc<AppState>) {
    // After the first scan.
    while !state.ready.load(Ordering::Relaxed) {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    loop {
        take(&state).await;
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

async fn take(state: &AppState) {
    let lib = state.library.read().await.clone();
    // The open-source one runs them all, and is nearly always there.
    let ps1 = || lib.bios.iter().filter(|b| b.console == Console::Ps1);
    let Some(bios) = ps1().find(|b| b.open_source()).or_else(|| ps1().next()).cloned() else {
        return;
    };
    let mut taken = 0;
    for game in lib.games.iter().filter(|g| g.net_yaroze) {
        let (cache, game, bios) = (state.catalog().cache, game.clone(), bios.clone());
        let name = game.rel.clone();
        match tokio::task::spawn_blocking(move || preview::take(&cache, &game, || read_bios(&bios))).await {
            Ok(Ok(new)) => {
                if new && taken == 0 {
                    tracing::info!("taking pictures of Net Yaroze games");
                }
                taken += u32::from(new);
            }
            Ok(Err(e)) => tracing::warn!(game = %name, error = format!("{e:#}"), "taking a game's picture failed"),
            Err(e) => tracing::warn!(game = %name, error = %e, "taking a game's picture failed"),
        }
    }
    if taken > 0 {
        tracing::info!(games = taken, "pictures of Net Yaroze games taken");
    }
}
