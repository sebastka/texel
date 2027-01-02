//! Plays a ROM by a script, for a look: `play ROM OUT "300 A 60 START 300 !"`:
//! frames to run, buttons to press (`DOWN`, `A+B`; `A*300` for
//! as many frames), and
//!
//! - `!`: a picture, `OUT01.png` and so on,
//! - `?`: the registers, `@HEX`: 32 bytes of memory,
//! - `off`, `on`: without the codes, and with them again,
//! - `card:FILE`: a card for the e-Reader,
//! - `dump:FILE`: the large memory, `sound:FILE`: the sound since the start.
//!
//! `BIOS`: a console's own to run it with. `CODES`: cheat codes. `SAVE`:
//! what the cartridge keeps, a `.sav`. `LINK`: a second console with the same
//! ROM and a cable (`3`, `4`: as many consoles; `empty`, `empty4`: the others
//! without a cartridge; `WIRELESS`: adapters instead of the cable); `1:A` and `2:A` are for one of them only.

use std::io::Read;

use texel_gba::{HEIGHT, System, WIDTH, button, card, codes, link::Link};

fn read(file: &str) -> Vec<u8> {
    let data = std::fs::read(file).unwrap();
    if !data.starts_with(b"PK") {
        return data;
    }
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
    let mut out = Vec::new();
    zip.by_index(0).unwrap().read_to_end(&mut out).unwrap();
    out
}

enum Consoles {
    One(Box<System>),
    Two(Box<Link>),
}

impl Consoles {
    fn all(&mut self) -> &mut [System] {
        match self {
            Self::One(s) => std::slice::from_mut(s),
            Self::Two(l) => l.consoles_mut(),
        }
    }

    /// The first one's sound is kept.
    fn run(&mut self, frames: u32, sound: &mut Vec<i16>) {
        for _ in 0..frames {
            match self {
                Self::One(s) => s.run_frame(),
                Self::Two(l) => l.run_frame(),
            }
            for (i, s) in self.all().iter_mut().enumerate() {
                let samples = s.take_audio();
                if i == 0 {
                    sound.extend(samples);
                }
            }
        }
    }

    /// Side by side.
    fn picture(&mut self, file: &str) {
        let frames: Vec<Vec<u8>> = self.all().iter().map(System::frame).collect();
        let all: Vec<u8> = (0..HEIGHT)
            .flat_map(|y| frames.iter().flat_map(move |f| &f[4 * WIDTH * y..4 * WIDTH * (y + 1)]))
            .copied()
            .collect();
        let file = std::fs::File::create(file).unwrap();
        let mut e = png::Encoder::new(file, (WIDTH * frames.len()) as u32, HEIGHT as u32);
        e.set_color(png::ColorType::Rgba);
        e.write_header().unwrap().write_image_data(&all).unwrap();
    }
}

fn buttons(names: &str) -> u16 {
    names.split('+').fold(0, |all, b| {
        all | match b {
            "A" => button::A,
            "B" => button::B,
            "SELECT" => button::SELECT,
            "START" => button::START,
            "RIGHT" => button::RIGHT,
            "LEFT" => button::LEFT,
            "UP" => button::UP,
            "DOWN" => button::DOWN,
            "R" => button::R,
            "L" => button::L,
            _ => panic!("{b}?"),
        }
    })
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (rom, out, script) = (args.next().unwrap(), args.next().unwrap(), args.next().unwrap());
    let bios = std::env::var("BIOS").ok().map(|file| read(&file));
    let rom = read(&rom);
    let cheats = std::env::var("CODES").map_or_else(|_| Vec::new(), |text| codes::parse(&text).unwrap());
    let console = || {
        let mut s = System::new(&rom, bios.as_deref()).unwrap();
        if let Ok(file) = std::env::var("SAVE") {
            s.set_battery(&read(&file)).unwrap();
        }
        s.set_codes(cheats.clone());
        s
    };
    let mut all = if std::env::var_os("LINK").is_some() {
        let how = std::env::var("LINK").unwrap_or_default();
        let other = || {
            if how.starts_with("empty") {
                System::empty(bios.as_deref()).unwrap()
            } else {
                console()
            }
        };
        let mut link = Link::new(console(), other());
        let count = how.chars().last().and_then(|c| c.to_digit(10)).unwrap_or(2);
        for _ in 2..count {
            assert!(link.add(other()), "four at most");
        }
        link.set_wireless(std::env::var_os("WIRELESS").is_some());
        Consoles::Two(Box::new(link))
    } else {
        Consoles::One(Box::new(console()))
    };
    let mut pictures = 0;
    let mut sound = Vec::new();
    for what in script.split_whitespace() {
        if let Ok(frames) = what.parse::<u32>() {
            all.run(frames, &mut sound);
        } else if what == "?" {
            for s in all.all() {
                println!("{:08x?}", s.debug_registers());
            }
        } else if let Some(at) = what.strip_prefix('@') {
            let at = u32::from_str_radix(at, 16).unwrap();
            for s in all.all() {
                let bytes: Vec<u8> = (at..at + 32).map(|at| s.debug_read(at)).collect();
                println!("{at:08x}: {bytes:02x?}");
            }
        } else if let Some(file) = what.strip_prefix("dump:") {
            let last = all.all().len() - 1;
            let bytes: Vec<u8> = (0x0200_0000..0x0204_0000)
                .map(|at| all.all()[last].debug_read(at))
                .collect();
            std::fs::write(file, bytes).unwrap();
        } else if let Some(file) = what.strip_prefix("card:") {
            let cards = card::Card::read(&std::fs::read(file).unwrap()).expect("no card");
            all.all().iter_mut().find(|s| s.has_cards()).unwrap().show_cards(cards);
        } else if let Some(file) = what.strip_prefix("sound:") {
            let bytes: Vec<u8> = sound.drain(..).flat_map(i16::to_le_bytes).collect();
            std::fs::write(file, bytes).unwrap();
        } else if matches!(what, "on" | "off") {
            for s in all.all() {
                s.set_codes(if what == "on" { cheats.clone() } else { Vec::new() });
            }
        } else if what == "!" {
            pictures += 1;
            all.picture(&format!("{out}{pictures:02}.png"));
        } else {
            let (whose, names) = match what.split_once(':') {
                Some((n, names)) => (Some(n.parse::<usize>().unwrap() - 1), names),
                None => (None, what),
            };
            let (names, frames) = names.split_once('*').unwrap_or((names, "6"));
            let frames = frames.parse().unwrap();
            for (held, frames) in [(buttons(names), frames), (0, 6)] {
                for (i, s) in all.all().iter_mut().enumerate() {
                    if whose.is_none_or(|w| w == i) {
                        s.set_buttons(held);
                    }
                }
                all.run(frames, &mut sound);
            }
        }
    }
}
