//! CHD images (MAME's): CD tracks with their subcode, or DVDs.

use std::io::{Read, Seek, SeekFrom};

use anyhow::{Context, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::{Opened, msf};

/// Bytes per CHD CD frame: a raw sector and its subcode.
const CHD_FRAME: u32 = 2352 + 96;
/// CHD pads every track to a multiple of this many frames.
const CHD_TRACK_PADDING: u32 = 4;
const CHT2: u32 = u32::from_be_bytes(*b"CHT2");
const CHTR: u32 = u32::from_be_bytes(*b"CHTR");
/// A track of a GD-ROM (the Dreamcast's discs).
const CHGD: u32 = u32::from_be_bytes(*b"CHGD");
/// The first track of a GD-ROM's high-density area.
const HIGH_DENSITY_TRACK: u8 = 3;
/// The metadata tag of DVD images (`chdman createdvd`).
const DVD: u32 = u32::from_be_bytes(*b"DVD ");
/// Bytes per CHD DVD unit: one 2048-byte sector, nothing else.
const DVD_SECTOR: u32 = 2048;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChdTrack {
    pub number: u8,
    /// First frame of the track in the CHD.
    pub start: u32,
    pub frames: u32,
    /// Bytes of data per frame: 2352 for raw and audio tracks.
    pub data_size: u32,
    /// Audio is stored big-endian in CHDs.
    pub audio: bool,
    /// Bytes per frame in the CHD: a raw sector and its subcode for CDs,
    /// a 2048-byte sector for DVDs.
    pub stride: u32,
}

/// One track from CHD metadata: "TRACK:2 TYPE:AUDIO SUBTYPE:NONE FRAMES:850
/// PREGAP:150 PGTYPE:VAUDIO PGSUB:NONE POSTGAP:0".
struct ChdMeta {
    number: u8,
    kind: String,
    frames: u32,
    /// Of these, the filler at the track's end, up to the next area of a
    /// GD-ROM: not in the track's file.
    pad: u32,
    pregap: u32,
    pregap_stored: bool,
}

fn parse_chd_meta(text: &str) -> Option<ChdMeta> {
    let field = |key: &str| {
        text.split_whitespace()
            .find_map(|w| w.strip_prefix(key).and_then(|v| v.strip_prefix(':')))
    };
    Some(ChdMeta {
        number: field("TRACK")?.parse().ok()?,
        kind: field("TYPE")?.to_owned(),
        frames: field("FRAMES")?.parse().ok()?,
        pad: field("PAD").and_then(|v| v.parse().ok()).unwrap_or(0),
        pregap: field("PREGAP").and_then(|v| v.parse().ok()).unwrap_or(0),
        pregap_stored: field("PGTYPE").is_some_and(|t| t.starts_with('V')),
    })
}

/// CUE mode and bytes per sector of a CHD track type.
fn chd_track_type(kind: &str) -> anyhow::Result<(&'static str, u32)> {
    Ok(match kind {
        "AUDIO" => ("AUDIO", 2352),
        "MODE1_RAW" => ("MODE1/2352", 2352),
        "MODE2_RAW" => ("MODE2/2352", 2352),
        "MODE1" => ("MODE1/2048", 2048),
        "MODE2" => ("MODE2/2336", 2336),
        other => bail!("unsupported CHD track type {other}"),
    })
}

/// A CHD's tracks (CD) or its single ISO file (DVD).
pub fn open<R: Read + Seek>(source: R) -> anyhow::Result<Opened<ChdTrack>> {
    let mut chd = ::chd::Chd::open(Filled(source), None).context("not a CHD")?;
    let metadata = Vec::<::chd::metadata::Metadata>::try_from(chd.metadata_refs())?;
    let mut files = Vec::new();
    let mut cue = String::new();
    let mut start = 0u32;
    for m in metadata.iter().filter(|m| matches!(m.metatag, CHT2 | CHTR | CHGD)) {
        let text = String::from_utf8_lossy(&m.value);
        let text = text.trim_end_matches('\0');
        let meta = parse_chd_meta(text).with_context(|| format!("bad track metadata {text:?}"))?;
        let (mode, data_size) = chd_track_type(&meta.kind)?;
        let name = format!("track{:02}.bin", meta.number);
        if m.metatag == CHGD && matches!(meta.number, 1 | HIGH_DENSITY_TRACK) {
            // As Redump's sheets say it.
            let density = if meta.number == 1 { "SINGLE" } else { "HIGH" };
            cue.push_str(&format!("REM {density}-DENSITY AREA\n"));
        }
        cue.push_str(&format!("FILE \"{name}\" BINARY\n  TRACK {:02} {mode}\n", meta.number));
        if meta.pregap > 0 && meta.pregap_stored {
            cue.push_str(&format!("    INDEX 00 00:00:00\n    INDEX 01 {}\n", msf(meta.pregap)));
        } else {
            if meta.pregap > 0 {
                cue.push_str(&format!("    PREGAP {}\n", msf(meta.pregap)));
            }
            cue.push_str("    INDEX 01 00:00:00\n");
        }
        files.push((
            name,
            ChdTrack {
                number: meta.number,
                start,
                frames: meta.frames.saturating_sub(meta.pad),
                data_size,
                audio: meta.kind == "AUDIO",
                stride: CHD_FRAME,
            },
        ));
        start += meta.frames.div_ceil(CHD_TRACK_PADDING) * CHD_TRACK_PADDING;
    }
    if files.is_empty() && metadata.iter().any(|m| m.metatag == DVD) {
        return open_dvd(chd.header());
    }
    ensure!(!files.is_empty(), "the CHD has neither CD track nor DVD metadata");
    Ok(Opened { files, cue })
}

/// A DVD image: a single run of 2048-byte sectors, presented as `disc.iso`.
fn open_dvd(header: &::chd::header::Header) -> anyhow::Result<Opened<ChdTrack>> {
    ensure!(
        header.unit_bytes() == DVD_SECTOR && header.hunk_size().is_multiple_of(DVD_SECTOR),
        "unexpected DVD CHD geometry: {} bytes per unit, {} per hunk",
        header.unit_bytes(),
        header.hunk_size()
    );
    let frames = u32::try_from(header.logical_bytes() / u64::from(DVD_SECTOR)).context("the DVD image is too large")?;
    let name = "disc.iso".to_owned();
    let cue = format!("FILE \"{name}\" BINARY\n  TRACK 01 MODE1/2048\n    INDEX 01 00:00:00\n");
    let track = ChdTrack {
        number: 1,
        start: 0,
        frames,
        data_size: DVD_SECTOR,
        audio: false,
        stride: DVD_SECTOR,
    };
    Ok(Opened {
        files: vec![(name, track)],
        cue,
    })
}

/// A source whose reads fill their buffer, short of its end: the chd crate
/// reads a hunk in one `read` and fails on fewer bytes, which sources other
/// than local files return (the browser's, read ahead in chunks: a hunk
/// across two chunks failed, and the game went on without its data).
struct Filled<R>(R);

impl<R: Read> Read for Filled<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut done = 0;
        while done < buf.len() {
            match self.0.read(&mut buf[done..]) {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(done)
    }
}

impl<R: Seek> Seek for Filled<R> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.0.seek(to)
    }
}

/// A CHD, open for reading its tracks (it reads its whole map once).
pub struct ChdReader<R: Read + Seek> {
    chd: ::chd::Chd<Filled<R>>,
    compressed: Vec<u8>,
    hunk: Vec<u8>,
    hunk_index: Option<u32>,
}

impl<R: Read + Seek> ChdReader<R> {
    pub fn new(source: R) -> anyhow::Result<Self> {
        let chd = ::chd::Chd::open(Filled(source), None).context("not a CHD")?;
        Ok(Self {
            compressed: Vec::new(),
            hunk: chd.get_hunksized_buffer(),
            hunk_index: None,
            chd,
        })
    }

    pub fn read(&mut self, track: &ChdTrack, offset: u64, buf: &mut [u8]) -> anyhow::Result<()> {
        let frames_per_hunk = self.chd.header().hunk_size() / track.stride;
        let mut done = 0;
        while done < buf.len() {
            let pos = offset + done as u64;
            let frame = u32::try_from(pos / u64::from(track.data_size))?;
            let within = (pos % u64::from(track.data_size)) as u32;
            ensure!(frame < track.frames, "read past the end of track {}", track.number);
            let index = track.start + frame;
            let hunk = index / frames_per_hunk;
            if self.hunk_index != Some(hunk) {
                self.hunk_index = None;
                self.chd
                    .hunk(hunk)?
                    .read_hunk_in(&mut self.compressed, &mut self.hunk)?;
                self.hunk_index = Some(hunk);
            }
            let frame_start = ((index % frames_per_hunk) * track.stride) as usize;
            let n = (track.data_size - within).min((buf.len() - done) as u32) as usize;
            let within = within as usize;
            if track.audio {
                // Samples are stored big-endian: swap the bytes of each pair.
                for (k, b) in buf[done..done + n].iter_mut().enumerate() {
                    *b = self.hunk[frame_start + ((within + k) ^ 1)];
                }
            } else {
                buf[done..done + n].copy_from_slice(&self.hunk[frame_start + within..frame_start + within + n]);
            }
            done += n;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads at most 7 bytes at a time.
    struct Dribble(std::io::Cursor<Vec<u8>>);

    impl Read for Dribble {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(7);
            self.0.read(&mut buf[..n])
        }
    }

    #[test]
    fn filled_reads() {
        let bytes: Vec<u8> = (0..100u8).collect();
        let mut f = Filled(Dribble(std::io::Cursor::new(bytes.clone())));
        let mut buf = [0u8; 60];
        assert_eq!(f.read(&mut buf).unwrap(), 60);
        assert_eq!(&buf[..], &bytes[..60]);
        assert_eq!(f.read(&mut buf).unwrap(), 40);
        assert_eq!(&buf[..40], &bytes[60..]);
        assert_eq!(f.read(&mut buf).unwrap(), 0);
    }

    #[test]
    fn metadata() {
        let m =
            parse_chd_meta("TRACK:2 TYPE:AUDIO SUBTYPE:NONE FRAMES:850 PREGAP:150 PGTYPE:VAUDIO PGSUB:RW POSTGAP:0")
                .unwrap();
        assert_eq!(
            (m.number, m.kind.as_str(), m.frames, m.pregap, m.pregap_stored),
            (2, "AUDIO", 850, 150, true)
        );
        assert_eq!(m.pad, 0);
        let gd =
            parse_chd_meta("TRACK:2 TYPE:AUDIO SUBTYPE:NONE FRAMES:44700 PAD:38600 PREGAP:0 PGTYPE:MODE1").unwrap();
        assert_eq!((gd.frames, gd.pad), (44700, 38600));
        assert_eq!(msf(150), "00:02:00");
    }
}
