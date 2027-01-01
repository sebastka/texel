//! Cheat codes that write to the memory at each frame: CodeBreaker's (also
//! sold as Xploder), and plain `address:value`.

use crate::bus::Bus;

/// A code's parts, as they are applied. Addresses are of the two memories.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    /// Written at each frame, `bytes` (1, 2 or 4) of it.
    Write { at: u32, value: u32, bytes: u8 },
    /// 16 bits, added to, or some of them set or cleared.
    Change { at: u32, value: u16, how: Change },
    /// 16 bits, `count` times, both moving on.
    Slide {
        at: u32,
        value: u16,
        count: u16,
        add: u16,
        step: u16,
    },
    /// Up to 6 bytes of a row.
    Bytes { at: u32, bytes: [u8; 6], count: u8 },
    /// The next part is for when this is so of 16 bits at an address.
    If { at: u32, value: u16, is: Test },
    /// The next part is for when these keys are held (as KEYINPUT has them).
    Keys(u16),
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
    /// Some of the bits are set.
    Any,
}

/// Rows of a code: 8 digits and 4, or an address, `:` and 2, 4 or 8 digits;
/// separated by spaces, new lines or `+`.
pub fn parse(text: &str) -> Result<Vec<Code>, String> {
    let mut words = text
        .split(|c: char| c == '+' || c.is_whitespace())
        .filter(|w| !w.is_empty());
    let mut codes = Vec::new();
    while let Some(word) = words.next() {
        if let Some((at, value)) = word.split_once(':') {
            codes.push(plain(word, at, value)?);
            continue;
        }
        let (at, value) = row(word, &mut words)?;
        broken(at, value, &mut words, &mut codes)?;
    }
    match codes.last() {
        None => Err("empty".to_owned()),
        Some(Code::If { .. } | Code::Keys(_)) => Err("the last row is a condition, with nothing after it".to_owned()),
        Some(_) => Ok(codes),
    }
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

fn plain(word: &str, at: &str, value: &str) -> Result<Code, String> {
    let bad = || format!("{word} is not an address and a value of 2, 4 or 8 digits");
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

/// 8 digits and 4, in one word or two.
fn row<'a>(word: &'a str, words: &mut impl Iterator<Item = &'a str>) -> Result<(u32, u16), String> {
    let bad = || format!("{word} is not the start of a CodeBreaker code (XXXXXXXX YYYY)");
    let (at, value) = match word.len() {
        8 => (word, words.next().ok_or_else(bad)?),
        12 | 16 => word.split_at_checked(8).ok_or_else(bad)?,
        _ => return Err(bad()),
    };
    let (at, number) = (hex(at).ok_or_else(bad)?, hex(value).ok_or_else(bad)?);
    match value.len() {
        4 => Ok((at, number as u16)),
        8 => Err(format!(
            "{at:08X} {value} is a GameShark or Action Replay code, which are encrypted: only CodeBreaker's \
             (XXXXXXXX YYYY) and address:value are known"
        )),
        _ => Err(bad()),
    }
}

fn broken<'a>(
    first: u32,
    value: u16,
    words: &mut impl Iterator<Item = &'a str>,
    codes: &mut Vec<Code>,
) -> Result<(), String> {
    let mut more = || {
        let word = words
            .next()
            .ok_or_else(|| format!("{first:08X} {value:04X} needs another row after it"))?;
        row(word, words)
    };
    let (kind, at) = (first >> 28, first & 0x0FFF_FFFF);
    let change = |how| {
        memory(at).map(|at| Code::Change {
            at: at & !1,
            value,
            how,
        })
    };
    let test = |is| memory(at).map(|at| Code::If { at: at & !1, value, is });
    codes.push(match kind {
        // (The game it is for, and where the device hooks itself in.)
        0 | 1 => return Ok(()),
        2 => change(Change::Set)?,
        3 => Code::Write {
            at: memory(at)?,
            value: u32::from(value & 0xFF),
            bytes: 1,
        },
        4 => {
            let (add, step) = more()?;
            Code::Slide {
                at: memory(at)? & !1,
                value,
                count: add as u16,
                add: (add >> 16) as u16,
                step,
            }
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
                codes.push(Code::Bytes {
                    at,
                    bytes: [a, b, c, d, e, f],
                    count,
                });
                at += 6;
                left -= u16::from(count);
            }
            return Ok(());
        }
        6 => change(Change::Keep)?,
        7 => test(Test::Equal)?,
        8 => Code::Write {
            at: memory(at)? & !1,
            value: u32::from(value),
            bytes: 2,
        },
        9 => {
            return Err(format!(
                "{first:08X} {value:04X} encrypts the codes after it, which is not known here"
            ));
        }
        0xA => test(Test::Different)?,
        0xB => test(Test::More)?,
        0xC => test(Test::Less)?,
        0xD if at == 0x20 => Code::Keys(value),
        0xE => change(Change::Add)?,
        0xF => test(Test::Any)?,
        _ => return Err(format!("{first:08X} {value:04X} is of a kind that is not known")),
    });
    Ok(())
}

/// At the end of each frame.
pub(crate) fn apply(codes: &[Code], bus: &mut Bus) {
    let read = |bus: &Bus, at: u32| u16::from_le_bytes([bus.look(at), bus.look(at | 1)]);
    let mut skip = false;
    for code in codes {
        if std::mem::take(&mut skip) {
            // (A condition of a condition takes what follows with it.)
            skip = matches!(code, Code::If { .. } | Code::Keys(_));
            continue;
        }
        match *code {
            Code::Write { at, value, bytes } => bus.poke(at, value, u32::from(bytes) / 2),
            Code::Change { at, value, how } => {
                let old = read(bus, at);
                let new = match how {
                    Change::Add => old.wrapping_add(value),
                    Change::Set => old | value,
                    Change::Keep => old & value,
                };
                bus.poke(at, u32::from(new), 1);
            }
            Code::Slide {
                mut at,
                mut value,
                count,
                add,
                step,
            } => {
                for _ in 0..count {
                    bus.poke(at, u32::from(value), 1);
                    at = at.wrapping_add(u32::from(step));
                    value = value.wrapping_add(add);
                }
            }
            Code::Bytes { at, bytes, count } => {
                for (i, b) in bytes.iter().take(usize::from(count)).enumerate() {
                    bus.poke(at + i as u32, u32::from(*b), 0);
                }
            }
            Code::If { at, value, is } => {
                let now = read(bus, at);
                let (signed, other) = (now.cast_signed(), value.cast_signed());
                skip = !match is {
                    Test::Equal => now == value,
                    Test::Different => now != value,
                    Test::More => signed > other,
                    Test::Less => signed < other,
                    Test::Any => now & value != 0,
                };
            }
            Code::Keys(keys) => skip = bus.held() & keys != keys,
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
            "9ABCDEF0 1234",
            "8ABCDEF012345678",
            "02000000:123",
            "ééééééé 12",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
