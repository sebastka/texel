//! Motion Decoder: run-length decoding, inverse DCT and YUV to RGB for the
//! macroblocks of FMVs and compressed pictures.

use std::collections::VecDeque;

const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21,
    28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54,
    47, 55, 62, 63,
];

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Command {
    None,
    Decode,
    SetQuant { color: bool },
    SetScale,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Mdec {
    command: Command,
    /// Words still expected for the current command.
    remaining: u32,
    input: Vec<u32>,
    output: VecDeque<u32>,
    depth: u32,
    signed: bool,
    set_bit15: bool,
    #[serde(with = "serde_big_array::BigArray")]
    quant_luma: [u8; 64],
    #[serde(with = "serde_big_array::BigArray")]
    quant_chroma: [u8; 64],
    #[serde(with = "serde_big_array::BigArray")]
    scale: [i16; 64],
    dma_in: bool,
    dma_out: bool,
    /// A decode's input as halfwords, kept for the next (not saved).
    #[serde(skip)]
    halfwords: Vec<u16>,
}

impl Default for Mdec {
    fn default() -> Self {
        Self::new()
    }
}

impl Mdec {
    pub fn new() -> Self {
        Self {
            command: Command::None,
            remaining: 0,
            input: Vec::new(),
            output: VecDeque::new(),
            depth: 0,
            signed: false,
            set_bit15: false,
            quant_luma: [1; 64],
            quant_chroma: [1; 64],
            scale: [0; 64],
            dma_in: false,
            dma_out: false,
            halfwords: Vec::new(),
        }
    }

    pub fn status(&self) -> u32 {
        let mut s = 0;
        s |= u32::from(self.output.is_empty()) << 31;
        s |= u32::from(self.remaining > 0) << 29;
        s |= u32::from(self.dma_in && self.remaining > 0) << 28;
        s |= u32::from(self.dma_out && !self.output.is_empty()) << 27;
        s |= self.depth << 25;
        s |= u32::from(self.signed) << 24;
        s |= u32::from(self.set_bit15) << 23;
        s |= self.remaining.wrapping_sub(1) & 0xffff;
        s
    }

    pub fn write_control(&mut self, v: u32) {
        if v & 0x8000_0000 != 0 {
            self.command = Command::None;
            self.remaining = 0;
            self.input.clear();
            self.output.clear();
        }
        self.dma_in = v & 0x4000_0000 != 0;
        self.dma_out = v & 0x2000_0000 != 0;
    }

    pub fn output_ready(&self) -> bool {
        !self.output.is_empty()
    }

    pub fn read_data(&mut self) -> u32 {
        self.output.pop_front().unwrap_or(0)
    }

    pub fn write_command(&mut self, v: u32) {
        if self.remaining > 0 {
            self.input.push(v);
            self.remaining -= 1;
            if self.remaining == 0 {
                self.run();
            }
            return;
        }
        self.input.clear();
        self.depth = (v >> 27) & 3;
        self.signed = v & (1 << 26) != 0;
        self.set_bit15 = v & (1 << 25) != 0;
        (self.command, self.remaining) = match v >> 29 {
            1 => (Command::Decode, v & 0xffff),
            2 => (
                Command::SetQuant { color: v & 1 != 0 },
                if v & 1 != 0 { 32 } else { 16 },
            ),
            3 => (Command::SetScale, 32),
            _ => (Command::None, 0),
        };
    }

    fn run(&mut self) {
        let byte = |i: usize| self.input[i / 4].to_le_bytes()[i % 4];
        match self.command {
            Command::SetQuant { color } => {
                let (luma, chroma) = (std::array::from_fn(byte), std::array::from_fn(|i| byte(64 + i)));
                self.quant_luma = luma;
                if color {
                    self.quant_chroma = chroma;
                }
            }
            Command::SetScale => {
                self.scale = std::array::from_fn(|i| (self.input[i / 2] >> (16 * (i % 2))) as i16);
            }
            Command::Decode => {
                let mut halfwords = std::mem::take(&mut self.halfwords);
                halfwords.clear();
                halfwords.extend(self.input.iter().flat_map(|&w| [w as u16, (w >> 16) as u16]));
                self.decode(&halfwords);
                self.halfwords = halfwords;
            }
            Command::None => {}
        }
        self.command = Command::None;
    }

    fn decode(&mut self, halfwords: &[u16]) {
        let mut pos = 0;
        let color = self.depth >= 2;
        loop {
            if color {
                let mut blocks = [[0i32; 64]; 6];
                for (b, block) in blocks.iter_mut().enumerate() {
                    let qt = if b < 2 { self.quant_chroma } else { self.quant_luma };
                    if !self.decode_block(halfwords, &mut pos, block, &qt) {
                        return;
                    }
                }
                self.emit_color(&blocks);
            } else {
                let mut block = [0i32; 64];
                let qt = self.quant_luma;
                if !self.decode_block(halfwords, &mut pos, &mut block, &qt) {
                    return;
                }
                self.emit_mono(&block);
            }
        }
    }

    /// Run-length decodes and transforms one 8x8 block. Returns `false`
    /// when the input is exhausted.
    fn decode_block(&self, input: &[u16], pos: &mut usize, block: &mut [i32; 64], qt: &[u8; 64]) -> bool {
        let next = |pos: &mut usize| -> Option<u16> {
            let v = input.get(*pos).copied();
            *pos += 1;
            v
        };
        let mut n = loop {
            match next(pos) {
                Some(0xfe00) => continue,
                Some(v) => break v,
                None => return false,
            }
        };
        *block = [0; 64];
        let q_scale = i32::from((n >> 10) & 0x3f);
        let signed10 = |v: u16| i32::from(((v & 0x3ff) << 6) as i16 >> 6);
        let mut k = 0usize;
        let mut val = signed10(n) * i32::from(qt[0]);
        loop {
            if q_scale == 0 {
                val = signed10(n) * 2;
            }
            val = val.clamp(-0x400, 0x3ff);
            if q_scale > 0 {
                block[ZIGZAG[k]] = val;
            } else {
                block[k] = val;
            }
            n = match next(pos) {
                Some(v) => v,
                None => break,
            };
            k += usize::from((n >> 10) & 0x3f) + 1;
            if k > 63 {
                break;
            }
            val = (signed10(n) * i32::from(qt[k]) * q_scale + 4) / 8;
        }
        self.idct(block);
        true
    }

    /// The two passes of the inverse transform, each over the inputs that
    /// are not zero (most are, after quantisation): the same sums.
    fn idct(&self, block: &mut [i32; 64]) {
        // Pass one: column y of the input, rounded for pass two.
        let mut tmp = [0i64; 64];
        for y in 0..8 {
            let column: [i64; 8] = std::array::from_fn(|z| i64::from(block[y + z * 8]));
            if column.iter().all(|&v| v == 0) {
                continue;
            }
            for x in 0..8 {
                let sum: i64 = (0..8)
                    .filter(|&z| column[z] != 0)
                    .map(|z| column[z] * i64::from(self.scale[x + z * 8]))
                    .sum();
                tmp[x + y * 8] = (sum + 0x4000) >> 15;
            }
        }
        for y in 0..8 {
            let column: [i64; 8] = std::array::from_fn(|z| tmp[y + z * 8]);
            for x in 0..8 {
                let sum: i64 = (0..8)
                    .filter(|&z| column[z] != 0)
                    .map(|z| column[z] * i64::from(self.scale[x + z * 8]))
                    .sum();
                block[x + y * 8] = ((sum + 0x1_0000) >> 17) as i32;
            }
        }
    }

    fn emit_color(&mut self, blocks: &[[i32; 64]; 6]) {
        let (cr, cb) = (&blocks[0], &blocks[1]);
        // Each chroma sample's terms, once for its four pixels.
        let chroma: [[f64; 4]; 64] = std::array::from_fn(|c| {
            let (r, b) = (f64::from(cr[c]), f64::from(cb[c]));
            [1.402 * r, 0.3437 * b, 0.7143 * r, 1.772 * b]
        });
        let mut pixels = [[0u8; 3]; 256];
        let conv = |v: f64| -> u8 {
            let v = (v.round() as i32).clamp(-128, 127);
            if self.signed { v as u8 } else { (v + 128) as u8 }
        };
        for (yb, yblock) in blocks[2..].iter().enumerate() {
            let (ox, oy) = ((yb & 1) * 8, (yb >> 1) * 8);
            for y in 0..8 {
                for x in 0..8 {
                    let (px, py) = (ox + x, oy + y);
                    let [r, gb, gr, b] = chroma[(px / 2) + (py / 2) * 8];
                    let l = f64::from(yblock[x + y * 8]);
                    pixels[px + py * 16] = [conv(l + r), conv(l - gb - gr), conv(l + b)];
                }
            }
        }
        if self.depth == 2 {
            let bytes = pixels.as_flattened();
            for w in bytes.as_chunks::<4>().0 {
                self.output.push_back(u32::from_le_bytes(*w));
            }
        } else {
            let bit15 = u16::from(self.set_bit15) << 15;
            let to15 = |p: &[u8; 3]| -> u16 {
                // Signed output is converted back to unsigned for 15-bit.
                let f = |c: u8| u16::from(if self.signed { c ^ 0x80 } else { c } >> 3);
                f(p[0]) | (f(p[1]) << 5) | (f(p[2]) << 10) | bit15
            };
            for pair in pixels.as_chunks::<2>().0 {
                self.output
                    .push_back(u32::from(to15(&pair[0])) | (u32::from(to15(&pair[1])) << 16));
            }
        }
    }

    fn emit_mono(&mut self, block: &[i32; 64]) {
        let px: [u8; 64] = block.map(|v| {
            let v = v.clamp(-128, 127);
            if self.signed { v as u8 } else { (v + 128) as u8 }
        });
        if self.depth == 1 {
            for w in px.as_chunks::<4>().0 {
                self.output.push_back(u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
            }
        } else {
            for w in px.as_chunks::<8>().0 {
                let mut v = 0u32;
                for (i, p) in w.iter().enumerate() {
                    v |= u32::from(p >> 4) << (i * 4);
                }
                self.output.push_back(v);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The straightforward transform and colour conversion, as first
    /// written: what the faster ones must give.
    fn idct_plain(scale: &[i16; 64], block: &mut [i32; 64]) {
        let mut tmp = [0i64; 64];
        for x in 0..8 {
            for y in 0..8 {
                tmp[x + y * 8] = (0..8)
                    .map(|z| i64::from(block[y + z * 8]) * i64::from(scale[x + z * 8]))
                    .sum();
            }
        }
        for x in 0..8 {
            for y in 0..8 {
                let sum: i64 = (0..8)
                    .map(|z| ((tmp[y + z * 8] + 0x4000) >> 15) * i64::from(scale[x + z * 8]))
                    .sum();
                block[x + y * 8] = ((sum + 0x1_0000) >> 17) as i32;
            }
        }
    }

    fn color_plain(blocks: &[[i32; 64]; 6], signed: bool) -> [[u8; 3]; 256] {
        let (cr, cb) = (&blocks[0], &blocks[1]);
        let mut pixels = [[0u8; 3]; 256];
        for (yb, yblock) in blocks[2..].iter().enumerate() {
            let (ox, oy) = ((yb & 1) * 8, (yb >> 1) * 8);
            for y in 0..8 {
                for x in 0..8 {
                    let (px, py) = (ox + x, oy + y);
                    let c = (px / 2) + (py / 2) * 8;
                    let (r, b) = (f64::from(cr[c]), f64::from(cb[c]));
                    let l = f64::from(yblock[x + y * 8]);
                    let conv = |v: f64| -> u8 {
                        let v = (v.round() as i32).clamp(-128, 127);
                        if signed { v as u8 } else { (v + 128) as u8 }
                    };
                    pixels[px + py * 16] = [
                        conv(l + 1.402 * r),
                        conv(l - 0.3437 * b - 0.7143 * r),
                        conv(l + 1.772 * b),
                    ];
                }
            }
        }
        pixels
    }

    /// Pseudo-random numbers (xorshift), the same every run.
    fn numbers(mut s: u32) -> impl FnMut() -> u32 {
        move || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s
        }
    }

    #[test]
    fn the_transform_is_the_plain_one() {
        let mut next = numbers(0x1234_5678);
        let mut mdec = Mdec::new();
        for round in 0..2000 {
            mdec.scale = std::array::from_fn(|_| next() as i16);
            // Mostly zeros, as after quantisation; some full blocks.
            let every = [1, 3, 9, 40][round % 4];
            let block: [i32; 64] = std::array::from_fn(|_| {
                if next().is_multiple_of(every) {
                    (next() % 0x800) as i32 - 0x400
                } else {
                    0
                }
            });
            let (mut fast, mut plain) = (block, block);
            mdec.idct(&mut fast);
            idct_plain(&mdec.scale, &mut plain);
            assert_eq!(fast, plain, "round {round}");
        }
    }

    #[test]
    fn colours_are_the_plain_ones() {
        let mut next = numbers(0x9abc_def0);
        for round in 0..500 {
            let blocks: [[i32; 64]; 6] = std::array::from_fn(|_| std::array::from_fn(|_| (next() % 600) as i32 - 300));
            for (depth, signed) in [(2, false), (2, true), (3, false), (3, true)] {
                let mut mdec = Mdec::new();
                mdec.depth = depth;
                mdec.signed = signed;
                mdec.emit_color(&blocks);
                let pixels = color_plain(&blocks, signed);
                let expected: Vec<u32> = if depth == 2 {
                    pixels
                        .as_flattened()
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|w| u32::from_le_bytes(*w))
                        .collect()
                } else {
                    let to15 = |p: &[u8; 3]| {
                        let f = |c: u8| u32::from(if signed { c ^ 0x80 } else { c } >> 3);
                        f(p[0]) | (f(p[1]) << 5) | (f(p[2]) << 10)
                    };
                    pixels
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|p| to15(&p[0]) | (to15(&p[1]) << 16))
                        .collect()
                };
                assert_eq!(
                    mdec.output.iter().copied().collect::<Vec<_>>(),
                    expected,
                    "round {round}, depth {depth}"
                );
            }
        }
    }

    #[test]
    fn quantisation_and_scale_tables_load() {
        let mut mdec = Mdec::new();
        // Both quantisation tables: bytes 0.. then 64...
        mdec.write_command(0x4000_0001);
        for w in 0..32u32 {
            let b = 4 * w;
            mdec.write_command(b | ((b + 1) << 8) | ((b + 2) << 16) | ((b + 3) << 24));
        }
        assert_eq!(mdec.quant_luma, std::array::from_fn(|i| i as u8));
        assert_eq!(mdec.quant_chroma, std::array::from_fn(|i| (64 + i) as u8));
        // The scale table: signed halfwords, low first.
        mdec.write_command(0x6000_0000);
        for w in 0..32u32 {
            mdec.write_command((2 * w) | ((0x8000 + 2 * w + 1) << 16));
        }
        assert_eq!(
            mdec.scale,
            std::array::from_fn(|i| if i % 2 == 0 {
                i as i16
            } else {
                (0x8000 + i as u32) as u16 as i16
            })
        );
    }
}
