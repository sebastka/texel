//! Cheat codes: Game Genie's, which change what is read of the ROM, and
//! GameShark's, which write to the memory at each frame.

/// A code's parts, as they are applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    /// The value read at an address of the ROM, in the banks that have `old`
    /// there.
    Rom { at: u16, value: u8, old: Option<u8> },
    /// Written at each frame; `bank`: that of the cartridge's memory, or of
    /// the Game Boy Color's own.
    Ram { bank: Option<u8>, at: u16, value: u8 },
}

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
    let digits: Vec<u8> = text
        .chars()
        .filter(|c| *c != '-')
        .map(|c| c.to_digit(16).map(|d| d as u8))
        .collect::<Option<_>>()
        .ok_or_else(|| format!("{text} is not a Game Genie nor a GameShark code"))?;
    let byte = |k: usize| digits[k] << 4 | digits[k + 1];
    match digits.len() {
        6 | 9 => {
            let at = u16::from(digits[5] ^ 0xF) << 12
                | u16::from(digits[2]) << 8
                | u16::from(digits[3]) << 4
                | u16::from(digits[4]);
            if at >= 0x8000 {
                return Err(format!("{text} is for an address outside of the cartridge's ROM"));
            }
            let old = (digits.len() == 9).then(|| (digits[6] << 4 | digits[8]).rotate_right(2) ^ 0xBA);
            Ok(Code::Rom {
                at,
                value: byte(0),
                old,
            })
        }
        8 => {
            let (kind, value) = (byte(0), byte(2));
            let at = u16::from(byte(6)) << 8 | u16::from(byte(4));
            if !(0xA000..0xE000).contains(&at) && at < 0xFF80 {
                return Err(format!("{text} writes outside of the memory"));
            }
            let bank = match kind {
                0x01 => None,
                0x80..=0x9F => Some(kind & 0xF),
                // (Some lists give the bank alone.)
                0x00 | 0x02..=0x0F => Some(kind),
                _ => return Err(format!("{text} is of a kind of GameShark code that is not known")),
            };
            Ok(Code::Ram { bank, at, value })
        }
        _ => Err(format!("{text} is not a Game Genie nor a GameShark code")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes() {
        assert_eq!(
            parse("010238CD").unwrap(),
            [Code::Ram {
                bank: None,
                at: 0xCD38,
                value: 2
            }]
        );
        // AB C-DE F-GH I: the data, CDE and F ^ 0xF, and the old data.
        assert_eq!(
            parse("3EA-5BC+00A-17B-C49").unwrap(),
            [
                Code::Rom {
                    at: 0x3A5B,
                    value: 0x3E,
                    old: None
                },
                Code::Rom {
                    at: 0x4A17,
                    value: 0,
                    old: Some(0xC9_u8.rotate_right(2) ^ 0xBA)
                }
            ]
        );
        for bad in ["", "hello", "12345", "01020000"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
