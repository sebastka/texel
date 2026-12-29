//! The picture of a PS2 save: a 3D model in the save's directory, which its
//! `icon.sys` names and lights, as the console's browser shows it. Drawn
//! here in software, as a still: as its animation starts, from the front,
//! on the background `icon.sys` gives. The page then turns and animates it,
//! from the model made ready for it (`model`). Icons come from cards, so
//! from anywhere: nothing in them is trusted.

use std::io::Write;

use base64::Engine;

/// The picture's side, in pixels, and the samples across each.
const SIDE: usize = 96;
const SAMPLES: usize = 2;
const DRAWN: usize = SIDE * SAMPLES;
/// The texture's side.
const TEXTURE: usize = 128;
/// Bounds on what is drawn: far past real icons (a few thousand vertices,
/// each pixel covered a few times).
const MAX_VERTICES: usize = 30_000;
const MAX_SHAPES: usize = 64;
/// Key frames of an animation, in all.
const MAX_KEYS: usize = 4096;
/// Places read to frame a model.
const MAX_FRAMING: usize = 2_000_000;
const MAX_WORK: usize = 200 * DRAWN * DRAWN;

/// Where `icon.sys` has things.
const BACKGROUND: usize = 0x0c;
const LIGHTS: usize = 0x50;
const NAME: usize = 0x104;
const ICON_SYS: usize = 0x144;

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn i16_at(b: &[u8], at: usize) -> Option<i16> {
    Some(i16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

/// Coordinates are fixed-point, 12 fractional bits.
fn fixed(b: &[u8], at: usize) -> Option<f32> {
    Some(f32::from(i16_at(b, at)?) / 4096.0)
}

fn floats(b: &[u8], at: usize) -> Option<[f32; 3]> {
    let f = |k: usize| u32_at(b, at + 4 * k).map(f32::from_bits).filter(|f| f.is_finite());
    Some([f(0)?, f(1)?, f(2)?])
}

/// The icon file `icon.sys` names (as the browser lists the save; there are
/// others for copying and deleting it).
pub fn file_name(icon_sys: &[u8]) -> Option<String> {
    let raw = icon_sys.get(NAME..ICON_SYS).filter(|_| icon_sys.starts_with(b"PS2D"))?;
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    Some(String::from_utf8_lossy(&raw[..end]).into_owned())
}

struct Vertex {
    /// Where it is as the animation starts.
    at: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    colour: [f32; 3],
}

struct Model {
    vertices: Vec<Vertex>,
    /// 15-bit pixels; none: vertex colours alone.
    texture: Option<Vec<u16>>,
    /// Each vertex's place in each shape, shape by shape.
    places: Vec<[i16; 3]>,
    animation: Animation,
}

/// How an icon moves: a blend of its shapes, each weighing what its keys
/// say (a time, a weight; between two, in proportion).
struct Animation {
    /// In its own frames, `speed` of which pass per frame of the console.
    length: f32,
    speed: f32,
    /// Each shape's.
    keys: Vec<Vec<[f32; 2]>>,
}

impl Animation {
    /// The shapes' weights at `time`.
    fn weights(&self, time: f32) -> Vec<f32> {
        self.keys
            .iter()
            .map(|keys| {
                let next = keys.iter().position(|k| k[0] > time).unwrap_or(keys.len());
                match (next.checked_sub(1).map(|n| keys[n]), keys.get(next)) {
                    (Some(a), Some(b)) => a[1] + (b[1] - a[1]) * (time - a[0]) / (b[0] - a[0]),
                    (Some(a), None) => a[1],
                    (None, Some(b)) => b[1],
                    (None, None) => 0.0,
                }
            })
            .collect()
    }
}

/// An icon file: a header, the vertices (three a triangle), each with its
/// place in every shape; how the shapes animate; the texture.
fn parse(b: &[u8]) -> Option<Model> {
    if u32_at(b, 0)? != 0x0001_0000 {
        return None;
    }
    let shapes = u32_at(b, 4)? as usize;
    let kind = u32_at(b, 8)?;
    let count = u32_at(b, 16)? as usize;
    if !(1..=MAX_SHAPES).contains(&shapes) || !(3..=MAX_VERTICES).contains(&count) {
        return None;
    }
    let size = 8 * shapes + 16;
    let end = 20 + count * size;
    b.get(..end)?;
    let (animation, after) = animation(b, end, shapes)?;
    let count = count - count % 3;
    let places: Vec<[i16; 3]> = (0..shapes)
        .flat_map(|shape| (0..count).map(move |n| 20 + n * size + 8 * shape))
        .map(|at| Some([i16_at(b, at)?, i16_at(b, at + 2)?, i16_at(b, at + 4)?]))
        .collect::<Option<_>>()?;
    let weights = animation.weights(0.0);
    let vertices = (0..count)
        .map(|n| {
            let rest = 20 + n * size + 8 * shapes;
            let mut at = [0.0; 3];
            for (shape, weight) in weights.iter().enumerate() {
                for (sum, c) in at.iter_mut().zip(places[shape * count + n]) {
                    *sum += weight * f32::from(c) / 4096.0;
                }
            }
            Some(Vertex {
                at,
                normal: [fixed(b, rest)?, fixed(b, rest + 2)?, fixed(b, rest + 4)?],
                uv: [fixed(b, rest + 8)?, fixed(b, rest + 10)?],
                // 0x80 is full brightness, as everywhere on the GS.
                colour: [0, 1, 2].map(|k| f32::from(b[rest + 12 + k]) / 128.0),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let texture = if kind & 4 != 0 {
        Some(texture(b, after, kind)?)
    } else {
        None
    };
    Some(Model {
        vertices,
        texture,
        places,
        animation,
    })
}

/// The animation at `at`, and where it ends.
fn animation(b: &[u8], mut at: usize, shapes: usize) -> Option<(Animation, usize)> {
    let length = (u32_at(b, at + 4)?.min(1 << 20) as f32).max(1.0);
    let speed = f32::from_bits(u32_at(b, at + 8)?);
    let moving = u32_at(b, at + 16)?;
    at += 20;
    let mut keys = vec![Vec::new(); shapes];
    let mut total = 0;
    for _ in 0..moving {
        let (shape, n) = (u32_at(b, at)? as usize, u32_at(b, at + 4)? as usize);
        at += 8;
        total += n.max(1);
        if total > MAX_KEYS {
            return None;
        }
        let mut of: Vec<[f32; 2]> = Vec::with_capacity(n);
        for _ in 0..n {
            let key = [f32::from_bits(u32_at(b, at)?), f32::from_bits(u32_at(b, at + 4)?)];
            at += 8;
            // In order, and numbers.
            if key.iter().all(|k| k.is_finite()) && of.last().is_none_or(|last| last[0] < key[0]) {
                of.push(key);
            }
        }
        // Burnout 3's names a shape it does not have.
        if let Some(keys) = keys.get_mut(shape) {
            *keys = of;
        }
    }
    if keys.iter().all(Vec::is_empty) {
        keys[0] = vec![[0.0, 1.0]];
    }
    let speed = if speed.is_finite() {
        speed.clamp(0.0, 100.0)
    } else {
        1.0
    };
    Some((Animation { length, speed, keys }, at))
}

/// The texture at `at`: 128×128 pixels of 16 bits, or their size and runs
/// of them.
fn texture(b: &[u8], mut at: usize, kind: u32) -> Option<Vec<u16>> {
    let word = |at: usize| Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?));
    let wanted = TEXTURE * TEXTURE;
    let mut pixels: Vec<u16> = Vec::with_capacity(wanted);
    if kind & 8 == 0 {
        for k in 0..wanted {
            pixels.push(word(at + 2 * k)?);
        }
    } else {
        at += 4;
        while pixels.len() < wanted {
            let code = word(at)?;
            at += 2;
            if code >= 0xff00 {
                // As they are.
                for _ in 0..0x1_0000 - u32::from(code) {
                    pixels.push(word(at)?);
                    at += 2;
                }
            } else {
                let pixel = word(at)?;
                at += 2;
                pixels.extend(std::iter::repeat_n(pixel, usize::from(code)));
            }
        }
        pixels.truncate(wanted);
    }
    Some(pixels)
}

/// The texture at `uv` (repeating), between its four nearest pixels.
fn sample(texture: &[u16], uv: [f32; 2]) -> [f32; 3] {
    let [x, y] = uv.map(|c| c * TEXTURE as f32 - 0.5);
    let (fx, fy) = (x - x.floor(), y - y.floor());
    let pixel = |dx: i32, dy: i32| {
        let wrap = |c: f32, d: i32| (c.floor() as i32 + d).rem_euclid(TEXTURE as i32) as usize;
        let p = texture[wrap(y, dy) * TEXTURE + wrap(x, dx)];
        [0, 5, 10].map(|shift| f32::from(p >> shift & 0x1f) / 31.0)
    };
    let (a, b, c, d) = (pixel(0, 0), pixel(1, 0), pixel(0, 1), pixel(1, 1));
    std::array::from_fn(|k| (a[k] * (1.0 - fx) + b[k] * fx) * (1.0 - fy) + (c[k] * (1.0 - fx) + d[k] * fx) * fy)
}

/// The lights of `icon.sys`: three directional ones, and the ambient.
struct Lights {
    from: [[f32; 3]; 3],
    colour: [[f32; 3]; 3],
    ambient: [f32; 3],
}

impl Lights {
    fn new(icon_sys: &[u8]) -> Option<Self> {
        let three = |at: usize| {
            Some([
                floats(icon_sys, at)?,
                floats(icon_sys, at + 16)?,
                floats(icon_sys, at + 32)?,
            ])
        };
        Some(Self {
            from: three(LIGHTS)?,
            colour: three(LIGHTS + 48)?,
            ambient: floats(icon_sys, LIGHTS + 96)?,
        })
    }

    fn on(&self, normal: [f32; 3]) -> [f32; 3] {
        let mut sum = self.ambient;
        for (from, colour) in self.from.iter().zip(&self.colour) {
            let facing = (0..3).map(|k| from[k] * normal[k]).sum::<f32>().max(0.0);
            for k in 0..3 {
                sum[k] += facing * colour[k];
            }
        }
        sum
    }
}

/// The background's colour at (`x`, `y`), 0 to 1: `icon.sys` has one per
/// corner (top left, top right, bottom left, bottom right).
fn background(icon_sys: &[u8], x: f32, y: f32) -> Option<[f32; 3]> {
    let corner = |n: usize| -> Option<[f32; 3]> {
        let c = |k: usize| u32_at(icon_sys, BACKGROUND + 4 + 16 * n + 4 * k).map(|v| v.min(255) as f32 / 255.0);
        Some([c(0)?, c(1)?, c(2)?])
    };
    let (a, b, c, d) = (corner(0)?, corner(1)?, corner(2)?, corner(3)?);
    Some(std::array::from_fn(|k| {
        (a[k] * (1.0 - x) + b[k] * x) * (1.0 - y) + (c[k] * (1.0 - x) + d[k] * x) * y
    }))
}

/// The save's picture, a PNG in base64; none when it has no icon the
/// console would show.
pub fn picture(icon_sys: &[u8], icon: &[u8]) -> Option<String> {
    let rgb = draw(icon_sys, &parse(icon)?)?;
    Some(base64::engine::general_purpose::STANDARD.encode(png(&rgb)?))
}

fn draw(icon_sys: &[u8], model: &Model) -> Option<Vec<u8>> {
    let lights = Lights::new(icon_sys)?;
    // Models have Y down, and face -Z.
    let (centre, half) = framing(model);
    let middle = DRAWN as f32 / 2.0;
    let screen = |v: &Vertex| {
        [
            middle * (1.0 + v.at[0] / half),
            middle * (1.0 + (v.at[1] - centre) / half),
            v.at[2],
        ]
    };

    let mut colours = Vec::with_capacity(DRAWN * DRAWN);
    for y in 0..DRAWN {
        for x in 0..DRAWN {
            let at = |c: usize| c as f32 / (DRAWN - 1) as f32;
            colours.push(background(icon_sys, at(x), at(y))?);
        }
    }
    let mut depth = vec![f32::MAX; DRAWN * DRAWN];
    let mut work = 0;
    for t in model.vertices.as_chunks::<3>().0 {
        let [a, b, c] = [&t[0], &t[1], &t[2]].map(screen);
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if area.abs() < 1e-6 {
            continue;
        }
        let lit = [&t[0], &t[1], &t[2]].map(|v| {
            let light = lights.on(v.normal);
            std::array::from_fn::<f32, 3, _>(|k| v.colour[k] * light[k])
        });
        let range = |k: usize| {
            let lo = a[k].min(b[k]).min(c[k]).max(0.0) as usize;
            let hi = a[k].max(b[k]).max(c[k]).max(0.0) as usize;
            lo..(hi + 1).min(DRAWN)
        };
        work += range(0).len() * range(1).len();
        if work > MAX_WORK {
            return None;
        }
        for y in range(1) {
            for x in range(0) {
                let p = [x as f32 + 0.5, y as f32 + 0.5];
                // How much of each corner.
                let edge =
                    |m: [f32; 3], n: [f32; 3]| ((n[0] - m[0]) * (p[1] - m[1]) - (n[1] - m[1]) * (p[0] - m[0])) / area;
                let w = [edge(b, c), edge(c, a), edge(a, b)];
                if w.iter().any(|&w| w < 0.0) {
                    continue;
                }
                let mix = |v: [f32; 3]| w[0] * v[0] + w[1] * v[1] + w[2] * v[2];
                let z = mix([a[2], b[2], c[2]]);
                let at = y * DRAWN + x;
                if z >= depth[at] {
                    continue;
                }
                depth[at] = z;
                let texel = model.texture.as_ref().map_or([1.0; 3], |texture| {
                    sample(texture, [0, 1].map(|k| mix([t[0].uv[k], t[1].uv[k], t[2].uv[k]])))
                });
                colours[at] =
                    std::array::from_fn(|k| (texel[k] * mix([lit[0][k], lit[1][k], lit[2][k]])).clamp(0.0, 1.0));
            }
        }
    }
    let mut rgb = Vec::with_capacity(SIDE * SIDE * 3);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let mut sum = [0.0; 3];
            for s in 0..SAMPLES * SAMPLES {
                let at = (y * SAMPLES + s / SAMPLES) * DRAWN + x * SAMPLES + s % SAMPLES;
                for (sum, c) in sum.iter_mut().zip(colours[at]) {
                    *sum += c;
                }
            }
            rgb.extend(sum.map(|c| (c / (SAMPLES * SAMPLES) as f32 * 255.0 + 0.5) as u8));
        }
    }
    Some(rgb)
}

/// What the picture shows of a model: around its axis (it turns on it), the
/// height at the middle, and how far from there it reaches each way. All of
/// it, turned any way, as its animation has it at each of its keys (weights
/// can add up to more than one shape), with a margin.
fn framing(model: &Model) -> (f32, f32) {
    let count = model.vertices.len();
    let mut times: Vec<f32> = model.animation.keys.iter().flatten().map(|k| k[0]).collect();
    times.retain(|t| (0.0..=model.animation.length).contains(t));
    times.push(0.0);
    times.sort_by(f32::total_cmp);
    times.dedup();
    let most = (MAX_FRAMING / model.places.len().max(1)).max(1);
    let (mut top, mut bottom, mut radius) = (f32::MAX, f32::MIN, 0f32);
    let mut at = vec![[0f32; 3]; count];
    for time in times.iter().step_by(times.len().div_ceil(most)) {
        at.fill([0.0; 3]);
        let weights = model.animation.weights(*time);
        for (shape, weight) in weights.iter().enumerate().filter(|(_, w)| **w != 0.0) {
            for (sum, place) in at.iter_mut().zip(&model.places[shape * count..]) {
                for (sum, c) in sum.iter_mut().zip(place) {
                    *sum += weight * f32::from(*c) / 4096.0;
                }
            }
        }
        for [x, y, z] in &at {
            top = top.min(*y);
            bottom = bottom.max(*y);
            radius = radius.max(x.hypot(*z));
        }
    }
    let half = radius.max((bottom - top) / 2.0).max(0.01);
    ((top + bottom) / 2.0, half / 0.9)
}

/// The model, for the page to turn and animate (`save-icon.ts` reads it):
/// little-endian, every part starting at a multiple of 4.
pub fn model(icon_sys: &[u8], icon: &[u8]) -> Option<Vec<u8>> {
    let model = parse(icon)?;
    let lights = Lights::new(icon_sys)?;
    let mut out = Vec::new();
    let a = &model.animation;
    let counts = [model.vertices.len(), a.keys.len(), usize::from(model.texture.is_some())];
    for n in counts.into_iter().chain(a.keys.iter().map(Vec::len)) {
        out.extend((n as u32).to_le_bytes());
    }
    let (centre, half) = framing(&model);
    let mut floats = vec![a.length, a.speed, centre, half];
    for (x, y) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
        floats.extend(background(icon_sys, x, y)?);
    }
    floats.extend(lights.from.as_flattened());
    floats.extend(lights.colour.as_flattened());
    floats.extend(lights.ambient);
    floats.extend(a.keys.iter().flatten().flatten());
    // What every shape shares, then the places in each.
    floats.extend(model.vertices.iter().flat_map(|v| {
        let [a, b, c] = v.normal;
        let [d, e] = v.uv;
        let [f, g, h] = v.colour;
        [a, b, c, d, e, f, g, h]
    }));
    out.extend(floats.iter().flat_map(|f| f.to_le_bytes()));
    out.extend(model.places.as_flattened().iter().flat_map(|c| c.to_le_bytes()));
    out.resize(out.len().next_multiple_of(4), 0);
    out.extend(model.texture.iter().flatten().flat_map(|p| p.to_le_bytes()));
    Some(out)
}

/// A PNG of `SIDE` × `SIDE` RGB pixels.
fn png(rgb: &[u8]) -> Option<Vec<u8>> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(data);
        out.extend(kind);
        out.extend(data);
        out.extend(crc.sum().to_be_bytes());
    };
    let side = (SIDE as u32).to_be_bytes();
    let header: Vec<u8> = [&side[..], &side, &[8, 2, 0, 0, 0]].concat();
    chunk(b"IHDR", &header);
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    // Each row as its difference from the one above, which packs better.
    let row = 3 * SIDE;
    for (y, line) in rgb.chunks(row).enumerate() {
        z.write_all(&[2]).ok()?;
        let line: Vec<u8> = (0..row)
            .map(|x| line[x].wrapping_sub(if y > 0 { rgb[(y - 1) * row + x] } else { 0 }))
            .collect();
        z.write_all(&line).ok()?;
    }
    chunk(b"IDAT", &z.finish().ok()?);
    chunk(b"IEND", &[]);
    Some(out)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// An `icon.sys` naming "save.ico", with a blue background and white
    /// ambient light.
    pub fn icon_sys() -> Vec<u8> {
        let mut b = vec![0u8; 964];
        b[..4].copy_from_slice(b"PS2D");
        for corner in 0..4 {
            b[BACKGROUND + 4 + 16 * corner + 8] = 255;
        }
        for k in 0..3 {
            b[LIGHTS + 96 + 4 * k..][..4].copy_from_slice(&1f32.to_le_bytes());
        }
        b[NAME..NAME + 8].copy_from_slice(b"save.ico");
        b
    }

    /// A square of two triangles, its texture red above green, in runs.
    pub fn icon() -> Vec<u8> {
        let mut b = Vec::new();
        for v in [0x0001_0000u32, 1, 0x0f, 0x3f80_0000, 6] {
            b.extend(v.to_le_bytes());
        }
        for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 0), (1, 1), (0, 1)] {
            let fixed = |v: i16| (v * 4096).to_le_bytes();
            for v in [x, y - 1, 0, 0, 0, 0, -1, 0, x, y] {
                b.extend(fixed(v));
            }
            b.extend([0x80; 4]);
        }
        // An animation of one frame, with one key.
        for v in [1u32, 1, 0x3f80_0000, 0, 1, 0, 1, 0, 0x3f80_0000] {
            b.extend(v.to_le_bytes());
        }
        let mut runs = Vec::new();
        for colour in [0x001fu16, 0x03e0] {
            // Half the texture: one as it is, the others a run.
            for v in [0xffffu16, colour, 0x1fff, colour] {
                runs.extend(v.to_le_bytes());
            }
        }
        b.extend((runs.len() as u32).to_le_bytes());
        b.extend(runs);
        b
    }

    fn pixel(rgb: &[u8], x: usize, y: usize) -> [u8; 3] {
        rgb[(y * SIDE + x) * 3..][..3].try_into().unwrap()
    }

    #[test]
    fn draws_a_textured_square_on_its_background() {
        let rgb = draw(&icon_sys(), &parse(&icon()).unwrap()).unwrap();
        assert_eq!(pixel(&rgb, 0, 0), [0, 0, 255]);
        // From its axis (its left edge) on.
        assert_eq!(pixel(&rgb, SIDE / 4, SIDE / 2), [0, 0, 255]);
        assert_eq!(pixel(&rgb, 3 * SIDE / 4, 3 * SIDE / 8), [255, 0, 0]);
        assert_eq!(pixel(&rgb, 3 * SIDE / 4, 5 * SIDE / 8), [0, 255, 0]);
        assert_eq!(file_name(&icon_sys()).as_deref(), Some("save.ico"));
        assert!(picture(&icon_sys(), &icon()).is_some());
    }

    /// Two shapes' weights, between keys, past the last and before the first.
    #[test]
    fn shapes_blend_between_their_keys() {
        let a = Animation {
            length: 13.0,
            speed: 0.5,
            keys: vec![vec![[0.0, 1.0], [4.0, 0.0]], vec![[2.0, 0.0], [4.0, 1.0]], vec![]],
        };
        assert_eq!(a.weights(0.0), [1.0, 0.0, 0.0]);
        assert_eq!(a.weights(3.0), [0.25, 0.5, 0.0]);
        assert_eq!(a.weights(12.0), [0.0, 1.0, 0.0]);
    }

    #[test]
    fn a_model_for_the_page() {
        let m = model(&icon_sys(), &icon()).unwrap();
        // 6 vertices, 1 shape (1 key), a texture.
        assert_eq!(m[..16], [6, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0]);
        let floats = 4 + 12 + 9 + 9 + 3 + 2 + 6 * 8;
        assert_eq!(m.len(), 16 + 4 * floats + 6 * 6 + 2 * TEXTURE * TEXTURE);
    }

    /// Cut anywhere, or with any byte of its header, animation or texture
    /// wrong, an icon is refused or drawn, never more.
    #[test]
    fn a_damaged_icon_does_no_harm() {
        let whole = icon();
        for n in 0..whole.len() {
            assert!(parse(&whole[..n]).is_none());
            for wrong in [0x00, 0x7f, 0xff] {
                let mut b = whole.clone();
                b[n] = wrong;
                let _ = model(&icon_sys(), &b);
                if n % 16 == 0 {
                    let _ = picture(&icon_sys(), &b);
                }
            }
        }
        assert!(picture(&icon_sys()[..LIGHTS], &whole).is_none());
    }
}
