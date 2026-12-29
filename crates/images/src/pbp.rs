//! PBP files: PlayStation games converted for the PSP (Sony's PS1 Classics
//! format, and Popstation's), their discs deflated in blocks of 16 sectors.

use std::io::{Read, Seek, SeekFrom};

use anyhow::ensure;
use serde::{Deserialize, Serialize};

use crate::{Opened, msf};

/// Sectors per PBP block, and its size.
const PBP_BLOCK_SECTORS: u32 = 16;
const PBP_BLOCK: u32 = PBP_BLOCK_SECTORS * 2352;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PbpDisc {
    /// Offset of the disc's PSISOIMG header in the file.
    pub base: u64,
    pub sectors: u32,
}

fn read_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn bcd(v: u8) -> u32 {
    u32::from((v >> 4) * 10 + (v & 0xf))
}

/// A file the library recognises but cannot play, and why: listed as a
/// game that does not start, with the reason on its page (rather than
/// left out without a word).
#[derive(Debug)]
pub struct Refused(pub &'static str);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Refused {}

/// A PlayStation Store copy: its discs' headers (the table of contents,
/// the blocks' index) are encrypted. Undoing that takes Sony's keys,
/// which Texel does not carry (D191).
pub const STORE_PBP: &str = "it is a PlayStation Store copy, whose disc is encrypted: Texel does not undo that. \
     Convert it to a disc image (CUE/BIN or CHD) with a tool of your choice, and add that instead";

/// The PSISOIMG headers of a PBP: one per disc.
fn discs<R: Read + Seek>(file: &mut R) -> anyhow::Result<Vec<u64>> {
    let len = crate::source_len(file)?;
    let mut header = [0u8; 40];
    file.read_exact(&mut header)?;
    ensure!(&header[..4] == b"\0PBP", "not a PBP file");
    let psar = u64::from(read_u32(&header, 36));
    // Programs for the PSP itself have nothing after their executable.
    if psar + 16 > len {
        return Err(Refused("it is a PSP program, without a PlayStation disc").into());
    }
    let mut magic = [0u8; 16];
    file.seek(SeekFrom::Start(psar))?;
    file.read_exact(&mut magic)?;
    if &magic[..12] == b"PSISOIMG0000" {
        return Ok(vec![psar]);
    }
    if &magic[..8] == b"NPUMDIMG" {
        return Err(Refused("it is a PSP game, not a PlayStation one").into());
    }
    if &magic != b"PSTITLEIMG000000" {
        return Err(Refused("it is not a PlayStation game for the PSP (no disc in it)").into());
    }
    let mut table = [0u8; 20];
    file.seek(SeekFrom::Start(psar + 0x200))?;
    file.read_exact(&mut table)?;
    let discs: Vec<u64> = (0..5)
        .map(|i| read_u32(&table, i * 4))
        .filter(|&o| o != 0)
        .map(|o| psar + u64::from(o))
        .collect();
    // Each disc starts with its own header; an encrypted table points
    // anywhere.
    for &base in &discs {
        let mut magic = [0u8; 12];
        let ok = base + 12 <= len
            && file.seek(SeekFrom::Start(base)).is_ok()
            && file.read_exact(&mut magic).is_ok()
            && &magic == b"PSISOIMG0000";
        if !ok {
            return Err(Refused(STORE_PBP).into());
        }
    }
    Ok(discs)
}

/// A TOC entry's address as BCD minutes, seconds, frames, if they are BCD.
fn bcd_msf(m: u8, s: u8, f: u8) -> Option<u32> {
    let valid = |v: u8| v >> 4 < 10 && v & 0xf < 10;
    (valid(m) && valid(s) && valid(f)).then(|| (bcd(m) * 60 + bcd(s)) * 75 + bcd(f))
}

/// Reads a disc's TOC and returns its CUE sheet (one file, `name`) and size.
/// A TOC that is not one (not BCD, no first track at the start, tracks
/// missing) is an encrypted header: a PlayStation Store copy's.
fn toc<R: Read + Seek>(file: &mut R, base: u64, name: &str) -> anyhow::Result<(String, u32)> {
    let mut toc = [0u8; 1020];
    file.seek(SeekFrom::Start(base + 0x800))?;
    file.read_exact(&mut toc)?;
    let mut tracks = Vec::new();
    let mut lead_out = 0;
    for e in toc.as_chunks::<10>().0 {
        let (ctrl, point) = (e[0], e[2]);
        let address = || bcd_msf(e[7], e[8], e[9]).map(|a| a.saturating_sub(150));
        match point {
            0xa2 => lead_out = address().ok_or(Refused(STORE_PBP))?,
            0x01..=0x99 => {
                let number = bcd_msf(0, 0, point).ok_or(Refused(STORE_PBP))?;
                tracks.push((number, ctrl & 0x40 != 0, address().ok_or(Refused(STORE_PBP))?));
            }
            _ => {}
        }
    }
    tracks.sort_unstable();
    let numbered = tracks.iter().enumerate().all(|(i, t)| t.0 == i as u32 + 1);
    let starts = tracks.first().is_some_and(|t| t.2 == 0);
    let ends = tracks.last().is_some_and(|t| t.2 < lead_out);
    if !(numbered && starts && ends) {
        return Err(Refused(STORE_PBP).into());
    }
    let mut cue = format!("FILE \"{name}\" BINARY\n");
    for (number, data, lba) in tracks {
        let mode = if data { "MODE2/2352" } else { "AUDIO" };
        cue.push_str(&format!("  TRACK {number:02} {mode}\n    INDEX 01 {}\n", msf(lba)));
    }
    Ok((cue, lead_out))
}

/// A PBP's discs: a CUE sheet and a file (`disc1.bin`...) each.
pub fn open<R: Read + Seek>(mut source: R) -> anyhow::Result<Vec<Opened<PbpDisc>>> {
    let mut out = Vec::new();
    for (i, base) in discs(&mut source)?.into_iter().enumerate() {
        let name = format!("disc{}.bin", i + 1);
        let (cue, sectors) = toc(&mut source, base, &name)?;
        out.push(Opened {
            files: vec![(name, PbpDisc { base, sectors })],
            cue,
        });
    }
    ensure!(!out.is_empty(), "the PBP has no disc");
    Ok(out)
}

/// A PBP, open for reading its discs.
pub struct PbpReader<R: Read + Seek> {
    file: R,
    block: Vec<u8>,
    block_key: Option<(u64, u32)>,
}

impl<R: Read + Seek> PbpReader<R> {
    pub fn new(file: R) -> Self {
        Self {
            file,
            block: Vec::new(),
            block_key: None,
        }
    }

    fn load_block(&mut self, disc: &PbpDisc, block: u32) -> anyhow::Result<()> {
        if self.block_key == Some((disc.base, block)) {
            return Ok(());
        }
        self.block_key = None;
        let mut entry = [0u8; 32];
        self.file
            .seek(SeekFrom::Start(disc.base + 0x4000 + u64::from(block) * 32))?;
        self.file.read_exact(&mut entry)?;
        let offset = u64::from(read_u32(&entry, 0));
        let length = u32::from(u16::from_le_bytes([entry[4], entry[5]]));
        let mut data = vec![0u8; length as usize];
        self.file.seek(SeekFrom::Start(disc.base + 0x10_0000 + offset))?;
        self.file.read_exact(&mut data)?;
        self.block.resize(PBP_BLOCK as usize, 0);
        if length == PBP_BLOCK {
            self.block.copy_from_slice(&data);
        } else {
            // Raw deflate, without zlib header.
            let mut inflate = flate2::Decompress::new(false);
            inflate.decompress(&data, &mut self.block, flate2::FlushDecompress::Finish)?;
        }
        self.block_key = Some((disc.base, block));
        Ok(())
    }

    pub fn read(&mut self, disc: &PbpDisc, offset: u64, buf: &mut [u8]) -> anyhow::Result<()> {
        let mut done = 0;
        while done < buf.len() {
            let pos = offset + done as u64;
            let block = u32::try_from(pos / u64::from(PBP_BLOCK))?;
            let within = (pos % u64::from(PBP_BLOCK)) as usize;
            ensure!(pos < u64::from(disc.sectors) * 2352, "read past the end of the disc");
            self.load_block(disc, block)?;
            let n = (PBP_BLOCK as usize - within).min(buf.len() - done);
            buf[done..done + n].copy_from_slice(&self.block[within..within + n]);
            done += n;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    /// A single-disc PBP of `sectors` raw sectors, one data track.
    pub(crate) fn pbp_bytes_of(sectors: u32, sector: impl Fn(u32) -> Vec<u8>) -> Vec<u8> {
        let psar = 0x28u32;
        let mut f = Vec::new();
        let mut header = vec![0u8; 0x28];
        header[..4].copy_from_slice(b"\0PBP");
        header[36..40].copy_from_slice(&psar.to_le_bytes());
        f.write_all(&header).unwrap();
        let mut img = vec![0u8; 0x10_0000];
        img[..12].copy_from_slice(b"PSISOIMG0000");
        let to_bcd = |v: u32| ((v / 10) << 4 | (v % 10)) as u8;
        let entry = |point: u8, lba: u32, ctrl: u8| {
            let a = lba + 150;
            [
                ctrl,
                0,
                point,
                0,
                0,
                0,
                0,
                to_bcd(a / 4500),
                to_bcd(a / 75 % 60),
                to_bcd(a % 75),
            ]
        };
        let toc = [
            entry(0xa0, 0, 0x41),
            entry(0xa1, 0, 0x41),
            entry(0xa2, sectors, 0x41),
            entry(1, 0, 0x41),
        ];
        for (i, e) in toc.iter().enumerate() {
            img[0x800 + i * 10..0x800 + i * 10 + 10].copy_from_slice(e);
        }
        let mut data = Vec::new();
        for b in 0..sectors.div_ceil(16) {
            let raw: Vec<u8> = (b * 16..(b + 1) * 16).flat_map(&sector).collect();
            let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(&raw).unwrap();
            let comp = z.finish().unwrap();
            let e = 0x4000 + b as usize * 32;
            img[e..e + 4].copy_from_slice(&(data.len() as u32).to_le_bytes());
            img[e + 4..e + 6].copy_from_slice(&(comp.len() as u16).to_le_bytes());
            data.extend(comp);
        }
        f.write_all(&img).unwrap();
        f.write_all(&data).unwrap();
        f
    }

    #[test]
    fn pbp_round_trip() {
        let sector = |n: u32| (0..2352).map(|i| (n as usize * 7 + i) as u8).collect::<Vec<u8>>();
        let pbp = pbp_bytes_of(40, sector);
        let discs = open(Cursor::new(&pbp)).unwrap();
        assert_eq!(discs.len(), 1);
        assert!(discs[0].cue.contains("TRACK 01 MODE2/2352"));
        let (_, d) = &discs[0].files[0];
        assert_eq!(d.sectors, 40);
        let mut reader = PbpReader::new(Cursor::new(&pbp));
        let mut buf = vec![0u8; 2352 * 3];
        reader.read(d, 17 * 2352, &mut buf).unwrap();
        assert_eq!(&buf[..2352], &sector(17)[..]);
        assert_eq!(&buf[2352 * 2..], &sector(19)[..]);
    }

    /// Why `open` refuses `bytes`, if it refuses them as known.
    fn refusal(bytes: &[u8]) -> Option<String> {
        open(Cursor::new(bytes))
            .err()
            .and_then(|e| e.downcast_ref::<Refused>().map(|r| r.0.to_owned()))
    }

    /// A PBP's header with its PSAR at 0x28, then `psar`.
    fn pbp_bytes(psar: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; 0x28];
        out[..4].copy_from_slice(b"\0PBP");
        out[36..40].copy_from_slice(&0x28u32.to_le_bytes());
        out.extend_from_slice(psar);
        out
    }

    /// PlayStation Store copies (their headers encrypted: here, bytes that
    /// are not a TOC), PSP games and programs are refused with why.
    #[test]
    fn refusals() {
        let mut store = vec![0u8; 0x10_0000];
        store[..12].copy_from_slice(b"PSISOIMG0000");
        let mut x = 0x1234_5678u32;
        for b in &mut store[0x400..0x4000] {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            *b = x as u8;
        }
        assert_eq!(refusal(&pbp_bytes(&store)).as_deref(), Some(STORE_PBP));
        // An empty TOC too.
        store[0x800..0xc00].fill(0);
        assert_eq!(refusal(&pbp_bytes(&store)).as_deref(), Some(STORE_PBP));
        // A multi-disc one whose table points elsewhere.
        let mut multi = vec![0u8; 0x1000];
        multi[..16].copy_from_slice(b"PSTITLEIMG000000");
        multi[0x200..0x204].copy_from_slice(&0x8000_0000u32.to_le_bytes());
        assert_eq!(refusal(&pbp_bytes(&multi)).as_deref(), Some(STORE_PBP));

        let mut psp = vec![0u8; 0x100];
        psp[..8].copy_from_slice(b"NPUMDIMG");
        assert!(refusal(&pbp_bytes(&psp)).unwrap().contains("PSP game"));
        assert!(refusal(&pbp_bytes(&[])).unwrap().contains("PSP program"));
        // Not a PBP at all: an error, not a refusal.
        assert_eq!(refusal(b"hello, world, not a PBP file at all"), None);
    }
}
