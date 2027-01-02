//! Cheat codes that write to the memory at each frame, or change the ROM:
//! CodeBreaker's (also sold as Xploder), GameShark's (Action Replay's
//! versions 1 and 2), Action Replay's version 3, and plain `address:value`.
//!
//! GameShark's and Action Replay's are encrypted, each with its own key, and
//! nothing says which one a code is for: the right key gives rows that mean
//! something, the other noise. CodeBreaker's are when their list starts with a
//! row that says so (`Seeds`).
//!
//! Codes for the button of the device itself apply for as long as they are on:
//! switching one on and off is pressing it.

use std::collections::BTreeMap;

use crate::bus::Bus;

/// A code's parts, as they are applied. `bytes`: 1, 2 or 4. Addresses are of
/// the two memories.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    Write {
        at: u32,
        value: u32,
        bytes: u8,
    },
    /// Added to, or some bits of it set or cleared.
    Change {
        at: u32,
        value: u32,
        bytes: u8,
        how: Change,
    },
    /// `count` times, both moving on.
    Slide {
        at: u32,
        value: u32,
        bytes: u8,
        count: u32,
        add: u32,
        step: u32,
    },
    /// Up to 6 bytes of a row.
    Bytes {
        at: u32,
        bytes: [u8; 6],
        count: u8,
    },
    /// Where the address kept at `at` leads, and `plus`.
    Through {
        at: u32,
        plus: u32,
        value: u32,
        bytes: u8,
    },
    /// 16 bits of the ROM, `at` from its start, for as long as it applies.
    Rom {
        at: u32,
        value: u16,
    },
    /// The console's, 16 bits or 32.
    Register {
        at: u32,
        value: u32,
        bytes: u8,
    },
    /// Passes over the next `skip` parts unless this is so.
    If {
        at: u32,
        value: u32,
        bytes: u8,
        is: Test,
        skip: u16,
    },
    /// The same, unless these keys are held (as KEYINPUT has them).
    Keys {
        keys: u16,
        skip: u16,
    },
    /// Passes over the next parts.
    Skip(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Add,
    Set,
    Keep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Test {
    Equal,
    Different,
    /// (Signed.)
    More,
    Less,
    /// (Unsigned.)
    Above,
    Below,
    /// Some of the bits are set.
    Any,
}

/// The register of the keys, which conditions may look at.
const KEYS: u32 = 0x0400_0130;
/// More in a row than any code known: a fill as long is a code misread.
const LONGEST: u32 = 0x1000;

/// The ROM's halfwords that codes changed, as they were.
pub(crate) type Patched = BTreeMap<u32, u16>;

/// Rows of a code: 8 digits and 4 (CodeBreaker), 8 and 8 (GameShark, Action
/// Replay), or an address, `:` and 2, 4 or 8 digits; separated by spaces, new
/// lines or `+`.
pub fn parse(text: &str) -> Result<Vec<Code>, String> {
    parse_all(&[text]).swap_remove(0)
}

/// Several, of one list: the one with the list's first rows may say that the
/// others are encrypted (wherever it is among them).
pub fn parse_all(texts: &[&str]) -> Vec<Result<Vec<Code>, String>> {
    let firsts: Vec<_> = texts.iter().map(|t| first_rows(t)).collect();
    let known = firsts.iter().position(|f| matches!(f, Some((_, true))));
    let master = known.or_else(|| firsts.iter().position(Option::is_some));
    let seeds = master.and_then(|m| firsts[m].clone());
    let read = |with: Option<&Seeds>| -> Vec<_> {
        let with = |i| with.filter(|_| Some(i) != master).cloned();
        let all = texts.iter().enumerate();
        all.map(|(i, text)| parse_with(text, &mut with(i))).collect()
    };
    let plain = read(None);
    let Some((seeds, known)) = seeds else { return plain };
    // (What is not encrypted reads as noise, mostly.)
    let encrypted = read(Some(&seeds));
    let good = |all: &[Result<_, _>]| all.iter().filter(|c| c.is_ok()).count();
    if good(&encrypted) + usize::from(known) > good(&plain) {
        encrypted
    } else {
        plain
    }
}

/// What a list's first rows encrypt the others with: one that starts with 9,
/// alone or (`true`) with those that say which game the list is for. (Else it
/// is for the rows of its own code.)
fn first_rows(text: &str) -> Option<(Seeds, bool)> {
    let mut words = words(text);
    let first = broken_row(&mut words)?.ok().filter(|(first, _)| first >> 28 == 9)?;
    let seeds = Seeds::new(first);
    let mut rest = std::iter::from_fn(|| broken_row(&mut words)?.ok()).peekable();
    let alone = rest.peek().is_none();
    let known = rest.any(|row| seeds.decrypt(row).0 >> 28 <= 1);
    (alone || known).then_some((seeds, known))
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c == '+' || c.is_whitespace())
        .filter(|w| !w.is_empty())
}

/// `seeds`: how CodeBreaker's rows are encrypted now.
fn parse_with(text: &str, seeds: &mut Option<Seeds>) -> Result<Vec<Code>, String> {
    let words: Vec<&str> = words(text).collect();
    let mut codes = Vec::new();
    for run in words.chunk_by(|a, b| a.contains(':') == b.contains(':')) {
        if run[0].contains(':') {
            for word in run {
                codes.push(plain(word)?);
            }
            continue;
        }
        if let Some(word) = run.iter().find(|w| !w.bytes().all(|b| b.is_ascii_hexdigit())) {
            return Err(format!("{word} is not a part of a code"));
        }
        let digits: usize = run.iter().map(|w| w.len()).sum();
        codes.append(&mut if run.iter().all(|w| w.len() % 8 == 0) && digits % 16 == 0 {
            sharks(&run.concat())?
        } else {
            breakers(run, seeds)?
        });
    }
    if codes.is_empty() {
        // Rows that are only for the device itself do nothing here.
        return if words.is_empty() {
            Err("empty".to_owned())
        } else {
            Ok(codes)
        };
    }
    Ok(codes)
}

fn hex(text: &str) -> Option<u32> {
    (text.len() <= 8 && text.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(text, 16).ok())
        .flatten()
}

/// One of the two memories, where codes may write.
fn memory(at: u32) -> Result<u32, String> {
    match at >> 24 {
        2 | 3 => Ok(at),
        _ => Err(format!("{at:08X} is outside of the console's memory")),
    }
}

/// What a condition may look at.
fn seen(at: u32) -> Result<u32, String> {
    if at & !1 == KEYS { Ok(at) } else { memory(at) }
}

/// `at` as `bytes` have it.
fn aligned(at: u32, bytes: u8) -> u32 {
    at & !(u32::from(bytes) - 1)
}

fn plain(word: &str) -> Result<Code, String> {
    let bad = || format!("{word} is not an address and a value of 2, 4 or 8 digits");
    let (at, value) = word.split_once(':').ok_or_else(bad)?;
    let bytes = match value.len() {
        2 => 1,
        4 => 2,
        8 => 4,
        _ => return Err(bad()),
    };
    let at = memory(hex(at).ok_or_else(bad)?)?;
    let value = hex(value).ok_or_else(bad)?;
    Ok(Code::Write { at, value, bytes })
}

/// The parts of a code as they are read, with what its conditions are about.
#[derive(Default)]
struct Parts {
    codes: Vec<Code>,
    /// Conditions on the next rows: where, and how many rows are left.
    /// One on a condition takes what follows with it.
    next: Vec<(usize, u32)>,
    /// Conditions on all that follows.
    open: Vec<usize>,
}

impl Parts {
    /// A condition on so many of the next rows; `None`: on all that follow.
    fn condition(&mut self, code: Code, rows: Option<u32>) {
        let here = self.codes.len();
        self.codes.push(code);
        match rows {
            Some(rows) => self.next.push((here, rows)),
            None => {
                self.open.push(here);
                self.row();
            }
        }
    }

    /// A row that is not a condition has ended (a condition ends with its
    /// last).
    fn row(&mut self) {
        while let Some((at, left)) = self.next.pop() {
            if left > 1 {
                self.next.push((at, left - 1));
                break;
            }
            self.land(at);
        }
    }

    /// The condition at `at` is about what there is until here.
    fn land(&mut self, at: usize) {
        let over = (self.codes.len() - at - 1).min(usize::from(u16::MAX)) as u16;
        if let Code::If { skip, .. } | Code::Keys { skip, .. } | Code::Skip(skip) = &mut self.codes[at] {
            *skip = over;
        }
    }

    fn push(&mut self, code: Code) {
        self.codes.push(code);
        self.row();
    }

    fn close(&mut self) {
        for at in std::mem::take(&mut self.open) {
            self.land(at);
        }
    }

    fn turn(&mut self) {
        let Some(at) = self.open.pop() else { return };
        let here = self.codes.len();
        self.codes.push(Code::Skip(0));
        self.land(at);
        self.open.push(here);
    }

    fn done(mut self) -> Result<Vec<Code>, String> {
        let last = self.codes.len().checked_sub(1);
        if !self.next.is_empty() || last.is_some_and(|last| self.open.contains(&last)) {
            return Err("the last row is a condition, with nothing after it".to_owned());
        }
        self.close();
        Ok(self.codes)
    }
}

fn test(at: u32, value: u32, bytes: u8, is: Test) -> Result<Code, String> {
    Ok(Code::If {
        at: aligned(seen(at)?, bytes),
        value,
        bytes,
        is,
        skip: 0,
    })
}

// CodeBreaker.

/// 8 digits and 4, in one word or two.
fn broken_row<'a>(words: &mut impl Iterator<Item = &'a str>) -> Option<Result<(u32, u16), String>> {
    let word = words.next()?;
    let bad = || format!("{word} is not the start of a code (XXXXXXXX YYYY or XXXXXXXX YYYYYYYY)");
    let mut row = || {
        let (at, value) = match word.len() {
            8 => (word, words.next().ok_or_else(bad)?),
            12 => word.split_at(8),
            _ => return Err(bad()),
        };
        if value.len() == 8 {
            return Err(format!(
                "{at} {value}: GameShark's and Action Replay's rows are all of 8 and 8 digits"
            ));
        }
        if value.len() != 4 {
            return Err(bad());
        }
        Ok((hex(at).ok_or_else(bad)?, hex(value).ok_or_else(bad)? as u16))
    };
    Some(row())
}

/// What the rows after one that starts with 9 are encrypted with.
#[derive(Clone)]
struct Seeds {
    /// Each bit, and the one it changes places with.
    swaps: [u8; 48],
    first: [u8; 2],
    one: (u32, u16),
    two: (u32, u16),
}

/// The device's random numbers.
fn random(from: &mut u32) -> u32 {
    let mut next = || {
        *from = from.wrapping_mul(0x41C6_4E6D).wrapping_add(0x3039);
        *from
    };
    next() << 14 & 0xC000_0000 | next() >> 1 & 0x3FFF_8000 | next() >> 16 & 0x7FFF
}

/// A row's bytes, the lowest first.
fn bytes_of((a, v): (u32, u16)) -> [u8; 6] {
    let ([a, b, c, d], [e, f]) = (a.to_le_bytes(), v.to_le_bytes());
    [a, b, c, d, e, f]
}

fn row_of([a, b, c, d, e, f]: [u8; 6]) -> (u32, u16) {
    (u32::from_le_bytes([a, b, c, d]), u16::from_le_bytes([e, f]))
}

impl Seeds {
    fn new(row: (u32, u16)) -> Self {
        let [low, high, _, times_one, mixed, times_two] = bytes_of(row);
        let mut swaps = std::array::from_fn(|i| i as u8);
        let mut from = 0x1111 ^ u32::from(mixed);
        for _ in 0..0x50 {
            let (i, j) = (random(&mut from) % 48, random(&mut from) % 48);
            swaps.swap(i as usize, j as usize);
        }
        let after = |mut from: u32, times: u8| {
            for _ in 0..times {
                from = random(&mut from);
            }
            (random(&mut from), random(&mut from) as u16)
        };
        Self {
            swaps,
            first: [low, high],
            one: after(0x4EFA_D1C3, times_one - 0x90),
            two: after(0xF254 ^ u32::from(times_two), times_two),
        }
    }

    fn decrypt(&self, row: (u32, u16)) -> (u32, u16) {
        // (Bits are counted from the address's highest byte on.)
        const PLACES: [usize; 6] = [3, 2, 1, 0, 5, 4];
        let mut b = bytes_of(row);
        for (i, &j) in self.swaps.iter().enumerate().rev() {
            let (i, j) = ((PLACES[i / 8], i % 8), (PLACES[usize::from(j / 8)], j % 8));
            if (b[i.0] >> i.1 ^ b[j.0] >> j.1) & 1 != 0 {
                b[i.0] ^= 1 << i.1;
                b[j.0] ^= 1 << j.1;
            }
        }
        let (a, v) = row_of(b);
        let b = bytes_of((a ^ self.two.0, v ^ self.two.1));
        let (a, v) = row_of([b[5] ^ b[1], b[0] ^ b[2], b[3] ^ b[1], b[3] ^ b[2], b[5], b[0] ^ b[4]]);
        let [low, high] = self.first;
        (
            a ^ self.one.0 ^ u32::from_le_bytes([low, low, low, low ^ high]),
            v ^ self.one.1 ^ u16::from_le_bytes([low, low]),
        )
    }
}

fn breakers(words: &[&str], seeds: &mut Option<Seeds>) -> Result<Vec<Code>, String> {
    let mut words = words.iter().copied();
    let mut parts = Parts::default();
    while let Some(row) = broken_row(&mut words) {
        let (first, value) = row?;
        let Some(s) = seeds.as_ref() else {
            if first >> 28 == 9 {
                *seeds = Some(Seeds::new((first, value)));
            } else {
                broken((first, value), || broken_row(&mut words), &mut parts).map_err(|e| {
                    format!("{e} (if its list starts with a code whose first digit is 9, that one has to be on too)")
                })?;
            }
            continue;
        };
        let more = || broken_row(&mut words).map(|r| r.map(|r| s.decrypt(r)));
        broken(s.decrypt((first, value)), more, &mut parts)?;
    }
    parts.done()
}

fn broken(
    (first, value): (u32, u16),
    mut more: impl FnMut() -> Option<Result<(u32, u16), String>>,
    parts: &mut Parts,
) -> Result<(), String> {
    let mut more = || more().unwrap_or_else(|| Err(format!("{first:08X} {value:04X} needs another row after it")));
    let (kind, at) = (first >> 28, first & 0x0FFF_FFFF);
    let (value32, next) = (u32::from(value), Some(1));
    let change = |how| {
        memory(at).map(|at| Code::Change {
            at: aligned(at, 2),
            value: value32,
            bytes: 2,
            how,
        })
    };
    match kind {
        // (The game it is for, and where the device hooks itself in.)
        0 | 1 => {}
        2 => parts.push(change(Change::Set)?),
        3 => parts.push(Code::Write {
            at: memory(at)?,
            value: value32 & 0xFF,
            bytes: 1,
        }),
        4 => {
            let (add, step) = more()?;
            parts.push(Code::Slide {
                at: aligned(memory(at)?, 2),
                value: value32,
                bytes: 2,
                count: add & 0xFFFF,
                add: add >> 16,
                step: u32::from(step),
            });
        }
        5 => {
            let mut at = memory(at)?;
            let mut left = value;
            if left == 0 || left > 0x400 {
                return Err(format!("{first:08X} {value:04X} writes too much"));
            }
            while left > 0 {
                let (a, b) = more()?;
                let ([a, b, c, d], [e, f]) = (a.to_be_bytes(), b.to_be_bytes());
                let count = left.min(6) as u8;
                parts.codes.push(Code::Bytes {
                    at,
                    bytes: [a, b, c, d, e, f],
                    count,
                });
                at += 6;
                left -= u16::from(count);
            }
            parts.row();
        }
        6 => parts.push(change(Change::Keep)?),
        7 => parts.condition(test(at, value32, 2, Test::Equal)?, next),
        8 => parts.push(Code::Write {
            at: aligned(memory(at)?, 2),
            value: value32,
            bytes: 2,
        }),
        0xA => parts.condition(test(at, value32, 2, Test::Different)?, next),
        0xB => parts.condition(test(at, value32, 2, Test::More)?, next),
        0xC => parts.condition(test(at, value32, 2, Test::Less)?, next),
        0xD if at == 0x20 => parts.condition(Code::Keys { keys: value, skip: 0 }, next),
        0xE => parts.push(change(Change::Add)?),
        0xF => parts.condition(test(at, value32, 2, Test::Any)?, next),
        _ => return Err(format!("{first:08X} {value:04X} is of a kind that is not known")),
    }
    Ok(())
}

// GameShark and Action Replay.

type Row = (u32, u32);

const GAMESHARK: [u32; 4] = [0x09F4_FBBD, 0x9681_884A, 0x3520_27E9, 0xF3DE_E5A7];
const ACTION_REPLAY: [u32; 4] = [0x7AA9_648F, 0x7FAE_6994, 0xC0EF_AAD5, 0x4271_2C57];
const DELTA: u32 = 0x9E37_79B9;

/// (The Tiny Encryption Algorithm.)
fn decrypt((mut a, mut v): Row, key: &[u32; 4]) -> Row {
    let mix = |of: u32, sum: u32, k: u32, l: u32| {
        (of << 4).wrapping_add(k) ^ of.wrapping_add(sum) ^ (of >> 5).wrapping_add(l)
    };
    for i in (1..=32_u32).rev() {
        let sum = i.wrapping_mul(DELTA);
        v = v.wrapping_sub(mix(a, sum, key[2], key[3]));
        a = a.wrapping_sub(mix(v, sum, key[0], key[1]));
    }
    (a, v)
}

/// Why rows cannot be read: they mean nothing, or something that is not
/// done here.
enum No {
    Noise,
    Known(String),
}

/// `digits`: 16 a row.
fn sharks(digits: &str) -> Result<Vec<Code>, String> {
    let words: Vec<u32> = (0..digits.len())
        .step_by(8)
        .filter_map(|i| hex(&digits[i..i + 8]))
        .collect();
    let rows: Vec<Row> = words.as_chunks::<2>().0.iter().map(|&[a, v]| (a, v)).collect();
    let under = |key| rows.iter().map(|&r| decrypt(r, key)).collect::<Vec<_>>();
    let (one, three) = (under(&GAMESHARK), under(&ACTION_REPLAY));
    // The most telling first: of random rows, 1 in 14,000 reads as
    // GameShark's, 1 in 1,300 as Action Replay's. Some are given decrypted.
    let mut why = None;
    for read in [
        gameshark(&one),
        action_replay(&three),
        gameshark(&rows),
        action_replay(&rows),
    ] {
        match read {
            Ok(codes) => return Ok(codes),
            Err(No::Known(no)) => why = why.or(Some(no)),
            Err(No::Noise) => {}
        }
    }
    Err(why.unwrap_or_else(|| {
        "this is neither a GameShark nor an Action Replay code: a digit may be wrong, or a row missing".to_owned()
    }))
}

/// Both devices' rows that are for themselves: which game a list is for
/// (`Some(true)`, nothing to do).
fn of_the_device((a, v): Row) -> Result<bool, No> {
    if a == 0xDEAD_FACE {
        return Err(No::Known(
            "this code changes the encryption of those after it, which is not known here".to_owned(),
        ));
    }
    Ok(v == 0x001D_C0DE)
}

/// An address that exists, not one of its repeats.
fn exact(at: u32) -> Result<u32, No> {
    match at >> 24 {
        2 if at & 0x00FF_FFFF < 0x4_0000 => Ok(at),
        3 if at & 0x00FF_FFFF < 0x8000 => Ok(at),
        _ => Err(No::Noise),
    }
}

fn gameshark(rows: &[Row]) -> Result<Vec<Code>, No> {
    let mut parts = Parts::default();
    let mut rows = rows.iter().copied().peekable();
    while let Some((a, v)) = rows.next() {
        if of_the_device((a, v))? {
            continue;
        }
        let at = a & 0x0FFF_FFFF;
        let look = |at: u32| if at & !1 == KEYS { Ok(at) } else { exact(at) };
        let same = |at, value| Code::If {
            at: aligned(at, 2),
            value,
            bytes: 2,
            is: Test::Equal,
            skip: 0,
        };
        match a >> 28 {
            kind @ 0..=2 => {
                let bytes = 1 << kind;
                if bytes < 4 && v >> (8 * u32::from(bytes)) != 0 {
                    return Err(No::Noise);
                }
                parts.push(Code::Write {
                    at: aligned(exact(at)?, bytes),
                    value: v,
                    bytes,
                });
            }
            // The same at many addresses, two a row.
            3 if at <= 0xFFFF => {
                let mut found = 0;
                while found < at
                    && let Some(&(one, two)) = rows.peek()
                    && let Ok(one) = exact(one)
                    && (two == 0 || exact(two).is_ok())
                {
                    rows.next();
                    for at in [one, two].into_iter().filter(|&at| at != 0) {
                        found += 1;
                        parts.codes.push(Code::Write {
                            at: aligned(at, 4),
                            value: v,
                            bytes: 4,
                        });
                    }
                }
                // (The device counts one more than there are, or not.)
                if found == 0 || found + 1 < at {
                    return Err(No::Noise);
                }
                parts.row();
            }
            // (When it starts to apply: `v`'s first digit.)
            6 if v >> 16 & 0xFFF == 0 && v >> 28 <= 2 => parts.push(Code::Rom {
                at: (a & 0x00FF_FFFF) << 1,
                value: v as u16,
            }),
            // (With the device's button: those that write, and one that slows
            // the game down.)
            8 if at == 0x00F0_0000 && v <= 0xFFFF => parts.row(),
            8 if matches!(at >> 20, 0x21 | 0x22 | 0x31 | 0x32) => {
                let bytes = (at >> 20 & 3) as u8;
                if v >> (8 * u32::from(bytes)) != 0 {
                    return Err(No::Noise);
                }
                parts.push(Code::Write {
                    at: aligned(exact(at & 0x0F0F_FFFF)?, bytes),
                    value: v,
                    bytes,
                });
            }
            0xD if v <= 0xFFFF => parts.condition(same(look(at)?, v), Some(1)),
            0xE if a >> 24 == 0xE0 && a >> 16 & 0xFF != 0 => {
                parts.condition(same(look(v)?, a & 0xFFFF), Some(a >> 16 & 0xFF));
            }
            // (Where the device hooks itself in.)
            0xF if matches!(at >> 24, 8 | 9) && v <= 0xFFFF => {}
            _ => return Err(No::Noise),
        }
    }
    parts.done().map_err(No::Known)
}

/// An address as Action Replay's rows have it: 4 bits for the memory, 20 in
/// it.
fn short(a: u32) -> u32 {
    (a & 0x00F0_0000) << 4 | a & 0x000F_FFFF
}

fn action_replay(rows: &[Row]) -> Result<Vec<Code>, No> {
    let mut parts = Parts::default();
    let mut rows = rows.iter().copied();
    while let Some((a, v)) = rows.next() {
        if of_the_device((a, v))? {
            continue;
        }
        if a == 0 {
            special(v, &mut rows, &mut parts)?;
            continue;
        }
        // Nothing, added to nothing: the device wants it after some slides.
        if (a, v) == (0x8000_0000, 0) {
            parts.row();
            continue;
        }
        // Where the device hooks itself in.
        if a >> 25 == 0xC4 >> 1 && v <= 0xFFFF {
            continue;
        }
        if a >> 25 == 0xC6 >> 1 {
            let (bytes, at) = (if a >> 24 & 1 != 0 { 4 } else { 2 }, a & 0x00FF_FFFF);
            if at >= 0x400 || at & (bytes - 1) != 0 || (bytes == 2 && v > 0xFFFF) {
                return Err(No::Noise);
            }
            parts.push(Code::Register {
                at: 0x0400_0000 | at,
                value: v,
                bytes: bytes as u8,
            });
            continue;
        }
        let (size, kind, sub) = (a >> 25 & 3, a >> 27 & 7, a >> 30);
        let at = short(a);
        let at = if kind != 0 && at & 0x0F00_FFFE == KEYS {
            KEYS | at & 1
        } else {
            memory(at).map_err(|_| No::Noise)?
        };
        // (Codes that are right never ask for half of a value.)
        if size == 3 || at & ((1 << size) - 1) != 0 {
            return Err(No::Noise);
        }
        let bytes = 1 << size;
        // (Of a value.)
        let long = bytes < 4 && v >> (8 * u32::from(bytes)) != 0;
        if kind != 0 {
            if long {
                return Err(No::Noise);
            }
            let is = [
                Test::Equal,
                Test::Different,
                Test::Less,
                Test::More,
                Test::Below,
                Test::Above,
                Test::Any,
            ][kind as usize - 1];
            parts.condition(
                Code::If {
                    at,
                    value: v,
                    bytes,
                    is,
                    skip: 0,
                },
                // (The last stops all codes: those of this one, here.)
                [Some(1), Some(2), None, None][sub as usize],
            );
            continue;
        }
        // (A bit some have set for 8 and 16 bits, never for 32.)
        if bytes == 4 && a >> 24 & 1 != 0 {
            return Err(No::Noise);
        }
        // The value, and in what is left above it a number.
        let (value, over) = match bytes {
            1 => (v & 0xFF, v >> 8),
            2 => (v & 0xFFFF, v >> 16),
            _ => (v, 0),
        };
        match sub {
            0 if over == 0 => parts.push(Code::Write { at, value, bytes }),
            0 if over < LONGEST => parts.push(Code::Slide {
                at,
                value,
                bytes,
                count: over + 1,
                add: 0,
                step: u32::from(bytes),
            }),
            1 if over < LONGEST && at & 3 == 0 => parts.push(Code::Through {
                at,
                plus: over * u32::from(bytes),
                value,
                bytes,
            }),
            2 if !long => parts.push(Code::Change {
                at,
                value,
                bytes,
                how: Change::Add,
            }),
            _ => return Err(No::Noise),
        }
    }
    parts.done().map_err(No::Known)
}

/// Action Replay's rows that start with zeros.
fn special(v: u32, rows: &mut impl Iterator<Item = Row>, parts: &mut Parts) -> Result<(), No> {
    match v >> 24 {
        // The end of a list, of conditions, their other side.
        0 | 0x40 if v << 8 == 0 => parts.close(),
        0x60 if v << 8 == 0 => parts.turn(),
        // (Slows the game down.)
        0x08 if v & 0xFF == 0 => parts.row(),
        // (With the device's button.)
        kind @ (0x10 | 0x12 | 0x14) => {
            let bytes = 1 << (kind >> 1 & 3);
            let at = memory(short(v)).map_err(|_| No::Noise)?;
            match rows.next() {
                Some((value, 0)) if bytes == 4 || value >> (8 * u32::from(bytes)) == 0 => parts.push(Code::Write {
                    at: aligned(at, bytes),
                    value,
                    bytes,
                }),
                Some(_) => return Err(No::Noise),
                None => return Err(No::Known("its last row is missing: it comes in two".to_owned())),
            }
        }
        0x18..=0x1F => match rows.next() {
            // (The rest of the row is not looked at: some have a signature there.)
            Some((value @ 0..=0xFFFF, _)) => parts.push(Code::Rom {
                at: (v & 0x00FF_FFFF) << 1,
                value: value as u16,
            }),
            Some(_) => return Err(No::Noise),
            None => return Err(No::Known("its last row is missing: it comes in two".to_owned())),
        },
        kind @ (0x80 | 0x82 | 0x84) => {
            let bytes = 1 << (kind >> 1 & 3);
            let at = memory(short(v)).map_err(|_| No::Noise)?;
            let Some((value, how)) = rows.next() else {
                return Err(No::Known("its last row is missing: it comes in two".to_owned()));
            };
            if bytes < 4 && value >> (8 * u32::from(bytes)) != 0 {
                return Err(No::Noise);
            }
            parts.push(Code::Slide {
                at: aligned(at, bytes),
                value,
                bytes,
                count: how >> 16 & 0xFF,
                add: how >> 24,
                step: (how & 0xFFFF) * u32::from(bytes),
            });
        }
        _ => return Err(No::Noise),
    }
    Ok(())
}

fn read(bus: &Bus, at: u32, bytes: u8) -> u32 {
    if at & !1 == KEYS {
        let keys = u32::from(!bus.held() & 0x3FF) >> (8 * (at & 1));
        return if bytes == 1 { keys & 0xFF } else { keys };
    }
    (0..u32::from(bytes)).fold(0, |v, i| v | u32::from(bus.look(at + i)) << (8 * i))
}

/// At the end of each frame.
pub(crate) fn apply(codes: &[Code], bus: &mut Bus, patched: &mut Patched) {
    let mut rom = BTreeMap::new();
    let mut i = 0;
    while let Some(code) = codes.get(i) {
        i += 1;
        match *code {
            Code::Write { at, value, bytes } => bus.poke(at, value, u32::from(bytes) / 2),
            Code::Change { at, value, bytes, how } => {
                let old = read(bus, at, bytes);
                let new = match how {
                    Change::Add => old.wrapping_add(value),
                    Change::Set => old | value,
                    Change::Keep => old & value,
                };
                bus.poke(at, new, u32::from(bytes) / 2);
            }
            Code::Slide {
                mut at,
                mut value,
                bytes,
                count,
                add,
                step,
            } => {
                for _ in 0..count {
                    bus.poke(at, value, u32::from(bytes) / 2);
                    at = at.wrapping_add(step);
                    value = value.wrapping_add(add);
                }
            }
            Code::Bytes { at, bytes, count } => {
                for (i, b) in bytes.iter().take(usize::from(count)).enumerate() {
                    bus.poke(at + i as u32, u32::from(*b), 0);
                }
            }
            Code::Through { at, plus, value, bytes } => {
                // (Nowhere yet, often: `poke` passes over what is not one of
                // the memories.)
                let to = read(bus, at, 4).wrapping_add(plus);
                bus.poke(aligned(to, bytes), value, u32::from(bytes) / 2);
            }
            Code::Rom { at, value } => _ = rom.insert(at, value),
            Code::Register { at, value, bytes } => bus.poke(at, value, u32::from(bytes) / 2),
            Code::If {
                at,
                value,
                bytes,
                is,
                skip,
            } => {
                let now = read(bus, at, bytes);
                let shift = 32 - 8 * u32::from(bytes);
                let signed = |v: u32| (v << shift).cast_signed();
                let so = match is {
                    Test::Equal => now == value,
                    Test::Different => now != value,
                    Test::More => signed(now) > signed(value),
                    Test::Less => signed(now) < signed(value),
                    Test::Above => now > value,
                    Test::Below => now < value,
                    Test::Any => now & value != 0,
                };
                i += if so { 0 } else { usize::from(skip) };
            }
            Code::Keys { keys, skip } => {
                i += if bus.held() & keys == keys {
                    0
                } else {
                    usize::from(skip)
                }
            }
            Code::Skip(skip) => i += usize::from(skip),
        }
    }
    patch(&rom, bus, patched);
}

/// Has these halfwords of the ROM changed, and no others.
fn patch(rom: &BTreeMap<u32, u16>, bus: &mut Bus, patched: &mut Patched) {
    patched.retain(|at, was| {
        let stays = rom.contains_key(at);
        if !stays {
            bus.cart.patch(*at, *was);
        }
        stays
    });
    for (&at, &value) in rom {
        if let Some(was) = bus.cart.patch(at, value) {
            patched.entry(at).or_insert(was);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes() {
        assert_eq!(
            parse("0000ABCD 000A\n10001234 0007\n82003884 03E7 + 33001001:FF\n3200100100FF").unwrap_err(),
            "33001001 is outside of the console's memory"
        );
        assert_eq!(
            parse("0000ABCD 000A\n82003884 03E7+03001001:FF 32001001 0063").unwrap(),
            [
                Code::Write {
                    at: 0x0200_3884,
                    value: 999,
                    bytes: 2
                },
                Code::Write {
                    at: 0x0300_1001,
                    value: 255,
                    bytes: 1
                },
                Code::Write {
                    at: 0x0200_1001,
                    value: 99,
                    bytes: 1
                },
            ]
        );
        assert_eq!(
            parse("42000000 0001 00020003 0004").unwrap(),
            [Code::Slide {
                at: 0x0200_0000,
                value: 1,
                bytes: 2,
                count: 3,
                add: 2,
                step: 4
            }]
        );
        assert_eq!(parse("52000000 0007 11223344 5566 77000000 0000").unwrap().len(), 2);
        for bad in [
            "",
            "hello",
            "82003884",
            "72003884 0001",
            "42000000 0001",
            "88000000 0001",
            "8ABCDEF012345678",
            "02000000:123",
            "ééééééé 12",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    fn shark(text: &str) -> Vec<Code> {
        parse(text).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    /// As published for real games, and what they do there.
    #[test]
    fn encrypted() {
        // Action Replay 3, Pokémon Emerald: through walls.
        let walls = [Code::Rom {
            at: 0x9_2C06,
            value: 0x2000,
        }];
        assert_eq!(shark("7881A409 E2026E0C\n8E883EFF 92E9660D"), walls);
        assert_eq!(shark("7881a409+e2026e0c+8e883eff+92e9660d"), walls);
        // (As a field of one line makes of a pasted code.)
        assert_eq!(shark("7881A409 E2026E0C8E883EFF 92E9660D"), walls);
        // A Pokémon to meet, signed.
        assert_eq!(
            shark("25214170 0AB256A2 FFA6733C EE552E68 2E7B7A58 D0781742 974C9C52 E7D96253"),
            [
                Code::Rom {
                    at: 0xB_5010,
                    value: 0x20FF
                },
                Code::Rom {
                    at: 0xB_5012,
                    value: 0x3048
                },
            ]
        );
        // Decrypted.
        assert_eq!(shark("00000000 18049603 00002000 00000000"), walls);
        // Where the device hooks itself in, and the game's code: nothing.
        assert_eq!(shark("D8BAE4D9 4864DCE5 A86CDBA5 19BA49B3"), []);
        // GameShark, Breath of Fire.
        assert_eq!(
            shark("6CDF6CC7 DC1F9E61 951FEA1D F806A3D1"),
            [
                Code::Write {
                    at: 0x0202_DED0,
                    value: 0x2702_2703,
                    bytes: 4
                },
                Code::Write {
                    at: 0x0202_DED4,
                    value: 0x2704_2705,
                    bytes: 4
                },
            ]
        );
        // Mario & Luigi. (To Action Replay's key, a condition with nothing
        // after it.)
        assert_eq!(
            shark("A9873144 203A53CE"),
            [Code::Write {
                at: 0x0200_48E0,
                value: 9999,
                bytes: 2
            }]
        );
        for bad in [
            "7881A409 E2026E0C",
            "7881A409 E2026E0D 8E883EFF 92E9660D",
            "E51E97C3 7858E4EC",
            "DEADFACE 00001234",
            "00000000 10201234 00000012 00000001",
            "C7000001 00000000",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    /// A list as published, whose first row encrypts the rest: what the same
    /// codes are in the other version of the game, given as they are.
    #[test]
    fn a_list_encrypted() {
        let all = [
            "930CFE0E61A7+5E4E1F94523A+DB3A64369A43",
            "E3F3DCD310A6+1A083DBCD816",
            "D86098902576 777F4707DA29",
        ];
        let plain = [
            "0000ABCD 000A",
            "720094C0 0001 82001C16 0000",
            "7203AA04 84F0 8203A9D4 270F",
        ];
        let plain: Vec<_> = plain.iter().map(|c| parse(c).unwrap()).collect();
        let read = |list: &[&str]| parse_all(list).into_iter().collect::<Result<Vec<_>, _>>();
        assert_eq!(read(&all).unwrap(), plain);
        // In another order, and without the first.
        let other = read(&[all[1], all[0], all[2]]).unwrap();
        assert_eq!(other, [plain[1].clone(), plain[0].clone(), plain[2].clone()]);
        assert_ne!(read(&all[1..]).ok(), Some(plain[1..].to_vec()));
        assert!(parse("4CCE9B4542E3").unwrap_err().contains("first digit is 9"));
        // One with rows of its own, in a list that is not encrypted.
        let own = ["82001C16 0000", "930CFE0E61A7 D86098902576 777F4707DA29"];
        assert_eq!(read(&own).unwrap()[1], plain[2]);
    }

    /// Which wait for the device's button, and write to registers.
    #[test]
    fn of_the_device() {
        let write = |at, value, bytes| [Code::Write { at, value, bytes }];
        assert_eq!(shark("82201234 00001234"), write(0x0200_1234, 0x1234, 2));
        assert_eq!(shark("83101234 00000012"), write(0x0300_1234, 0x12, 1));
        assert_eq!(
            shark("00000000 10201234 00000012 00000000"),
            write(0x0200_1234, 0x12, 1)
        );
        assert_eq!(
            shark("C6000050 00000000 C7000008 12345678"),
            [
                Code::Register {
                    at: 0x0400_0050,
                    value: 0,
                    bytes: 2
                },
                Code::Register {
                    at: 0x0400_0008,
                    value: 0x1234_5678,
                    bytes: 4
                }
            ]
        );
    }

    /// Which parts run, by their values, with so much at 02000000h.
    fn run(codes: &[Code], now: u32) -> Vec<u32> {
        let (mut done, mut i) = (Vec::new(), 0);
        while let Some(code) = codes.get(i) {
            i += 1;
            match *code {
                Code::Write { value, .. } => done.push(value),
                Code::If { value, skip, .. } if value != now => i += usize::from(skip),
                Code::Skip(skip) => i += usize::from(skip),
                _ => {}
            }
        }
        done
    }

    #[test]
    fn conditions() {
        let writes = "02200010 00000001 02200010 00000002 02200010 00000003";
        let with = |first: &str| shark(&format!("{first} {writes}"));
        let one = with("0A200000 00000007");
        assert_eq!((run(&one, 7), run(&one, 0)), (vec![1, 2, 3], vec![2, 3]));
        let two = with("4A200000 00000007");
        assert_eq!((run(&two, 7), run(&two, 0)), (vec![1, 2, 3], vec![3]));
        let all = with("8A200000 00000007");
        assert_eq!((run(&all, 7), run(&all, 0)), (vec![1, 2, 3], vec![]));
        // A condition on a condition.
        let both = with("0A200000 00000007 0A200000 00000007");
        assert_eq!((run(&both, 7), run(&both, 0)), (vec![1, 2, 3], vec![2, 3]));
        let or = shark(
            "8A200000 00000007 02200010 00000001 00000000 60000000 02200010 00000002 00000000 40000000 02200010 00000003",
        );
        assert_eq!((run(&or, 7), run(&or, 0)), (vec![1, 3], vec![2, 3]));
        // GameShark's, on so many rows.
        let some = shark("E0020007 02000000 12000010 00000001 12000010 00000002 12000010 00000003");
        assert_eq!((run(&some, 7), run(&some, 0)), (vec![1, 2, 3], vec![3]));
        let keys = shark("D4000130 000003FE 12000010 00000001");
        assert!(matches!(
            keys[0],
            Code::If {
                at: KEYS,
                value: 0x3FE,
                skip: 1,
                ..
            }
        ));
    }
}
