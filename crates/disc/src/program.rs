//! PlayStation programs (PS-X EXE files) as discs: homebrew, and Net Yaroze
//! games made into one file. The disc is made up around the file, with an
//! ISO 9660 volume whose root holds it as PSX.EXE, which is what the BIOS
//! starts from a disc without SYSTEM.CNF. Some BIOSes (Japan's, the PSone's)
//! only start discs with Sony's licence text and logo, which this one is
//! without: the emulator skips that check (`Layout::is_program`).

use crate::{DATA_SECTOR_SIZE, FileReader, ReadError};

/// Where the volume's parts are: the descriptor and what ends the list of
/// them (at the standard's sectors), the path table in both byte orders,
/// the root directory, the program.
const DESCRIPTOR: u32 = 16;
const TERMINATOR: u32 = 17;
const PATHS_LE: u32 = 18;
const PATHS_BE: u32 = 19;
const ROOT: u32 = 20;
const PROGRAM: u32 = 21;
/// Sectors after the program: a drive reads ahead, and discs end with some.
const PADDING: u32 = 150;
/// The path table's size: the root's entry.
const PATHS_SIZE: u32 = 10;
/// A header, then what is loaded: no more than the console's memory, and
/// something for files with more after it.
const MAX_SIZE: u64 = 4 << 20;

/// Whether a file is named as a program.
pub(crate) fn is_named(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, e)| e.eq_ignore_ascii_case("exe"))
}

/// The sectors of the disc made for a program of `size` bytes.
pub(crate) fn sectors(size: u64) -> Option<u32> {
    let size = u32::try_from(size).ok().filter(|&s| u64::from(s) <= MAX_SIZE)?;
    (size > DATA_SECTOR_SIZE as u32).then(|| PROGRAM + size.div_ceil(DATA_SECTOR_SIZE as u32) + PADDING)
}

/// Whether a file starts as the PlayStation's programs do (Windows' and
/// others' are named `.exe` too).
pub fn is_program(start: &[u8]) -> bool {
    start.starts_with(b"PS-X EXE")
}

/// Why the console could not run the program with this header.
pub fn check_program(header: &[u8; DATA_SECTOR_SIZE]) -> Result<(), &'static str> {
    if !is_program(header) {
        return Err("not a PlayStation program (no PS-X EXE header)");
    }
    let word = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().expect("4 bytes"));
    let (to, size) = (word(0x18) & 0x1fff_ffff, word(0x1c));
    if to < 0x1_0000 || to.checked_add(size).is_none_or(|end| end > 0x20_0000) {
        return Err("a program that does not fit in the PlayStation's memory (2 MB)");
    }
    Ok(())
}

/// Reads sector `lba` of the disc made for program `file`, of `size` bytes.
pub(crate) fn read<R: FileReader>(
    reader: &mut R,
    file: usize,
    size: u32,
    lba: u32,
    out: &mut [u8],
) -> Result<(), ReadError> {
    out.fill(0);
    match lba {
        DESCRIPTOR => descriptor(size, out),
        TERMINATOR => out[..7].copy_from_slice(b"\xffCD001\x01"),
        // The root's name's length, where it is, its parent (itself).
        PATHS_LE => {
            out[0] = 1;
            out[2..6].copy_from_slice(&ROOT.to_le_bytes());
            out[6] = 1;
        }
        PATHS_BE => {
            out[0] = 1;
            out[2..6].copy_from_slice(&ROOT.to_be_bytes());
            out[7] = 1;
        }
        ROOT => {
            let sector = DATA_SECTOR_SIZE as u32;
            let mut at = 0;
            for (name, lba, size, directory) in [
                (&b"\0"[..], ROOT, sector, true),
                (b"\x01", ROOT, sector, true),
                (b"PSX.EXE;1", PROGRAM, size.next_multiple_of(sector), false),
            ] {
                at += record(&mut out[at..], name, lba, size, directory);
            }
        }
        _ => {
            if let Some(at) = lba.checked_sub(PROGRAM).map(|n| n * DATA_SECTOR_SIZE as u32)
                && at < size
            {
                let n = ((size - at) as usize).min(DATA_SECTOR_SIZE);
                reader.read_at(file, u64::from(at), &mut out[..n])?;
            }
        }
    }
    Ok(())
}

fn descriptor(size: u32, out: &mut [u8]) {
    let both = |out: &mut [u8], at: usize, v: u32| {
        out[at..at + 4].copy_from_slice(&v.to_le_bytes());
        out[at + 4..at + 8].copy_from_slice(&v.to_be_bytes());
    };
    out[..7].copy_from_slice(b"\x01CD001\x01");
    // Text fields are padded with spaces: the system's name, the volume's
    // (left empty), and those from the set's name to the dates.
    out[8..72].fill(b' ');
    out[8..19].copy_from_slice(b"PLAYSTATION");
    out[190..813].fill(b' ');
    both(out, 80, sectors(u64::from(size)).unwrap_or(0));
    // One volume in the set, this one; the sectors' size.
    for (at, v) in [(120, 1u16), (124, 1), (128, DATA_SECTOR_SIZE as u16)] {
        out[at..at + 2].copy_from_slice(&v.to_le_bytes());
        out[at + 2..at + 4].copy_from_slice(&v.to_be_bytes());
    }
    both(out, 132, PATHS_SIZE);
    out[140..144].copy_from_slice(&PATHS_LE.to_le_bytes());
    out[148..152].copy_from_slice(&PATHS_BE.to_be_bytes());
    record(&mut out[156..], b"\0", ROOT, DATA_SECTOR_SIZE as u32, true);
    out[881] = 1;
    out[1024..1032].copy_from_slice(b"CD-XA001");
}

/// Writes a directory's record; its length.
fn record(out: &mut [u8], name: &[u8], lba: u32, size: u32, directory: bool) -> usize {
    let len = (33 + name.len()).next_multiple_of(2);
    out[0] = len as u8;
    out[2..6].copy_from_slice(&lba.to_le_bytes());
    out[6..10].copy_from_slice(&lba.to_be_bytes());
    out[10..14].copy_from_slice(&size.to_le_bytes());
    out[14..18].copy_from_slice(&size.to_be_bytes());
    out[25] = if directory { 2 } else { 0 };
    out[28..32].copy_from_slice(&[1, 0, 0, 1]);
    out[32] = name.len() as u8;
    out[33..33 + name.len()].copy_from_slice(name);
    len
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::MemReader;
    use crate::{Disc, IsoError, Layout, find_file, read_system_cnf};

    fn program(len: usize, to: u32, size: u32) -> Vec<u8> {
        let mut exe: Vec<u8> = (0..len).map(|i| (i / 7) as u8).collect();
        exe[..DATA_SECTOR_SIZE].fill(0);
        exe[..8].copy_from_slice(b"PS-X EXE");
        exe[0x18..0x1c].copy_from_slice(&to.to_le_bytes());
        exe[0x1c..0x20].copy_from_slice(&size.to_le_bytes());
        exe
    }

    fn disc(name: &str, exe: Vec<u8>) -> Disc<MemReader> {
        Disc::new(
            Layout::single_file(name, exe.len() as u64).unwrap(),
            MemReader(vec![exe]),
        )
    }

    #[test]
    fn a_program_is_a_disc_that_boots_it() {
        // Not a whole number of sectors.
        let exe = program(2048 * 3 + 100, 0x8001_0000, 2048 * 3);
        let mut disc = disc("Game.EXE", exe.clone());
        let cnf = read_system_cnf(&mut disc).unwrap();
        assert_eq!(cnf.boot, "cdrom:\\PSX.EXE;1");
        assert_eq!((cnf.serial, cnf.ps2, cnf.volume_id.as_str()), (None, false, ""));
        let (lba, size) = find_file(&mut disc, "PSX.EXE").unwrap();
        assert_eq!(size, 2048 * 4);
        let mut read = Vec::new();
        for k in 0..size / 2048 {
            let mut sector = [0; DATA_SECTOR_SIZE];
            disc.read_data(lba + k, &mut sector).unwrap();
            read.extend_from_slice(&sector);
        }
        assert_eq!(read[..exe.len()], exe);
        assert!(read[exe.len()..].iter().all(|&b| b == 0));
        // Every sector reads, up to the lead-out.
        let end = disc.layout.lead_out();
        let mut sector = [0; DATA_SECTOR_SIZE];
        assert!((0..end).all(|lba| disc.read_data(lba, &mut sector).is_ok()));
        assert!(disc.read_data(end, &mut sector).is_err());
    }

    #[test]
    fn other_programs_are_refused() {
        let mut windows = vec![0; 4096];
        windows[..2].copy_from_slice(b"MZ");
        for exe in [
            windows,
            program(4096, 0x801f_f000, 0x2000),
            program(4096, 0x8001_0000, u32::MAX),
        ] {
            let read = read_system_cnf(&mut disc("a.exe", exe));
            assert!(matches!(read, Err(IsoError::Program(_))), "{read:?}");
        }
        assert!(Layout::single_file("a.exe", 100).is_none());
        assert!(Layout::single_file("a.exe", 700 << 20).is_none());
    }
}
