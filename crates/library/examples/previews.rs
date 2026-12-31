//! Takes the pictures of a folder's Net Yaroze games (`preview`):
//!
//! ```sh
//! cargo run --release -p texel-library --example previews -- BIOS GAMES CACHE [AT_ONCE]
//! ```

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use texel_library::scan::{Platform, Root, scan};
use texel_library::{dat::AllDats, preview, seen::Seen};

fn main() -> anyhow::Result<()> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [bios, games, cache, ..] = args.as_slice() else {
        anyhow::bail!("usage: previews BIOS GAMES CACHE [AT_ONCE]");
    };
    let at_once = args.get(3).and_then(|n| n.to_str()?.parse().ok()).unwrap_or(1);
    let bios = std::fs::read(bios)?;
    let root = Root {
        console: Platform::Ps1,
        bios: vec![],
        games: vec![games.clone()],
    };
    let lib = scan(&[root], &cache.join("zip-index"), &AllDats::default(), &Seen::default());
    let left = Mutex::new(lib.games.iter());
    std::thread::scope(|s| {
        for _ in 0..at_once {
            s.spawn(|| {
                loop {
                    let Some(g) = left.lock().ok().and_then(|mut l| l.next()) else {
                        return;
                    };
                    let started = std::time::Instant::now();
                    let taken = preview::take(cache, g, || Ok(bios.clone()));
                    let place = preview::image(cache, g);
                    let place = place
                        .as_deref()
                        .and_then(Path::file_name)
                        .map(|n| n.to_string_lossy().into_owned());
                    println!(
                        "{}\t{}\t{:?}\t{:?}",
                        g.rel,
                        place.unwrap_or_default(),
                        started.elapsed(),
                        taken.err()
                    );
                }
            });
        }
    });
    Ok(())
}
