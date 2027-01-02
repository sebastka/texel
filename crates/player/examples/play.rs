//! Plays a game without a window, to check and time the player: BIOS and
//! disc, or a state too; saves the picture (PNG) at the end.
//!
//! ```sh
//! cargo run --release -p texel-player --example play -- ps2 BIOS DISC SECONDS OUT.png [STATE]
//! ```
//!
//! `FAST=1`: as fast as it can. `PRESS=start@3,cross@5`: buttons held for a
//! tenth of a second, at so many seconds.

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use texel_player::{Console, Event, Game, Player, Settings, pads};

#[global_allocator]
static HEAP: texel_player::Heap = texel_player::Heap;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [console, bios, disc, seconds, out, state @ ..] = &args[..] else {
        return Err("usage: play ps1|ps2 BIOS DISC SECONDS OUT.png [STATE]".into());
    };
    let console = if console == "ps1" { Console::Ps1 } else { Console::Ps2 };
    let path = std::path::absolute(disc)?;
    let index = std::env::temp_dir().join("texel-play-index");
    let found = texel_library::scan::open_file(console, &path, &index, &Default::default())
        .into_iter()
        .next()
        .ok_or("not a disc image")?;
    let game = Game {
        console: console.into(),
        cartridge: None,
        bios: std::fs::read(bios)?,
        program: None,
        disc: Some(texel_player::disc::from_library(&found, None)?),
        cards: [Some(Vec::new()), None],
        state: state.first().map(std::fs::read).transpose()?,
        microphones: false,
        settings: Settings {
            scale: std::env::var("SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(1),
            ..Settings::default()
        },
    };
    pads::in_game(true);
    let player = Player::start(game, |e| match e {
        Event::Card { slot, image } => println!("card {slot} written: {} bytes", image.len()),
        e => println!("{e:?}"),
    });
    if std::env::var_os("FAST").is_some() {
        player.fast(true);
    }
    let presses: Vec<(u16, f32)> = std::env::var("PRESS")
        .unwrap_or_default()
        .split(',')
        .filter_map(|p| {
            let (button, at) = p.split_once('@')?;
            let bit = pads::BUTTONS.iter().position(|b| b.eq_ignore_ascii_case(button))?;
            Some((1 << bit, at.parse().ok()?))
        })
        .collect();
    let started = Instant::now();
    let seconds: f32 = seconds.parse()?;
    while started.elapsed().as_secs_f32() < seconds {
        let now = started.elapsed().as_secs_f32();
        let held = presses
            .iter()
            .filter(|(_, at)| (*at..at + 0.1).contains(&now))
            .fold(0, |m, (b, _)| m | b);
        player.keys(pads::Pad {
            buttons: held,
            ..pads::Pad::default()
        });
        std::thread::sleep(Duration::from_millis(10));
    }
    let (to, from) = channel();
    let t = Instant::now();
    player.save_state(move |s| {
        let _ = to.send(s);
    });
    let saved = from.recv()??;
    println!("state saved in {:?}: {} bytes", t.elapsed(), saved.state.len());
    if let Some(p) = saved.picture {
        std::fs::write(out, p)?;
    }
    if let Ok(path) = std::env::var("SAVE") {
        std::fs::write(path, &saved.state)?;
    }
    let (to, from) = channel();
    player.load_state(saved.state, move |r| {
        let _ = to.send(r);
    });
    from.recv()??;
    std::thread::sleep(Duration::from_millis(500));
    Ok(())
}
