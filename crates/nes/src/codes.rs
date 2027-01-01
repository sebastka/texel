//! Cheat codes: Game Genie's, which change what the processor reads of the
//! cartridge, and Pro Action Replay's or plain ones, which write to the
//! memory at each frame.

/// A code's parts, as they are applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    /// The value read at an address from 0x8000 on, in the banks that have
    /// `old` there.
    Rom { at: u16, value: u8, old: Option<u8> },
    /// Written at each frame: the console's memory, or the cartridge's.
    Ram { at: u16, value: u8 },
}

/// Game Genie's letters, in the order of what they stand for.
const LETTERS: &str = "APZLGITYEOXUKSVN";

/// A code as written: one or more, separated by `+`, spaces or new lines.
pub fn parse(text: &str) -> Result<Vec<Code>, String> {
    let codes: Vec<Code> = text
        .split(|c: char| c == '+' || c.is_whitespace())
        .filter(|c| !c.is_empty())
        .map(one)
        .collect::<Result<_, _>>()?;
    if codes.is_empty() {
        return Err("empty".to_owned());
    }
    Ok(codes)
}

fn one(text: &str) -> Result<Code, String> {
    let unknown = || format!("{text} is not a Game Genie nor a Pro Action Replay code, nor an address and a value");
    let hex = |digits: &str, len: usize| {
        (digits.len() == len && digits.bytes().all(|c| c.is_ascii_hexdigit()))
            .then(|| u32::from_str_radix(digits, 16).ok())
            .flatten()
    };
    if let Some((at, value)) = text.split_once(':') {
        let (at, value) = hex(at, 4).zip(hex(value, 2)).ok_or_else(unknown)?;
        return plain(text, at as u16, value as u8);
    }
    let letters: Option<Vec<u8>> = text
        .chars()
        .filter(|c| *c != '-')
        .map(|c| LETTERS.find(c.to_ascii_uppercase()).map(|n| n as u8))
        .collect();
    if let Some(n) = letters
        && matches!(n.len(), 6 | 8)
    {
        // The bits are shuffled: three of each letter, and the fourth of
        // the one before.
        let at = 0x8000
            | u16::from(n[3] & 7) << 12
            | u16::from(n[4] & 8 | n[5] & 7) << 8
            | u16::from(n[1] & 8 | n[2] & 7) << 4
            | u16::from(n[3] & 8 | n[4] & 7);
        let byte = |first: usize, last: usize| (n[first] & 8 | n[first + 1] & 7) << 4 | n[last] & 8 | n[first] & 7;
        // (The old value's second letter is the last one, as is the new's
        // fourth bit.)
        return Ok(if n.len() == 6 {
            Code::Rom {
                at,
                value: byte(0, 5),
                old: None,
            }
        } else {
            Code::Rom {
                at,
                value: byte(0, 7),
                old: Some(byte(6, 5)),
            }
        });
    }
    match hex(text, 8) {
        Some(v) if v >> 24 == 0 => plain(text, (v >> 8) as u16, v as u8),
        _ => Err(unknown()),
    }
}

fn plain(text: &str, at: u16, value: u8) -> Result<Code, String> {
    match at {
        0..0x2000 | 0x6000..0x8000 => Ok(Code::Ram { at, value }),
        0x8000.. => Ok(Code::Rom { at, value, old: None }),
        _ => Err(format!("{text} writes outside of the memory")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes() {
        let rom = |at, value, old| Code::Rom { at, value, old };
        assert_eq!(parse("SXIOPO").unwrap(), [rom(0x91D9, 0xAD, None)]);
        assert_eq!(
            parse("sxi-opo + 075A:09\n00075A08").unwrap(),
            [
                rom(0x91D9, 0xAD, None),
                Code::Ram { at: 0x75A, value: 9 },
                Code::Ram { at: 0x75A, value: 8 },
            ]
        );
        // The same address; its value's fourth bit is in the last letter.
        assert_eq!(parse("SXIOPOPE").unwrap(), [rom(0x91D9, 0xAD, Some(0x09))]);
        assert_eq!(parse("8123:EA").unwrap(), [rom(0x8123, 0xEA, None)]);
        for bad in [
            "", "hello", "SXIOP", "2000:01", "010000FF", "075A:", "075A:1é", "+123:01",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
