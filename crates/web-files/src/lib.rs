//! Files a player brings from their computer, in the browser: compressed
//! disc images (`DiscArchive`: CHD, PBP, zips; their tracks read on demand
//! from the chosen file through a synchronous JavaScript callback, as the
//! emulators read discs) and memory card images (their saves listed,
//! deleted, copied). A module of its own, loaded only for these: the
//! emulators' modules stay as small as they were.

use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;

use texel_cards::Console;
use texel_images::chd::{ChdReader, ChdTrack};
use texel_images::pbp::{PbpDisc, PbpReader};
use texel_images::zip::{SeekIndex, ZipEntry, ZipReader};
use wasm_bindgen::prelude::*;

fn js_error(e: impl std::fmt::Display) -> JsError {
    JsError::new(&e.to_string())
}

/// A file read through `read(offset, length) => Uint8Array`, ahead by
/// `AHEAD` bytes (the decoders read small pieces: headers, a CHD's hunks).
struct JsSource {
    read: js_sys::Function,
    size: u64,
    pos: u64,
    /// Bytes read ahead, from `ahead_at`.
    ahead: Vec<u8>,
    ahead_at: u64,
}

const AHEAD: u64 = 256 * 1024;

impl JsSource {
    fn new(read: js_sys::Function, size: f64) -> Self {
        Self {
            read,
            size: size as u64,
            pos: 0,
            ahead: Vec::new(),
            ahead_at: 0,
        }
    }

    fn fetch(&self, offset: u64, length: u64) -> std::io::Result<Vec<u8>> {
        let got = self
            .read
            .call2(
                &JsValue::NULL,
                &JsValue::from_f64(offset as f64),
                &JsValue::from_f64(length as f64),
            )
            .map_err(|e| std::io::Error::other(format!("reading the file: {e:?}")))?;
        let bytes = js_sys::Uint8Array::new(&got).to_vec();
        if bytes.len() as u64 != length {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "the file ends early (changed since it was chosen?)",
            ));
        }
        Ok(bytes)
    }
}

impl Read for JsSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.size || buf.is_empty() {
            return Ok(0);
        }
        let want = (buf.len() as u64).min(self.size - self.pos);
        let end = self.ahead_at + self.ahead.len() as u64;
        if self.pos < self.ahead_at || self.pos >= end {
            if want >= AHEAD {
                // Large reads go straight through.
                let bytes = self.fetch(self.pos, want)?;
                buf[..bytes.len()].copy_from_slice(&bytes);
                self.pos += want;
                return Ok(want as usize);
            }
            let n = AHEAD.min(self.size - self.pos);
            self.ahead = self.fetch(self.pos, n)?;
            self.ahead_at = self.pos;
        }
        let from = (self.pos - self.ahead_at) as usize;
        let n = (want as usize).min(self.ahead.len() - from);
        buf[..n].copy_from_slice(&self.ahead[from..from + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for JsSource {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::End(d) => self.size.checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        };
        self.pos = pos.ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before the start"))?;
        Ok(self.pos)
    }
}

enum Track {
    Chd(ChdTrack),
    Pbp(PbpDisc),
    Zip(ZipEntry),
}

impl Track {
    fn size(&self) -> u64 {
        match self {
            Self::Chd(t) => u64::from(t.frames) * u64::from(t.data_size),
            Self::Pbp(d) => u64::from(d.sectors) * 2352,
            Self::Zip(e) => e.size,
        }
    }
}

enum Reader {
    Chd(Box<ChdReader<JsSource>>),
    Pbp(PbpReader<JsSource>),
    Zip(ZipReader<JsSource>),
}

/// A compressed disc image chosen by the player: one disc of it (a PBP or
/// a zip may hold several), its tracks as files with a CUE sheet.
#[wasm_bindgen]
pub struct DiscArchive {
    reader: Reader,
    files: Vec<(String, Track)>,
    cue: Option<String>,
    discs: u32,
    sbi: Option<Vec<u8>>,
}

/// The CUE sheet among `cues` whose files are all among `images`, for the
/// zip's disc `disc`: (its text, the images it names, in order).
fn zip_discs(listing: &texel_images::zip::Listing) -> Vec<(Option<String>, Vec<usize>)> {
    let find = |name: &str| listing.images.iter().position(|(n, _)| n.eq_ignore_ascii_case(name));
    let mut used = vec![false; listing.images.len()];
    let mut discs = Vec::new();
    for (_, text) in &listing.cues {
        let names: Vec<&str> = text
            .lines()
            .filter_map(|l| {
                let l = l.trim();
                l.get(..4)
                    .filter(|k| k.eq_ignore_ascii_case("FILE"))
                    .and_then(|_| l.split('"').nth(1))
            })
            .collect();
        let found: Option<Vec<usize>> = names.iter().map(|n| find(n)).collect();
        if let Some(found) = found.filter(|f| !f.is_empty()) {
            for &k in &found {
                used[k] = true;
            }
            discs.push((Some(text.clone()), found));
        }
    }
    // Images no CUE sheet names: a disc each (ISOs).
    for (k, _) in listing.images.iter().enumerate().filter(|(k, _)| !used[*k]) {
        discs.push((None, vec![k]));
    }
    discs
}

#[wasm_bindgen]
impl DiscArchive {
    /// Opens disc `disc` (from 0) of a file of `size` bytes, read through
    /// `read(offset, length) => Uint8Array`; `kind`: "chd", "pbp" or "zip".
    pub fn open(kind: &str, size: f64, read: js_sys::Function, disc: u32) -> Result<DiscArchive, JsError> {
        let source = || JsSource::new(read.clone(), size);
        match kind {
            "chd" => {
                let opened = texel_images::chd::open(source()).map_err(js_error)?;
                Ok(Self {
                    reader: Reader::Chd(Box::new(ChdReader::new(source()).map_err(js_error)?)),
                    files: opened.files.into_iter().map(|(n, t)| (n, Track::Chd(t))).collect(),
                    cue: Some(opened.cue),
                    discs: 1,
                    sbi: None,
                })
            }
            "pbp" => {
                let mut discs = texel_images::pbp::open(source()).map_err(js_error)?;
                let count = discs.len() as u32;
                let opened = discs
                    .drain(..)
                    .nth(disc as usize)
                    .ok_or_else(|| JsError::new("no such disc in the PBP"))?;
                Ok(Self {
                    reader: Reader::Pbp(PbpReader::new(source())),
                    files: opened.files.into_iter().map(|(n, d)| (n, Track::Pbp(d))).collect(),
                    cue: Some(opened.cue),
                    discs: count,
                    sbi: None,
                })
            }
            "zip" => {
                let listing = texel_images::zip::list(source()).map_err(js_error)?;
                let discs = zip_discs(&listing);
                let Some((cue, images)) = discs.get(disc as usize) else {
                    return Err(JsError::new(if listing.unsupported.is_empty() {
                        "no disc image in the zip (a CUE sheet with its BIN files, or an ISO), nor a PlayStation program"
                    } else {
                        "the zip compresses its disc image in a way Texel does not read (only stored or deflated)"
                    }));
                };
                let files: Vec<(String, Track)> = images
                    .iter()
                    .map(|&k| (listing.images[k].0.clone(), Track::Zip(listing.images[k].1.clone())))
                    .collect();
                // The disc's SBI file (LibCrypt): named as its CUE or image.
                let stem = |n: &str| n.rsplit_once('.').map_or(n, |(s, _)| s).to_ascii_lowercase();
                let first = stem(&files[0].0);
                let sbi = listing
                    .sbis
                    .iter()
                    .find(|(n, _)| stem(n) == first || listing.sbis.len() == 1)
                    .and_then(|(_, full)| texel_images::zip::read_entry(source(), full).ok());
                Ok(Self {
                    reader: Reader::Zip(ZipReader::new(source())),
                    files,
                    cue: cue.clone(),
                    discs: discs.len() as u32,
                    sbi,
                })
            }
            other => Err(JsError::new(&format!("not a compressed disc image: {other}"))),
        }
    }

    /// How many discs the file holds.
    #[wasm_bindgen(getter)]
    pub fn discs(&self) -> u32 {
        self.discs
    }

    /// The tracks' file names, as the CUE sheet names them.
    #[wasm_bindgen(getter)]
    pub fn names(&self) -> Vec<String> {
        self.files.iter().map(|(n, _)| n.clone()).collect()
    }

    #[wasm_bindgen(getter)]
    pub fn sizes(&self) -> Vec<f64> {
        self.files.iter().map(|(_, t)| t.size() as f64).collect()
    }

    /// The CUE sheet; none for a single ISO.
    #[wasm_bindgen(getter)]
    pub fn cue(&self) -> Option<String> {
        self.cue.clone()
    }

    /// The disc's SBI file, when the zip has one.
    #[wasm_bindgen(getter)]
    pub fn sbi(&self) -> Option<Vec<u8>> {
        self.sbi.clone()
    }

    /// The files that read anywhere only with a seek index (deflated in a
    /// zip): until given one (`setIndex`), they read from their start.
    #[wasm_bindgen(js_name = needsIndex)]
    pub fn needs_index(&self) -> Vec<u32> {
        let Reader::Zip(z) = &self.reader else {
            return Vec::new();
        };
        self.files
            .iter()
            .enumerate()
            .filter(|(_, (_, t))| matches!(t, Track::Zip(e) if !z.indexed(e)))
            .map(|(k, _)| k as u32)
            .collect()
    }

    /// Builds file `file`'s seek index (decompressing it once: seconds per
    /// GB), `progress(done, total)` called as it goes; keeps it, and returns
    /// it as bytes to keep for next time (`setIndex`).
    #[wasm_bindgen(js_name = buildIndex)]
    pub fn build_index(&mut self, file: u32, progress: &js_sys::Function) -> Result<Vec<u8>, JsError> {
        let (Reader::Zip(z), Some((_, Track::Zip(entry)))) = (&mut self.reader, self.files.get(file as usize)) else {
            return Err(JsError::new("this file needs no index"));
        };
        let index = SeekIndex::build(z.source(), entry, &mut |done, total| {
            let _ = progress.call2(
                &JsValue::NULL,
                &JsValue::from_f64(done as f64),
                &JsValue::from_f64(total as f64),
            );
        })
        .map_err(js_error)?;
        let bytes = index.as_bytes().to_vec();
        z.set_index(entry, Arc::new(index));
        Ok(bytes)
    }

    /// File `file`'s seek index, kept from `buildIndex`.
    #[wasm_bindgen(js_name = setIndex)]
    pub fn set_index(&mut self, file: u32, bytes: Vec<u8>) -> Result<(), JsError> {
        let (Reader::Zip(z), Some((_, Track::Zip(entry)))) = (&mut self.reader, self.files.get(file as usize)) else {
            return Err(JsError::new("this file needs no index"));
        };
        let index = SeekIndex::from_bytes(bytes, entry.size).map_err(js_error)?;
        z.set_index(entry, Arc::new(index));
        Ok(())
    }

    /// `length` bytes of file `file` from `offset`; fewer past its end (as
    /// a `File`'s slice: the cores read whole chunks).
    pub fn read(&mut self, file: u32, offset: f64, length: u32) -> Result<Vec<u8>, JsError> {
        let (_, track) = self
            .files
            .get(file as usize)
            .ok_or_else(|| JsError::new("no such file"))?;
        let offset = offset as u64;
        let length = u64::from(length).min(track.size().saturating_sub(offset));
        let mut buf = vec![0u8; length as usize];
        if buf.is_empty() {
            return Ok(buf);
        }
        match (&mut self.reader, track) {
            (Reader::Chd(r), Track::Chd(t)) => r.read(t, offset, &mut buf),
            (Reader::Pbp(r), Track::Pbp(d)) => r.read(d, offset, &mut buf),
            (Reader::Zip(r), Track::Zip(e)) => r.read(e, offset, &mut buf),
            _ => Err(anyhow::anyhow!("a file of another kind")),
        }
        .map_err(js_error)?;
        Ok(buf)
    }
}

fn console(ps2: bool) -> Console {
    if ps2 { Console::Ps2 } else { Console::Ps1 }
}

/// What is on a memory card image, as JSON (the server's card page's:
/// `formatted`, `saves` with `id`, `title`, `size` and the PlayStation's
/// `icon` frames or the PS2's `picture`, `free`, `capacity`).
#[wasm_bindgen(js_name = cardList)]
pub fn card_list(ps2: bool, image: &[u8]) -> Result<String, JsError> {
    let info = texel_cards::list(console(ps2), image).map_err(js_error)?;
    serde_json::to_string(&info).map_err(js_error)
}

/// The icons of a PS2 card's saves, to turn and animate (as the server's
/// `/api/cards/{id}/icons`).
#[wasm_bindgen(js_name = cardIcons)]
pub fn card_icons(image: &[u8]) -> Result<Vec<u8>, JsError> {
    texel_cards::ps2::icons(image).map_err(js_error)
}

/// The image without save `id`.
#[wasm_bindgen(js_name = cardDelete)]
pub fn card_delete(ps2: bool, image: &[u8], id: &str) -> Result<Vec<u8>, JsError> {
    let mut out = image.to_vec();
    texel_cards::delete(console(ps2), &mut out, id).map_err(js_error)?;
    Ok(out)
}

/// Card `to` with save `id` of card `from` copied onto it (a card never
/// formatted is formatted first).
#[wasm_bindgen(js_name = cardCopy)]
pub fn card_copy(ps2: bool, from: &[u8], id: &str, to: &[u8]) -> Result<Vec<u8>, JsError> {
    let c = console(ps2);
    let mut out = match texel_cards::list(c, to) {
        Err(texel_cards::CardError::Unformatted) => texel_cards::blank(c),
        _ => to.to_vec(),
    };
    texel_cards::copy(c, from, id, &mut out).map_err(js_error)?;
    Ok(out)
}

/// A new card, formatted.
#[wasm_bindgen(js_name = cardBlank)]
pub fn card_blank(ps2: bool) -> Vec<u8> {
    texel_cards::blank(console(ps2))
}
