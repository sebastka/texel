//! Small copies of pictures, for lists: libretro-thumbnails' are some 250 KB
//! each, shown an inch high, hundreds at a time.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::sync::Semaphore;

/// What a small copy covers, at least: a list's picture on a screen of two
/// dots a pixel.
const COVERS: (usize, usize) = (120, 128);
/// Larger pictures are not read.
const LARGEST: usize = 64 << 20;
/// How many are made at once: a list asks for a screenful.
static AT_ONCE: Semaphore = Semaphore::const_new(4);

/// The small copy of a PNG in the cache, made the first time, next to it;
/// and its type. The picture itself when one cannot be made.
pub async fn small(picture: PathBuf) -> (PathBuf, &'static str) {
    let picture: Arc<Path> = picture.into();
    let Ok(_turn) = AT_ONCE.acquire().await else {
        return (picture.to_path_buf(), "image/png");
    };
    let from = picture.clone();
    let made = tokio::task::spawn_blocking(move || copy(&from)).await;
    match made {
        Ok(Ok(found)) => found,
        Ok(Err(e)) => {
            tracing::debug!(picture = %picture.display(), error = %e, "no small copy");
            (picture.to_path_buf(), "image/png")
        }
        Err(_) => (picture.to_path_buf(), "image/png"),
    }
}

fn copy(picture: &Path) -> anyhow::Result<(PathBuf, &'static str)> {
    let changed = std::fs::metadata(picture)?.modified()?;
    let kinds = [("small.jpg", "image/jpeg"), ("small.png", "image/png")];
    for (ending, kind) in kinds {
        let path = picture.with_extension(ending);
        if std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .is_ok_and(|made| made >= changed)
        {
            return Ok((path, kind));
        }
    }
    let (width, height, pixels) = shrink(&std::fs::read(picture)?)?;
    // (JPEG has no transparency, which few covers have.)
    let clear = pixels.iter().any(|p| p[3] < 250);
    let mut bytes = Vec::new();
    if clear {
        let mut encoder = png::Encoder::new(&mut bytes, width.into(), height.into());
        encoder.set_color(png::ColorType::Rgba);
        encoder.write_header()?.write_image_data(pixels.as_flattened())?;
    } else {
        jpeg_encoder::Encoder::new(&mut bytes, 82).encode(
            pixels.as_flattened(),
            width,
            height,
            jpeg_encoder::ColorType::Rgba,
        )?;
    }
    let (ending, kind) = kinds[usize::from(clear)];
    let path = picture.with_extension(ending);
    // Whole or not at all, and two at a time each write their own.
    let draft = picture.with_extension(format!("{ending}.{:?}", std::thread::current().id()));
    std::fs::write(&draft, bytes)?;
    std::fs::rename(&draft, &path)?;
    Ok((path, kind))
}

/// A PNG, smaller: each pixel the mean of those it stands for.
fn shrink(data: &[u8]) -> anyhow::Result<(u16, u16, Vec<[u8; 4]>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
    decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = decoder.read_info()?;
    let size = reader
        .output_buffer_size()
        .filter(|&s| s <= LARGEST)
        .ok_or_else(|| anyhow::anyhow!("too large"))?;
    let mut buffer = vec![0; size];
    let info = reader.next_frame(&mut buffer)?;
    let (from_w, from_h) = (info.width as usize, info.height as usize);
    let each = info.color_type.samples();
    anyhow::ensure!(matches!(each, 2 | 4) && from_w > 0 && from_h > 0, "of another kind");
    // (Gray with transparency, or colours with it.)
    let pixel = |x: usize, y: usize| -> [u32; 4] {
        let p = &buffer[y * info.line_size + x * each..][..each];
        let p = if each == 2 {
            [p[0], p[0], p[0], p[1]]
        } else {
            [p[0], p[1], p[2], p[3]]
        };
        p.map(u32::from)
    };
    // As much smaller as still covers COVERS both ways; never larger.
    let scale = (COVERS.0 as f64 / from_w as f64)
        .max(COVERS.1 as f64 / from_h as f64)
        .min(1.0);
    let to = |from: usize| ((from as f64 * scale).round() as usize).max(1);
    let (w, h) = (to(from_w), to(from_h));
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        let rows = y * from_h / h..((y + 1) * from_h / h).max(y * from_h / h + 1);
        for x in 0..w {
            let columns = x * from_w / w..((x + 1) * from_w / w).max(x * from_w / w + 1);
            let (mut sum, mut alpha, mut n) = ([0; 3], 0, 0);
            for p in rows.clone().flat_map(|y| columns.clone().map(move |x| (x, y))) {
                let [r, g, b, a] = pixel(p.0, p.1);
                sum = [sum[0] + r * a, sum[1] + g * a, sum[2] + b * a];
                alpha += a;
                n += 1;
            }
            let [r, g, b] = sum.map(|c| (c + alpha / 2).checked_div(alpha).unwrap_or(0) as u8);
            out.push([r, g, b, ((alpha + n / 2) / n) as u8]);
        }
    }
    Ok((u16::try_from(w)?, u16::try_from(h)?, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32, color: png::ColorType, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, width, height);
        e.set_color(color);
        e.write_header().unwrap().write_image_data(data).unwrap();
        out
    }

    #[test]
    fn shrinks() {
        // Columns of black and white: grey, four times smaller.
        let data: Vec<u8> = (0..512 * 480)
            .flat_map(|i| [if i % 2 == 0 { 0 } else { 255 }; 3])
            .collect();
        let (w, h, pixels) = shrink(&png(480, 512, png::ColorType::Rgb, &data)).unwrap();
        assert_eq!((w, h), (120, 128));
        assert!(
            pixels
                .iter()
                .all(|p| *p == [127, 127, 127, 255] || *p == [128, 128, 128, 255])
        );
        // A wide one keeps its height; a small one stays as it is.
        let (w, h, _) = shrink(&png(512, 256, png::ColorType::Grayscale, &[9; 512 * 256])).unwrap();
        assert_eq!((w, h), (256, 128));
        let (w, h, p) = shrink(&png(2, 1, png::ColorType::Rgba, &[1, 2, 3, 4, 5, 6, 7, 255])).unwrap();
        assert_eq!((w, h, p), (2, 1, vec![[1, 2, 3, 4], [5, 6, 7, 255]]));
        assert!(shrink(b"not a picture").is_err());
    }

    #[test]
    fn keeps_copies() {
        let dir = std::env::temp_dir().join(format!("texel-small-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let picture = dir.join("a.png");
        std::fs::write(&picture, png(300, 300, png::ColorType::Rgb, &[200; 300 * 300 * 3])).unwrap();
        let (path, kind) = copy(&picture).unwrap();
        assert_eq!((path.clone(), kind), (dir.join("a.small.jpg"), "image/jpeg"));
        assert!(std::fs::read(&path).unwrap().starts_with(b"\xFF\xD8"));
        // Kept: not made again.
        std::fs::write(&path, b"kept").unwrap();
        assert_eq!(copy(&picture).unwrap().0, path);
        assert_eq!(std::fs::read(&path).unwrap(), b"kept");
        // See-through: PNG.
        let clear = dir.join("b.png");
        std::fs::write(&clear, png(1, 1, png::ColorType::Rgba, &[1, 2, 3, 0])).unwrap();
        assert_eq!(copy(&clear).unwrap(), (dir.join("b.small.png"), "image/png"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
