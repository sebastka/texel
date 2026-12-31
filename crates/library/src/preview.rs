//! Pictures of games nobody collects pictures of (Net Yaroze games), taken
//! from the games: each is run for a while, without a screen, and the frame
//! with the most to see is kept.

use std::path::{Path, PathBuf};

use anyhow::Context;
use texel_ps1::{System, button};

use crate::platform::Platform;
use crate::scan::{self, Game};

/// Frames run at most: 50 seconds or so of the console's time, 5 to 10 of a
/// computer's.
const FRAMES: u32 = 2700;
/// A picture is looked at every so many frames.
const EVERY: u32 = 20;
/// Buttons pressed one after the other to leave titles and menus, from
/// frame `PRESS_FROM`, one every `PRESS_EVERY` frames.
const PRESSES: [u16; 3] = [button::START, button::CROSS, button::CIRCLE];
const PRESS_FROM: u32 = 900;
const PRESS_EVERY: u32 = 150;

/// Written in the "none" markers: a new way of taking pictures gets a new
/// number, and games without one are tried again.
const VERSION: &[u8] = b"1\n";

/// Where a game's picture is, or would be (`cache`: `Catalog`'s). A new version of its files gets a
/// new one.
fn path_of(cache: &Path, game: &Game) -> PathBuf {
    let mut key = game.id.clone();
    for f in &game.files {
        key.extend(["\n", &f.version()]);
    }
    let name = format!("{}.png", crate::cache_key(&key));
    cache.join("previews").join(name)
}

/// Are this game's pictures its own?
fn wanted(game: &Game) -> bool {
    game.net_yaroze && game.console == Platform::Ps1 && game.error.is_none()
}

/// A game's picture, when it has been taken.
pub fn image(cache: &Path, game: &Game) -> Option<PathBuf> {
    let path = wanted(game).then(|| path_of(cache, game))?;
    path.exists().then_some(path)
}

/// Takes a game's picture, unless that was done. `bios`: a PlayStation's.
/// Blocking, for seconds. True when there is a new picture.
pub fn take(cache: &Path, game: &Game, bios: impl FnOnce() -> anyhow::Result<Vec<u8>>) -> anyhow::Result<bool> {
    if !wanted(game) {
        return Ok(false);
    }
    let path = path_of(cache, game);
    let none = path.with_extension("none");
    if path.exists() || std::fs::read(&none).is_ok_and(|v| v == VERSION) {
        return Ok(false);
    }
    let bios = bios()?;
    let dir = path.parent().context("no directory for pictures")?;
    std::fs::create_dir_all(dir)?;
    // First: a game that brings the program down is not tried again.
    std::fs::write(&none, VERSION)?;
    let Some(picture) = best_frame(&bios, game)? else {
        return Ok(false);
    };
    write_png(&path, &picture)?;
    std::fs::remove_file(&none)?;
    Ok(true)
}

struct Picture {
    rgba: Vec<u8>,
    width: usize,
    height: usize,
}

/// The frame of a game's first minute with the most to see; none if it
/// shows next to nothing.
fn best_frame(bios: &[u8], game: &Game) -> anyhow::Result<Option<Picture>> {
    let mut system = System::new(bios)?;
    system.set_skip_shell(true);
    system.insert_disc(Some(scan::drive_disc(game)?));
    let mut best: Option<(u32, Picture)> = None;
    let mut sound = Vec::new();
    for n in 1..=FRAMES {
        let pressed = n.checked_sub(PRESS_FROM).map_or(0, |since| {
            let which = PRESSES[(since / PRESS_EVERY) as usize % PRESSES.len()];
            if since % PRESS_EVERY < 6 { which } else { 0 }
        });
        system.set_buttons(0, pressed);
        system.run_frame();
        sound.clear();
        system.take_audio(&mut sound);
        if n % EVERY != 0 {
            continue;
        }
        let (rgba, width, height) = system.frame();
        let seen = interest(rgba, width, height);
        if seen > best.as_ref().map_or(MIN_INTEREST, |(b, _)| *b) {
            let picture = Picture {
                rgba: rgba.to_vec(),
                width,
                height,
            };
            best = Some((seen, picture));
        }
    }
    Ok(best.map(|(_, p)| p))
}

/// Less than this is a blank screen, or a word on one.
const MIN_INTEREST: u32 = 1;

/// How much there is to see in a picture: in how many places, of 32 by 24,
/// something is drawn, and in how many colours.
fn interest(rgba: &[u8], width: usize, height: usize) -> u32 {
    const ACROSS: usize = 32;
    const DOWN: usize = 24;
    if width < ACROSS || height < DOWN {
        return 0;
    }
    let mut colours = [false; 512];
    let mut places = 0;
    for place in 0..ACROSS * DOWN {
        let (x0, y0) = (place % ACROSS * width / ACROSS, place / ACROSS * height / DOWN);
        let (mut low, mut high) = ([255u8; 3], [0u8; 3]);
        for y in y0..y0 + height / DOWN {
            for x in x0..x0 + width / ACROSS {
                let i = (y * width + x) * 4;
                let Some(&[r, g, b]) = rgba.get(i..i + 3).and_then(|p| p.first_chunk()) else {
                    return 0;
                };
                for (c, v) in [r, g, b].into_iter().enumerate() {
                    low[c] = low[c].min(v);
                    high[c] = high[c].max(v);
                }
                colours[usize::from(r >> 5) << 6 | usize::from(g >> 5) << 3 | usize::from(b >> 5)] = true;
            }
        }
        places += u32::from(low.iter().zip(high).any(|(l, h)| h - l > 24));
    }
    let colours = colours.iter().filter(|c| **c).count() as u32;
    // Colours count, up to a point: noise has them all.
    places * (8 + colours.min(56)) / 64
}

fn write_png(path: &Path, p: &Picture) -> anyhow::Result<()> {
    let tmp = path.with_extension("tmp");
    let file = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
    let mut out = png::Encoder::new(file, u32::try_from(p.width)?, u32::try_from(p.height)?);
    out.set_color(png::ColorType::Rgb);
    let rgb: Vec<u8> = p
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|c| [c[0], c[1], c[2]])
        .collect();
    let mut out = out.write_header()?;
    out.write_image_data(&rgb)?;
    out.finish()?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}
