//! Disc images inside zip files, read without unpacking them.
//!
//! A stored (uncompressed) entry is read where it lies. A deflated one is
//! a single stream that can only be decompressed from its start, so it is
//! indexed once (zlib's zran method, `SeekIndex`): every `SPAN` bytes of
//! output, at the end of a deflate block, the index records where the
//! compressed data is (to the bit) and the 32 KiB of output before it,
//! which later blocks may refer back to. A read starts at the closest point
//! before it: a fresh decompressor primed with the bits left in that byte
//! and given the 32 KiB as its dictionary. Without an index, reads start
//! from the stream's start (a few reads near a disc's start, to identify
//! it). Where the index is kept is the caller's business: the server's
//! cache directory, a browser's storage.
//!
//! Resuming in the middle of a stream takes zlib's `inflatePrime` and
//! `Z_BLOCK`, which only its C interface has: `libz-rs-sys` (the same Rust
//! implementation as `flate2`'s, with zlib's API), hence the unsafe calls,
//! each on a stream this module owns.

#![allow(unsafe_code)]

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::Arc;

use anyhow::{Context, bail, ensure};
use libz_rs_sys as z;
use serde::{Deserialize, Serialize};

/// Output between two resume points.
const SPAN: u64 = 4 << 20;
/// What deflate may refer back to.
const WINDOW: usize = 32 * 1024;
/// Compressed input read at a time.
const CHUNK: usize = 64 * 1024;
const MAGIC: &[u8; 8] = b"TXZIDX01";

/// A disc image inside a zip.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZipEntry {
    /// Its place among the zip's entries.
    pub position: usize,
    /// Where its data starts in the zip, and its compressed length.
    pub data_start: u64,
    pub compressed: u64,
    /// Its length, decompressed.
    pub size: u64,
    /// Deflated (it needs a seek index to be read anywhere), else stored.
    pub deflated: bool,
    /// Its CRC (checked when the index is built).
    pub crc: u32,
}

/// What a zip holds: its disc images (name, entry; without any, its
/// PlayStation programs), its CUE sheets (name, text), its SBI files (name, the entry's full name), and the images it
/// compresses in a way not read here (name, the method). Names are without
/// the directories inside the zip.
#[derive(Default)]
pub struct Listing {
    pub images: Vec<(String, ZipEntry)>,
    /// Images in the GameCube's formats.
    pub others: Vec<(String, ZipEntry)>,
    pub cues: Vec<(String, String)>,
    pub sbis: Vec<(String, String)>,
    pub unsupported: Vec<(String, String)>,
}

/// Lists a zip's images, CUE sheets and SBI files.
pub fn list<R: Read + Seek>(source: R) -> anyhow::Result<Listing> {
    let mut archive = ::zip::ZipArchive::new(source).context("reading the zip")?;
    let mut listing = Listing::default();
    let mut programs = Vec::new();
    for i in 0..archive.len() {
        let (full, name, method, data_start, compressed, size, crc) = {
            let f = archive.by_index_raw(i)?;
            if f.is_dir() {
                continue;
            }
            let full = f.name()?.into_owned();
            let name = full.rsplit('/').next().unwrap_or(&full).to_owned();
            let start = f.data_start().context("an entry without its data's offset")?;
            (
                full.clone(),
                name,
                f.compression(),
                start,
                f.compressed_size(),
                f.size(),
                f.crc32(),
            )
        };
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "cue" => {
                ensure!(size < 1 << 20, "{name}: a CUE sheet of {size} bytes");
                let mut text = String::new();
                archive.by_index(i)?.read_to_string(&mut text)?;
                listing.cues.push((name, text));
            }
            "sbi" => listing.sbis.push((name, full)),
            "iso" | "bin" | "img" | "exe" | "gcm" | "rvz" | "wia" => {
                let deflated = match method {
                    ::zip::CompressionMethod::Stored => false,
                    ::zip::CompressionMethod::Deflated => true,
                    other => {
                        // (What kind of program cannot be told.)
                        if ext != "exe" {
                            listing.unsupported.push((name, format!("{other:?}")));
                        }
                        continue;
                    }
                };
                if ext == "exe" {
                    // The PlayStation's only, not a tool for Windows.
                    let mut start = Vec::new();
                    archive.by_index(i)?.take(8).read_to_end(&mut start)?;
                    if start != b"PS-X EXE" {
                        continue;
                    }
                }
                let entry = ZipEntry {
                    position: i,
                    data_start,
                    compressed,
                    size,
                    deflated,
                    crc,
                };
                match ext.as_str() {
                    "exe" => programs.push((name, entry)),
                    "gcm" | "rvz" | "wia" => listing.others.push((name, entry)),
                    _ => listing.images.push((name, entry)),
                }
            }
            _ => {}
        }
    }
    // Next to a disc, a program is a part of it.
    if listing.images.is_empty() {
        listing.images = programs;
    }
    Ok(listing)
}

/// Every file of a zip that can be read here, with its full name.
pub fn entries<R: Read + Seek>(source: R) -> anyhow::Result<Vec<(String, ZipEntry)>> {
    let mut archive = ::zip::ZipArchive::new(source).context("reading the zip")?;
    let mut out = Vec::new();
    for position in 0..archive.len() {
        let f = archive.by_index_raw(position)?;
        let deflated = match f.compression() {
            ::zip::CompressionMethod::Stored => false,
            ::zip::CompressionMethod::Deflated => true,
            _ => continue,
        };
        if f.is_dir() {
            continue;
        }
        let entry = ZipEntry {
            position,
            data_start: f.data_start().context("an entry without its data's offset")?,
            compressed: f.compressed_size(),
            size: f.size(),
            deflated,
            crc: f.crc32(),
        };
        out.push((f.name()?.into_owned(), entry));
    }
    Ok(out)
}

/// A small entry of a zip (an SBI file), decompressed.
pub fn read_entry<R: Read + Seek>(source: R, full_name: &str) -> anyhow::Result<Vec<u8>> {
    let mut archive = ::zip::ZipArchive::new(source).context("reading the zip")?;
    let mut f = archive.by_name(full_name)?;
    ensure!(f.size() < 16 << 20, "{full_name}: {} bytes", f.size());
    let mut out = Vec::with_capacity(f.size() as usize);
    f.read_to_end(&mut out)?;
    Ok(out)
}

// --- zlib ---------------------------------------------------------------------

/// A raw deflate decompressor (no zlib header), on its own heap allocation:
/// the stream's state points back to it.
struct Inflater {
    strm: Box<z::z_stream>,
}

impl Inflater {
    fn new() -> anyhow::Result<Self> {
        let mut strm = Box::new(z::z_stream::default());
        let size = i32::try_from(size_of::<z::z_stream>())?;
        // SAFETY: `strm` is a default stream (allocator set by `default`),
        // the version string is the library's own.
        let r = unsafe { z::inflateInit2_(&mut *strm, -15, z::zlibVersion(), size) };
        ensure!(r == z::Z_OK, "inflateInit2 failed ({r})");
        Ok(Self { strm })
    }

    /// Feeds the decompressor the `bits` low bits of `value` first.
    fn prime(&mut self, bits: i32, value: i32) -> anyhow::Result<()> {
        // SAFETY: an initialized stream.
        let r = unsafe { z::inflatePrime(&mut *self.strm, bits, value) };
        ensure!(r == z::Z_OK, "inflatePrime failed ({r})");
        Ok(())
    }

    fn set_dictionary(&mut self, dictionary: &[u8]) -> anyhow::Result<()> {
        let len = u32::try_from(dictionary.len())?;
        // SAFETY: an initialized stream; the dictionary is read only during
        // the call.
        let r = unsafe { z::inflateSetDictionary(&mut *self.strm, dictionary.as_ptr(), len) };
        ensure!(r == z::Z_OK, "inflateSetDictionary failed ({r})");
        Ok(())
    }

    /// Decompresses from `input` into `output`: the bytes consumed and
    /// produced, and zlib's return code.
    fn inflate(&mut self, input: &[u8], output: &mut [u8], flush: i32) -> (usize, usize, i32) {
        let (in_len, out_len) = (input.len().min(u32::MAX as usize), output.len().min(u32::MAX as usize));
        self.strm.next_in = input.as_ptr();
        self.strm.avail_in = in_len as u32;
        self.strm.next_out = output.as_mut_ptr();
        self.strm.avail_out = out_len as u32;
        // SAFETY: an initialized stream, its input and output the slices
        // above, which outlive the call.
        let r = unsafe { z::inflate(&mut *self.strm, flush) };
        let used = in_len - self.strm.avail_in as usize;
        let made = out_len - self.strm.avail_out as usize;
        self.strm.next_in = std::ptr::null();
        self.strm.avail_in = 0;
        self.strm.next_out = std::ptr::null_mut();
        self.strm.avail_out = 0;
        (used, made, r)
    }

    /// After `Z_BLOCK`: 128 at the end of a block (64 more if it is the
    /// last), and the bits of the last byte not used yet.
    fn data_type(&self) -> i32 {
        self.strm.data_type
    }
}

// SAFETY: the stream and the state it points to belong to this value
// alone (nothing else points into them, the input and output pointers are
// cleared after each call), and zlib lets a stream be used from any thread,
// one at a time: `&mut self` (and the callers' locks) see to that.
unsafe impl Send for Inflater {}

impl Drop for Inflater {
    fn drop(&mut self) {
        // SAFETY: an initialized stream, ended once.
        unsafe { z::inflateEnd(&mut *self.strm) };
    }
}

fn crc32(crc: u32, data: &[u8]) -> u32 {
    let mut crc = u64::from(crc);
    for part in data.chunks(1 << 30) {
        // SAFETY: reads `part`, nothing else.
        crc = unsafe { z::crc32(crc as _, part.as_ptr(), part.len() as u32) } as u64;
    }
    crc as u32
}

// --- The index ----------------------------------------------------------------

/// A resume point: output offset, compressed offset (from the entry's
/// data), the bits of the byte before it still to read, and where its
/// window is in the index's bytes.
#[derive(Clone, Copy, Debug)]
struct Point {
    out: u64,
    input: u64,
    bits: u8,
    window_at: u64,
    window_len: u32,
    window_compressed: u32,
}

const START: Point = Point {
    out: 0,
    input: 0,
    bits: 0,
    window_at: 0,
    window_len: 0,
    window_compressed: 0,
};

/// Bytes per point in the index: out, input, bits, window offset, length,
/// compressed length.
const POINT_BYTES: usize = 8 + 8 + 1 + 8 + 4 + 4;

/// A deflated entry's seek index. As bytes (`to_bytes`): MAGIC, the
/// entry's size, the points' count, the points (`POINT_BYTES` each), then
/// their windows, compressed.
pub struct SeekIndex {
    bytes: Vec<u8>,
    points: Vec<Point>,
}

impl SeekIndex {
    /// Decompresses the entry once, recording resume points. Checks the
    /// size and CRC. `progress(done, total)` is called every few MB of
    /// compressed input (a few seconds per GB in all).
    pub fn build<R: Read + Seek>(
        file: &mut R,
        entry: &ZipEntry,
        progress: &mut dyn FnMut(u64, u64),
    ) -> anyhow::Result<Self> {
        ensure!(entry.deflated, "a stored entry needs no index");
        file.seek(SeekFrom::Start(entry.data_start))?;
        let mut inf = Inflater::new()?;
        let mut input = vec![0u8; CHUNK];
        let (mut in_pos, mut in_len, mut left) = (0usize, 0usize, entry.compressed);
        // The output goes round a 32 KiB window, as zran's does.
        let mut window = vec![0u8; WINDOW];
        let mut at = 0usize;
        let (mut total_in, mut total_out, mut last) = (0u64, 0u64, 0u64);
        let mut check = 0u32;
        let mut reported = 0u64;
        // The start: a fresh decompressor (a raw stream's first block gives
        // `Z_BLOCK` no stop before it). Each point's window is compressed
        // as it is recorded: (out, input, bits, the window's length,
        // compressed).
        let mut points: Vec<(u64, u64, u8, u32, Vec<u8>)> = vec![(0, 0, 0, 0, deflate(&[])?)];
        loop {
            if in_pos == in_len && left > 0 {
                let n = (CHUNK as u64).min(left) as usize;
                file.read_exact(&mut input[..n])?;
                (in_pos, in_len) = (0, n);
                left -= n as u64;
                let done = entry.compressed - left;
                if done - reported >= 8 << 20 || left == 0 {
                    progress(done, entry.compressed);
                    reported = done;
                }
            }
            if at == WINDOW {
                at = 0;
            }
            let (used, made, r) = inf.inflate(&input[in_pos..in_len], &mut window[at..], z::Z_BLOCK);
            check = crc32(check, &window[at..at + made]);
            in_pos += used;
            at += made;
            total_in += used as u64;
            total_out += made as u64;
            match r {
                z::Z_STREAM_END => break,
                z::Z_OK => {}
                z::Z_BUF_ERROR if used == 0 && made == 0 && in_pos == in_len && left == 0 => {
                    bail!("the compressed data ends early")
                }
                z::Z_BUF_ERROR => {}
                other => bail!("corrupt deflate data ({other})"),
            }
            let kind = inf.data_type();
            if kind & 128 != 0 && kind & 64 == 0 && total_out - last >= SPAN {
                // The 32 KiB before this point, oldest first.
                let before = if total_out >= WINDOW as u64 {
                    [&window[at..], &window[..at]].concat()
                } else {
                    window[..at].to_vec()
                };
                points.push((
                    total_out,
                    total_in,
                    (kind & 7) as u8,
                    before.len() as u32,
                    deflate(&before)?,
                ));
                last = total_out;
            }
        }
        ensure!(
            total_out == entry.size,
            "{total_out} bytes decompressed, the zip says {}",
            entry.size
        );
        ensure!(check == entry.crc, "CRC {check:08x}, the zip says {:08x}", entry.crc);

        let packed_len: usize = points.iter().map(|p| p.4.len()).sum();
        let mut bytes = Vec::with_capacity(20 + points.len() * POINT_BYTES + packed_len);
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&entry.size.to_le_bytes());
        bytes.extend_from_slice(&u32::try_from(points.len())?.to_le_bytes());
        let mut at = (20 + points.len() * POINT_BYTES) as u64;
        for (out, input, bits, len, packed) in &points {
            bytes.extend_from_slice(&out.to_le_bytes());
            bytes.extend_from_slice(&input.to_le_bytes());
            bytes.push(*bits);
            bytes.extend_from_slice(&at.to_le_bytes());
            bytes.extend_from_slice(&len.to_le_bytes());
            bytes.extend_from_slice(&(packed.len() as u32).to_le_bytes());
            at += packed.len() as u64;
        }
        for (.., packed) in &points {
            bytes.extend_from_slice(packed);
        }
        Self::from_bytes(bytes, entry.size)
    }

    /// An index kept as bytes, for an entry of `size` bytes.
    pub fn from_bytes(bytes: Vec<u8>, size: u64) -> anyhow::Result<Self> {
        ensure!(bytes.len() >= 20 && &bytes[..8] == MAGIC, "not a seek index");
        ensure!(
            u64::from_le_bytes(bytes[8..16].try_into()?) == size,
            "a seek index for another size"
        );
        let count = u32::from_le_bytes(bytes[16..20].try_into()?) as usize;
        let table = bytes
            .get(20..20 + count * POINT_BYTES)
            .context("a truncated seek index")?;
        let points: Vec<Point> = table
            .as_chunks::<POINT_BYTES>()
            .0
            .iter()
            .map(|p| Point {
                out: u64::from_le_bytes(p[0..8].try_into().unwrap_or_default()),
                input: u64::from_le_bytes(p[8..16].try_into().unwrap_or_default()),
                bits: p[16],
                window_at: u64::from_le_bytes(p[17..25].try_into().unwrap_or_default()),
                window_len: u32::from_le_bytes(p[25..29].try_into().unwrap_or_default()),
                window_compressed: u32::from_le_bytes(p[29..33].try_into().unwrap_or_default()),
            })
            .collect();
        ensure!(
            points.first().is_some_and(|p| p.out == 0),
            "a seek index without its start"
        );
        ensure!(
            points
                .iter()
                .all(|p| p.window_at + u64::from(p.window_compressed) <= bytes.len() as u64),
            "a truncated seek index"
        );
        Ok(Self { bytes, points })
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    fn window(&self, p: &Point) -> &[u8] {
        &self.bytes[p.window_at as usize..p.window_at as usize + p.window_compressed as usize]
    }
}

/// A window, compressed for the index.
fn deflate(data: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(data)?;
    Ok(e.finish()?)
}

// --- Reading ------------------------------------------------------------------

/// A decompressor going on through an entry: the next output offset, and
/// the input read ahead.
struct Cursor {
    inf: Inflater,
    out: u64,
    /// The next compressed byte to read, from the entry's data.
    next_in: u64,
    input: Vec<u8>,
    in_pos: usize,
}

struct EntryState {
    index: Option<Arc<SeekIndex>>,
    cursor: Option<Cursor>,
}

/// A zip, open for reading its images: per deflated entry, its index (when
/// given one) and its decompressor.
pub struct ZipReader<R: Read + Seek> {
    file: R,
    entries: HashMap<u64, EntryState>,
}

impl<R: Read + Seek> ZipReader<R> {
    pub fn new(file: R) -> Self {
        Self {
            file,
            entries: HashMap::new(),
        }
    }

    /// The index to read `entry` with, from now on.
    pub fn set_index(&mut self, entry: &ZipEntry, index: Arc<SeekIndex>) {
        self.entries.insert(
            entry.data_start,
            EntryState {
                index: Some(index),
                cursor: None,
            },
        );
    }

    /// Whether `entry` reads with an index (or needs none).
    pub fn indexed(&self, entry: &ZipEntry) -> bool {
        !entry.deflated || self.entries.get(&entry.data_start).is_some_and(|e| e.index.is_some())
    }

    /// The zip's own bytes (to build an index from the same source).
    pub fn source(&mut self) -> &mut R {
        &mut self.file
    }

    pub fn read(&mut self, entry: &ZipEntry, offset: u64, buf: &mut [u8]) -> anyhow::Result<()> {
        ensure!(
            offset + buf.len() as u64 <= entry.size,
            "read past the end of a zipped image"
        );
        if !entry.deflated {
            self.file.seek(SeekFrom::Start(entry.data_start + offset))?;
            self.file.read_exact(buf)?;
            return Ok(());
        }
        let state = self.entries.entry(entry.data_start).or_insert(EntryState {
            index: None,
            cursor: None,
        });
        // The closest point before the read (without an index, the
        // stream's start); the decompressor already under way goes on if it
        // is between that point and the read.
        let point = match &state.index {
            Some(index) => index.points[index.points.partition_point(|p| p.out <= offset) - 1],
            None => START,
        };
        let resume = match &state.cursor {
            Some(c) => c.out > offset || c.out < point.out,
            None => true,
        };
        if resume {
            let window = state.index.as_ref().map(|i| i.window(&point));
            state.cursor = Some(start_at(&mut self.file, window, entry, &point)?);
        }
        let Some(cursor) = state.cursor.as_mut() else {
            bail!("no decompressor");
        };
        // Up to the read, discarded; then into `buf`.
        let mut skip = vec![0u8; (offset - cursor.out).min(1 << 20) as usize];
        while cursor.out < offset {
            let n = (offset - cursor.out).min(skip.len() as u64) as usize;
            inflate_into(&mut self.file, entry, cursor, &mut skip[..n])?;
        }
        inflate_into(&mut self.file, entry, cursor, buf)
    }
}

/// A decompressor at `point`: its byte's remaining bits primed, its window
/// (compressed, from the index) as dictionary.
fn start_at<R: Read + Seek>(
    file: &mut R,
    window: Option<&[u8]>,
    entry: &ZipEntry,
    point: &Point,
) -> anyhow::Result<Cursor> {
    let mut inf = Inflater::new()?;
    let mut next_in = point.input;
    if point.bits > 0 {
        next_in -= 1;
        let mut byte = [0u8];
        file.seek(SeekFrom::Start(entry.data_start + next_in))?;
        file.read_exact(&mut byte)?;
        next_in += 1;
        inf.prime(i32::from(point.bits), i32::from(byte[0] >> (8 - point.bits)))?;
    }
    if point.window_len > 0 {
        let packed = window.context("a seek index's window missing")?;
        let mut window = Vec::with_capacity(point.window_len as usize);
        flate2::read::DeflateDecoder::new(packed).read_to_end(&mut window)?;
        ensure!(window.len() == point.window_len as usize, "a damaged seek index");
        inf.set_dictionary(&window)?;
    }
    Ok(Cursor {
        inf,
        out: point.out,
        next_in,
        input: Vec::new(),
        in_pos: 0,
    })
}

/// Fills `out` from the cursor's decompressor.
fn inflate_into<R: Read + Seek>(file: &mut R, entry: &ZipEntry, c: &mut Cursor, out: &mut [u8]) -> anyhow::Result<()> {
    let mut done = 0;
    while done < out.len() {
        if c.in_pos == c.input.len() {
            let left = entry.compressed.saturating_sub(c.next_in);
            ensure!(left > 0, "the compressed data ends early");
            let n = (CHUNK as u64).min(left) as usize;
            c.input.resize(n, 0);
            file.seek(SeekFrom::Start(entry.data_start + c.next_in))?;
            file.read_exact(&mut c.input)?;
            c.next_in += n as u64;
            c.in_pos = 0;
        }
        let (used, made, r) = c.inf.inflate(&c.input[c.in_pos..], &mut out[done..], z::Z_NO_FLUSH);
        c.in_pos += used;
        done += made;
        c.out += made as u64;
        match r {
            z::Z_OK | z::Z_BUF_ERROR => {}
            z::Z_STREAM_END if done == out.len() => {}
            z::Z_STREAM_END => bail!("the stream ends before the read"),
            other => bail!("corrupt deflate data ({other})"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor as Bytes;

    /// Pseudo-random but compressible data: runs and noise.
    fn data(len: usize) -> Vec<u8> {
        let mut x = 0x1234_5678u32;
        (0..len)
            .map(|i| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                if (i / 4096) % 3 == 0 {
                    (i / 4096) as u8
                } else {
                    (x % 7) as u8
                }
            })
            .collect()
    }

    fn zip_bytes(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut zip = ::zip::ZipWriter::new(Bytes::new(Vec::new()));
        for (name, content, deflate) in files {
            let method = if *deflate {
                ::zip::CompressionMethod::Deflated
            } else {
                ::zip::CompressionMethod::Stored
            };
            let options = ::zip::write::SimpleFileOptions::default()
                .compression_method(method)
                .large_file(true);
            zip.start_file(*name, options).unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn zipped_images_read_anywhere() {
        let image = data(19 << 20);
        let small = data(100_000);
        let zip = zip_bytes(&[
            ("Game/game.cue", b"FILE \"game.bin\" BINARY\n", true),
            ("Game/game.bin", &image, true),
            ("stored.iso", &small, false),
            ("Game/game.sbi", b"SBI\0", true),
        ]);
        let listing = list(Bytes::new(&zip)).unwrap();
        assert_eq!(listing.cues.len(), 1);
        assert_eq!(listing.cues[0].0, "game.cue");
        let names: Vec<&str> = listing.images.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["game.bin", "stored.iso"]);
        let (deflated, stored) = (&listing.images[0].1, &listing.images[1].1);
        assert!(deflated.deflated && !stored.deflated);
        assert_eq!(read_entry(Bytes::new(&zip), &listing.sbis[0].1).unwrap(), b"SBI\0");

        // Without an index: from the start.
        let mut scan = ZipReader::new(Bytes::new(&zip));
        assert!(!scan.indexed(deflated) && scan.indexed(stored));
        let mut buf = vec![0u8; 4096];
        scan.read(deflated, 3 << 20, &mut buf).unwrap();
        assert!(buf[..] == image[3 << 20..(3 << 20) + 4096]);

        let mut steps = 0;
        let index = SeekIndex::build(&mut Bytes::new(&zip), deflated, &mut |_, _| steps += 1).unwrap();
        assert!(steps > 0);
        // Kept as bytes, and read back.
        let index = Arc::new(SeekIndex::from_bytes(index.as_bytes().to_vec(), deflated.size).unwrap());
        assert!(SeekIndex::from_bytes(index.as_bytes().to_vec(), deflated.size + 1).is_err());
        let mut h = ZipReader::new(Bytes::new(&zip));
        h.set_index(deflated, index);
        assert!(h.indexed(deflated));
        // Anywhere, in any order: forwards, backwards, across points, at
        // the end.
        for &(offset, len) in &[
            (0u64, 4096usize),
            (5 << 20, 70_000),
            (1_000_001, 3),
            (13 << 20, 2 << 20),
            (13 << 20, 100),
            ((19 << 20) - 10, 10),
            (4 << 20, 1),
        ] {
            let mut buf = vec![0u8; len];
            h.read(deflated, offset, &mut buf).unwrap();
            assert!(
                buf[..] == image[offset as usize..offset as usize + len],
                "deflated at {offset}"
            );
        }
        let mut buf = vec![0u8; 1000];
        h.read(stored, 5000, &mut buf).unwrap();
        assert!(buf[..] == small[5000..6000]);
        assert!(h.read(stored, 99_500, &mut buf).is_err());
    }

    #[test]
    fn zipped_programs() {
        let names = |files: &[(&str, &[u8], bool)]| -> Vec<String> {
            let listing = list(Bytes::new(zip_bytes(files))).unwrap();
            listing.images.into_iter().map(|(n, _)| n).collect()
        };
        let game: (&str, &[u8], bool) = ("Game/PSX.EXE", b"PS-X EXE and more", true);
        let windows: (&str, &[u8], bool) = ("tool.exe", b"MZ", false);
        assert_eq!(names(&[windows, game]), ["PSX.EXE"]);
        // A disc's own.
        assert_eq!(names(&[game, ("disc.iso", &[0; 4096], true)]), ["disc.iso"]);
    }
}
