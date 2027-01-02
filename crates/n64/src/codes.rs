//! Cheat codes: GameShark's (and Action Replay's), which write to memory at
//! each field.

use crate::ram::Ram;

/// A line: its kind and place, and its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Code(u32, u16);

/// Codes as written: eight digits and four, by line or `+`.
pub fn parse(text: &str) -> Result<Vec<Code>, String> {
    let digits: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '+' && *c != '-')
        .collect();
    if digits.is_empty() {
        return Err("empty".to_owned());
    }
    if let Some(c) = digits.chars().find(|c| !c.is_ascii_hexdigit()) {
        return Err(format!("{c} is no digit: a code is as 8033B21E 0008"));
    }
    if !digits.len().is_multiple_of(12) {
        return Err("a code has twelve digits".to_owned());
    }
    let mut all = Vec::new();
    for line in digits.as_bytes().chunks(12) {
        let text = std::str::from_utf8(line).unwrap_or_default();
        let at = u32::from_str_radix(&text[..8], 16).map_err(|e| e.to_string())?;
        let v = u16::from_str_radix(&text[8..], 16).map_err(|e| e.to_string())?;
        if !matches!(at >> 24, 0x50 | 0x80..=0x83 | 0x88 | 0x89 | 0xA0 | 0xA1 | 0xD0..=0xD3 | 0xDE | 0xEE | 0xF0 | 0xF1 | 0xFF)
        {
            return Err(format!("{:02X} is no kind of code known here", at >> 24));
        }
        all.push(Code(at, v));
    }
    Ok(all)
}

/// Writes them. `button`: the device's own is held. `written`: each place.
/// Where the codes look, and write.
pub fn places(codes: &[Code]) -> impl Iterator<Item = u32> {
    codes.iter().filter(|c| c.0 >> 24 != 0x50).map(|c| c.0 & 0xFF_FFFE)
}

pub fn apply(codes: &[Code], ram: &mut Ram, button: bool, mut written: impl FnMut(u32, u32)) {
    let mut k = 0;
    while let Some(&Code(what, v)) = codes.get(k) {
        k += 1;
        let at = what & 0xFF_FFFF;
        let mut put = |kind: u32, at: u32, v: u16| {
            if kind & 1 == 0 {
                ram.write8(at as usize, v as u8);
            } else {
                ram.write16(at as usize & !1, v);
            }
            written(at & !(kind & 1), 1 + (kind & 1));
        };
        match what >> 24 {
            kind @ (0x80..=0x83 | 0xA0 | 0xA1 | 0xF0 | 0xF1) => put(kind, at, v),
            kind @ (0x88 | 0x89) if button => put(kind, at, v),
            // Repeats the next: how often, and how far apart each way.
            0x50 => {
                let Some(&Code(next, mut value)) = codes.get(k) else {
                    break;
                };
                k += 1;
                let mut to = next & 0xFF_FFFF;
                for _ in 0..at >> 8 & 0xFF {
                    put(next >> 24, to, value);
                    to = to.wrapping_add(at & 0xFF) & 0xFF_FFFF;
                    value = value.wrapping_add(v);
                }
            }
            kind @ 0xD0..=0xD3 => {
                let there = if kind & 1 == 0 {
                    u16::from(ram.read8(at as usize)) == v & 0xFF
                } else {
                    ram.read16(at as usize & !1) == v
                };
                if there != (kind < 0xD2) {
                    k += 1;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_and_conditional() {
        let mut ram = Ram::new(0x1000);
        let all =
            parse("80000011 0042\n81000020 1234\nD0000011 0042\n80000012 0007\nD0000011 0041\n80000013 0007").unwrap();
        apply(&all, &mut ram, false, |_, _| {});
        assert_eq!(
            (ram.read8(0x11), ram.read16(0x20), ram.read8(0x12), ram.read8(0x13)),
            (0x42, 0x1234, 7, 0)
        );
        apply(
            &parse("50000302 0001 80000040 0005").unwrap(),
            &mut ram,
            false,
            |_, _| {},
        );
        assert_eq!([0x40, 0x42, 0x44, 0x46].map(|a| ram.read8(a)), [5, 6, 7, 0]);
        assert!(parse("hello").is_err() && parse("80000011").is_err());
    }
}
