//! Compressed disc images: CHD (MAME; CDs and DVDs), PBP (PlayStation
//! games converted for the PSP), and images in zips. Their tracks are
//! presented as plain BIN files (a DVD as one ISO file) with a CUE sheet,
//! so the emulators read every format the same way. Everything reads from
//! a `Read + Seek` source: the server's files, or a browser's (a file the
//! player chose, read through the worker).

pub mod chd;
pub mod pbp;
pub mod zip;

pub use pbp::{Refused, STORE_PBP};

/// An image container, opened: its tracks as files (name, where they are),
/// and its CUE sheet.
#[derive(Clone, Debug)]
pub struct Opened<T> {
    pub files: Vec<(String, T)>,
    pub cue: String,
}

/// A CD address (frames from the start) as a CUE sheet writes it.
pub(crate) fn msf(frames: u32) -> String {
    format!("{:02}:{:02}:{:02}", frames / 4500, frames / 75 % 60, frames % 75)
}

/// The length of a source, its position left at the start.
pub(crate) fn source_len<R: std::io::Seek>(r: &mut R) -> std::io::Result<u64> {
    let len = r.seek(std::io::SeekFrom::End(0))?;
    r.seek(std::io::SeekFrom::Start(0))?;
    Ok(len)
}

/// Compressed images of a real disc against its BIN, every byte:
/// `TEXEL_TEST_BIN=… TEXEL_TEST_CHD=… TEXEL_TEST_PBP=… cargo test -p texel-images --release -- --ignored`
/// (a one-track disc; either image may be left out).
#[cfg(test)]
mod real {
    use std::fs::File;
    use std::io::Read;

    fn compare(what: &str, size: u64, mut read: impl FnMut(u64, &mut [u8])) {
        let Ok(bin) = std::env::var("TEXEL_TEST_BIN") else {
            return;
        };
        // Anywhere, any length (as the cores read: chunks, read ahead).
        {
            use std::io::{Seek, SeekFrom};
            let mut f = File::open(&bin).unwrap();
            let mut seed = 0x9e37_79b9_7f4a_7c15u64;
            for _ in 0..2000 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let at = seed % size;
                let n = ((seed >> 40) % 300_000).min(size - at) as usize;
                let (mut ours, mut theirs) = (vec![0u8; n], vec![0u8; n]);
                read(at, &mut ours);
                f.seek(SeekFrom::Start(at)).unwrap();
                f.read_exact(&mut theirs).unwrap();
                if ours != theirs {
                    let i = (0..n).find(|&i| ours[i] != theirs[i]).unwrap();
                    panic!("{what}: a read of {n} at {at} differs at byte {}", at + i as u64);
                }
            }
        }
        let mut bin = std::io::BufReader::new(File::open(bin).unwrap());
        let (mut ours, mut theirs) = (vec![0u8; 2352 * 64], vec![0u8; 2352 * 64]);
        let mut at = 0u64;
        while at < size {
            let n = (size - at).min(ours.len() as u64) as usize;
            read(at, &mut ours[..n]);
            bin.read_exact(&mut theirs[..n]).unwrap();
            if ours[..n] != theirs[..n] {
                let i = (0..n).find(|&i| ours[i] != theirs[i]).unwrap();
                panic!(
                    "{what}: differs at byte {} (sector {})",
                    at + i as u64,
                    (at + i as u64) / 2352
                );
            }
            at += n as u64;
        }
    }

    #[test]
    #[ignore]
    fn chd_matches_bin() {
        let Ok(path) = std::env::var("TEXEL_TEST_CHD") else {
            return;
        };
        let opened = crate::chd::open(File::open(&path).unwrap()).unwrap();
        eprintln!("CHD's CUE sheet:\n{}", opened.cue);
        let (_, track) = &opened.files[0];
        let size = std::fs::metadata(std::env::var("TEXEL_TEST_BIN").unwrap())
            .unwrap()
            .len();
        let mut reader = crate::chd::ChdReader::new(File::open(&path).unwrap()).unwrap();
        compare("CHD", size, |at, buf| reader.read(track, at, buf).unwrap());
    }

    #[test]
    #[ignore]
    fn pbp_matches_bin() {
        let Ok(path) = std::env::var("TEXEL_TEST_PBP") else {
            return;
        };
        let discs = crate::pbp::open(File::open(&path).unwrap()).unwrap();
        eprintln!("PBP's CUE sheet:\n{}", discs[0].cue);
        let (_, disc) = &discs[0].files[0];
        let size = std::fs::metadata(std::env::var("TEXEL_TEST_BIN").unwrap())
            .unwrap()
            .len();
        let mut reader = crate::pbp::PbpReader::new(File::open(&path).unwrap());
        compare("PBP", size, |at, buf| reader.read(disc, at, buf).unwrap());
    }
}
