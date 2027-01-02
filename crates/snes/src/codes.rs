//! Cheat codes: Pro Action Replay's, an address and a value, and Game
//! Genie's, the same in disguise.

/// A byte held at an address: in the console's memory, or the cartridge's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Code {
    pub at: u32,
    pub value: u8,
}

/// The digits as Game Genie writes them.
const LETTERS: &[u8; 16] = b"DF4709156BC8A23E";

/// The codes in a text: `7E0DBE63` (or `7E0DBE:63`), `DD64-6DAD`, several
/// with `+`, spaces or new lines between.
pub fn parse(text: &str) -> Result<Vec<Code>, String> {
    let parts: Vec<&str> = text
        .split(|c: char| c == '+' || c == ',' || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return Err("no code".to_owned());
    }
    parts.into_iter().map(one).collect()
}

fn one(text: &str) -> Result<Code, String> {
    let unknown =
        || format!("“{text}” is neither a Pro Action Replay code (7E0DBE63) nor a Game Genie one (DD64-6DAD)");
    let digits: String = text.chars().filter(|c| !matches!(c, '-' | ':' | '=')).collect();
    if digits.len() != 8 || !digits.is_ascii() {
        return Err(unknown());
    }
    if text.as_bytes().get(4) != Some(&b'-') {
        let v = u32::from_str_radix(&digits, 16).map_err(|_| unknown())?;
        return Ok(Code {
            at: v >> 8,
            value: v as u8,
        });
    }
    let v = digits.to_ascii_uppercase().bytes().try_fold(0u32, |v, c| {
        let digit = LETTERS.iter().position(|l| *l == c)?;
        Some(v << 4 | digit as u32)
    });
    let v = v.ok_or_else(unknown)?;
    // Where each of the address's bits is, from the highest.
    const ORDER: [u8; 24] = [
        13, 12, 11, 10, 5, 4, 3, 2, 23, 22, 21, 20, 1, 0, 15, 14, 19, 18, 17, 16, 9, 8, 7, 6,
    ];
    let at = ORDER.iter().fold(0, |at, bit| at << 1 | v >> bit & 1);
    Ok(Code {
        at,
        value: (v >> 24) as u8,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_kinds() {
        let code = |at, value| Code { at, value };
        assert_eq!(parse("7E0DBE63"), Ok(vec![code(0x7E_0DBE, 0x63)]));
        assert_eq!(
            parse("7e0dbe:63 7E0019:02"),
            Ok(vec![code(0x7E_0DBE, 0x63), code(0x7E_0019, 2)])
        );
        assert_eq!(parse("DDDD-DDDD"), Ok(vec![code(0, 0)]));
        // A bit of each of the address's digits.
        assert_eq!(parse("EEDD-DD0D"), Ok(vec![code(1, 0xFF)]));
        assert!(parse("7E0DBE").is_err());
        assert!(parse("").is_err());
        assert!(parse("GGGG-GGGG").is_err());
    }
}
