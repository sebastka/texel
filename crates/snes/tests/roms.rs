//! Public test ROMs: those of `roms/roms.zip` (made by `roms/update.py`),
//! and more when `TEXEL_SNES_TESTS` is a folder with the collection
//! <https://github.com/PeterLemon/SNES>, unpacked (it has no licence to be
//! kept here).

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use texel_snes::System;

/// Those that fail, as `failing.txt` beside this file has them: one that
/// passes, or another that fails, fails the test.
const FAILING: &str = include_str!("failing.txt");

/// A ROM, and the picture its author took of it, where there is one.
type Files = BTreeMap<String, (Vec<u8>, Option<Picture>)>;

struct Picture {
    size: (usize, usize),
    /// Five bits of each colour, as the console has.
    pixels: Vec<[u8; 3]>,
}

impl Picture {
    fn read(file: &Path) -> Option<Self> {
        let mut decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(file).ok()?));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder.read_info().ok()?;
        let mut data = vec![0; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut data).ok()?;
        let each = info.color_type.samples();
        (each >= 3).then(|| Self {
            size: (info.width as usize, info.height as usize),
            pixels: data[..info.buffer_size()]
                .chunks_exact(each)
                .map(|p| [p[0] >> 3, p[1] >> 3, p[2] >> 3])
                .collect(),
        })
    }

    /// How many points in a thousand differ from the console's picture.
    fn differ(&self, s: &System) -> usize {
        let (size, now) = (s.size(), s.frame());
        // (Some were taken at twice the size.)
        let at = |x: usize, y: usize| &now[4 * (y * size.1 / self.size.1 * size.0 + x * size.0 / self.size.0)..][..3];
        let wrong = (0..self.pixels.len())
            .filter(|i| {
                let here = at(i % self.size.0, i / self.size.0);
                // (Programs make eight bits of five in different ways.)
                self.pixels[*i].iter().zip(here).any(|(a, b)| a.abs_diff(b >> 3) > 1)
            })
            .count();
        (wrong * 1000).div_ceil(self.pixels.len())
    }
}

fn packed() -> Files {
    let data = include_bytes!("roms/roms.zip");
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
    (0..zip.len())
        .map(|i| {
            let mut file = zip.by_index(i).unwrap();
            let mut data = Vec::new();
            file.read_to_end(&mut data).unwrap();
            (file.name().unwrap().into_owned(), (data, None))
        })
        .collect()
}

/// Those with a picture to compare with.
fn unpacked(root: &Path, dir: &Path, out: &mut Files) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = e.path();
        if path.is_dir() {
            unpacked(root, &path, out);
        } else if path.extension().is_some_and(|e| e == "sfc")
            && let Some(picture) = Picture::read(&path.with_extension("png"))
        {
            let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            out.insert(name, (std::fs::read(&path).unwrap(), Some(picture)));
        }
    }
}

/// What is written on the screen, for a map at the memory's start and a font
/// in ASCII's order.
fn screen(s: &System) -> String {
    let lines: Vec<String> = (0..28)
        .map(|y| {
            let line: String = (0..32)
                .map(|x| {
                    let c = s.debug_picture(2 * (32 * y + x));
                    if (0x20..0x7F).contains(&c) { char::from(c) } else { ' ' }
                })
                .collect();
            line.trim().to_owned()
        })
        .filter(|l| !l.is_empty())
        .collect();
    lines.join(" / ")
}

/// The picture, in the folder `TEXEL_SNES_PICTURES`.
fn save(name: &str, s: &System) {
    let Ok(dir) = std::env::var("TEXEL_SNES_PICTURES") else {
        return;
    };
    let file = Path::new(&dir).join(format!("{}.png", name.replace(['/', ' '], "_")));
    let (width, height) = s.size();
    let mut e = png::Encoder::new(std::fs::File::create(file).unwrap(), width as u32, height as u32);
    e.set_color(png::ColorType::Rgba);
    e.write_header().unwrap().write_image_data(&s.frame()).unwrap();
}

fn run(name: &str, rom: &[u8], expected: Option<&Picture>) -> Result<(), String> {
    let mut s = System::new(rom, None, None).map_err(|e| e.to_string())?;
    if let Some(expected) = expected {
        // (Taken at some time: of those that move, early on.)
        let mut best = 1000;
        for _ in 0..60 * 45 {
            s.run_frame();
            best = best.min(expected.differ(&s));
            if best == 0 {
                return Ok(());
            }
        }
        save(name, &s);
        return Err(format!("{best} points in 1000 differ at best"));
    }
    for f in 0..60 * 60 {
        s.run_frame();
        if f % 30 == 0 {
            let text = screen(&s);
            if text.contains("Success") {
                return Ok(());
            }
            if text.contains("Fail") {
                break;
            }
        }
    }
    save(name, &s);
    Err(screen(&s))
}

#[test]
fn test_roms() {
    let mut files = packed();
    assert_eq!(
        files.remove("VERSION").unwrap().0,
        include_str!("roms/version.txt").trim().as_bytes(),
        "roms.zip is not of version.txt's release: run roms/update.py"
    );
    files.retain(|name, _| name.ends_with(".sfc"));
    if let Ok(root) = std::env::var("TEXEL_SNES_TESTS") {
        unpacked(Path::new(&root), Path::new(&root), &mut files);
    }
    let only = std::env::var("TEXEL_SNES_ONLY").unwrap_or_default();
    let all: Vec<_> = files
        .iter()
        .filter(|(name, _)| only.split(',').any(|o| name.contains(o)))
        .collect();
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get().min(10)) {
            scope.spawn(|| {
                while let Some((name, (rom, expected))) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(why) = run(name, rom, expected.as_ref()) {
                        failed.lock().unwrap().push(((*name).clone(), why));
                    }
                }
            });
        }
    });
    let mut failed = failed.into_inner().unwrap();
    failed.sort();
    println!("{} of {} pass", all.len() - failed.len(), all.len());
    let known: Vec<&str> = FAILING
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    let mut wrong = 0;
    for (name, why) in &failed {
        let new = !known.contains(&name.as_str());
        wrong += usize::from(new);
        println!("{} {name}: {why}", if new { "FAILS" } else { "fails (known)" });
    }
    for (name, _) in &all {
        if known.contains(&name.as_str()) && !failed.iter().any(|f| f.0 == **name) {
            wrong += 1;
            println!("PASSES now, still in failing.txt: {name}");
        }
    }
    assert_eq!(wrong, 0, "results other than failing.txt's");
}
