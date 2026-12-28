//! Shift-JIS, as save titles use it: mostly full-width letters, which read
//! better as plain ones, else Japanese.

/// Decodes up to the first NUL; what is no character shows as "?".
pub fn decode(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    // A title cut in the middle of a character: without it.
    let text = characters(&bytes[..end]);
    text.trim_end_matches('\u{fffd}').chars().map(plain).collect()
}

#[cfg(not(target_arch = "wasm32"))]
fn characters(bytes: &[u8]) -> String {
    let (text, _) = encoding_rs::SHIFT_JIS.decode_without_bom_handling(bytes);
    text.into_owned()
}

/// In a browser, by its own decoder: the same standard, without the tables
/// (170 KB).
#[cfg(target_arch = "wasm32")]
fn characters(bytes: &[u8]) -> String {
    use wasm_bindgen::prelude::*;
    #[wasm_bindgen]
    extern "C" {
        type TextDecoder;
        #[wasm_bindgen(constructor)]
        fn new(label: &str) -> TextDecoder;
        #[wasm_bindgen(method)]
        fn decode(this: &TextDecoder, bytes: &[u8]) -> String;
    }
    TextDecoder::new("shift_jis").decode(bytes)
}

/// Full-width ASCII, and the punctuation of its rows, as plain ASCII.
fn plain(c: char) -> char {
    match c {
        '\u{ff01}'..='\u{ff5e}' => char::from_u32(u32::from(c) - 0xfee0).unwrap_or(c),
        '\u{3000}' => ' ',
        '\u{2018}' | '\u{2019}' => '\'',
        '\u{201c}' | '\u{201d}' => '"',
        '\u{2010}' | '\u{2015}' | '\u{2212}' => '-',
        '\u{301c}' => '~',
        '\u{ffe5}' => '¥',
        '\u{fffd}' => '?',
        c => c,
    }
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn full_width_and_kana() {
        // "ＴＥＫＫＥＮ３" then "ゲーム" in katakana, "てす" in hiragana.
        let bytes = [
            0x82, 0x73, 0x82, 0x64, 0x82, 0x6a, 0x82, 0x6a, 0x82, 0x64, 0x82, 0x6d, 0x82, 0x52, 0x81, 0x40, 0x83, 0x51,
            0x81, 0x5b, 0x83, 0x80, 0x82, 0xc4, 0x82, 0xb7, 0, 0x41,
        ];
        assert_eq!(decode(&bytes), "TEKKEN3 ゲームてす");
        assert_eq!(decode(b"Plain\0junk"), "Plain");
        // Punctuation, half-width katakana, stars.
        assert_eq!(
            decode(&[0x81, 0x49, 0x81, 0x7c, 0x81, 0x66, 0xb1, 0x81, 0x99, 0x81, 0x9a]),
            "!-'ｱ☆★"
        );
    }

    #[test]
    fn kanji() {
        // "設定" (settings), then the first kanji of the table.
        assert_eq!(decode(&[0x90, 0xdd, 0x92, 0xe8, 0x88, 0x9f]), "設定亜");
        // No character; and one cut at the end.
        assert_eq!(decode(&[0x41, 0xfd, 0x42]), "A?B");
        assert_eq!(decode(&[0x41, 0x90]), "A");
    }
}
