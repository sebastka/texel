//! Replays a PCSX2 GS dump in our software GS, to compare our drawing with
//! PCSX2's on the same input: the frame's GS state (registers, the 4 MiB of
//! local memory, the display registers) and every GIF packet after it.
//!
//!   cargo run --release -p texel-ps2 --example gsdump -- DUMP.gs [OUT]
//!
//! DUMP.gs uncompressed (`zstd -d` a .gs.zst, `xz -d` a .gs.xz). Writes each
//! displayed frame to OUT/frame-NNN.ppm (OUT: the current directory), and
//! the dump's own screenshot, when it has one, to OUT/pcsx2.ppm.
//!
//! Environment:
//! - DRAWS=from,to: after each of those primitives (counted from 0 since the
//!   dump's start), the frame buffer FRAME_1 draws to (within SCISSOR_1) as
//!   OUT/draw-NNNNNN.ppm, its depth buffer as OUT/draw-NNNNNN-z.pgm (the
//!   upper byte of a 16-bit depth, or bits 8-15 of a 24- or 32-bit one).
//! - CLUT=bp (hex): at each vsync, the 16 × 16 CT32 pixels there (a
//!   256-entry palette as stored, CSM1), alpha first.
//! - PALETTE=tex0 (hex): at the first primitive of each frame drawn with
//!   that TEX0_1, the CLUT the GS holds (256 entries).
//! - TRANSFERS=1: the transfers as they start (direction; destination
//!   base, width, format, x, y; width, height), after how many primitives.
//! - VRAM=path: the dump's local memory at its start, as stored (4 MiB).
//! - TEXSNAP=tex0 (hex): that texture as the first draw with it samples
//!   it (level 0, CLUT applied), to OUT/texsnap.ppm.
//! - CMDS=1: prints each primitive with PRIM, FRAME_1, ZBUF_1, TEST_1,
//!   ALPHA_1, TEX0_1 and its last vertex's XYZ2 and RGBAQ.
//!
//! The format (PCSX2's GSDump.h): 0xFFFFFFFF, a header's size, the header
//! (state version and size, serial, CRC, screenshot), the GS state
//! (`GSState::Freeze`, version 9 here), 8 KiB of privileged registers, then
//! packets: 0 a transfer (path, size, data), 1 a vsync (field), 2 a FIFO
//! read (size), 3 the privileged registers again.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use texel_ps2::gif::Gif;
use texel_ps2::gs::{Gs, mem, reg};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let Some(file) = args.get(1) else {
        eprintln!("usage: gsdump DUMP.gs [OUT]");
        std::process::exit(2);
    };
    let out = PathBuf::from(args.get(2).map_or(".", String::as_str));
    std::fs::create_dir_all(&out)?;
    let data = std::fs::read(file)?;
    if data.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) || data.starts_with(&[0xFD, b'7', b'z']) {
        return Err("compressed dump: zstd -d or xz -d it first".into());
    }
    let mut r = Reader { data: &data, at: 0 };

    if r.u32()? != 0xFFFF_FFFF {
        return Err("not a dump in PCSX2's current format (no 0xFFFFFFFF first)".into());
    }
    let header_size = r.u32()? as usize;
    let header = r.bytes(header_size)?;
    let h = |i: usize| u32::from_le_bytes(header[i * 4..i * 4 + 4].try_into().unwrap());
    let (version, state_size) = (h(0), h(1) as usize);
    let (serial_offset, serial_size, crc) = (h(2) as usize, h(3) as usize, h(4));
    let (shot_w, shot_h, shot_offset, shot_size) = (h(5) as usize, h(6) as usize, h(7) as usize, h(8) as usize);
    let serial = String::from_utf8_lossy(&header[serial_offset..serial_offset + serial_size]);
    println!("{file}: {serial}, CRC {crc:08X}, state version {version}");
    if version != 9 {
        return Err(format!("state version {version}: only 9 is read").into());
    }
    if shot_size == shot_w * shot_h * 4 && shot_size > 0 {
        let px = &header[shot_offset..shot_offset + shot_size];
        write_ppm(&out.join("pcsx2.ppm"), shot_w, shot_h, px)?;
    }

    let state = r.bytes(state_size)?;
    let mut gs = Gs::default();
    load_state(&mut gs, state)?;
    gs.tex_snap = std::env::var("TEXSNAP")
        .ok()
        .and_then(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok())
        .map(|t| (t, None));
    let privileged = r.bytes(8192)?;
    load_privileged(&mut gs, privileged);

    let draws = std::env::var("DRAWS").ok().and_then(|v| {
        let (a, b) = v.split_once(',')?;
        Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?))
    });
    let cmds = std::env::var("CMDS").is_ok();
    let palette = std::env::var("PALETTE")
        .ok()
        .and_then(|v| u64::from_str_radix(&v, 16).ok());
    let mut palette_shown = false;
    let clut = std::env::var("CLUT")
        .ok()
        .and_then(|v| u32::from_str_radix(&v, 16).ok());
    let stdout = std::io::stdout();
    let mut log = std::io::BufWriter::new(stdout.lock());

    if let Some(bp) = clut {
        writeln!(log, "start: CT32 at {bp:#x}:")?;
        for y in 0..16 {
            let row: Vec<String> = (0..16)
                .map(|x| format!("{:08x}", gs.mem.read(mem::psm::CT32, bp, 1, x, y)))
                .collect();
            writeln!(log, "  {}", row.join(" "))?;
        }
    }
    if std::env::var("TRANSFERS").is_ok() {
        gs.transfer_log = Some(Vec::new());
    }
    let mut gif = Gif::default();
    let mut uploaded: Option<(u32, u32)> = None;
    let mut frame = 0;
    let mut packets = 0;
    let mut rgba = Vec::new();
    while r.at < r.data.len() {
        match r.u8()? {
            0 => {
                let path = r.u8()?;
                let size = r.u32()? as usize;
                let bytes = r.bytes(size)?;
                // Path1Old (0), Path2 (1), Path3 (2), Path1New (3): PCSX2's
                // GS thread sends every packet through Path1New since its
                // multithreaded GS, whole packets each (the boot example's
                // dumps use all three).
                let path = match path {
                    1 => 1,
                    2 => 2,
                    _ => 0,
                };
                for q in bytes.as_chunks::<16>().0 {
                    let before = gs.drawn;
                    let logged = gs.transfer_log.as_ref().map_or(0, Vec::len);
                    gif.write(path, u128::from_le_bytes(*q), &mut gs);
                    if gs.drawn != before
                        && let Some((bp, psm)) = uploaded.take()
                    {
                        let row: Vec<String> = (0..8)
                            .map(|x| format!("{:08x}", gs.mem.read(psm, bp, 1, x, 0)))
                            .collect();
                        writeln!(log, "  at {bp:#x} at the next primitive: {}", row.join(" "))?;
                    }
                    if let Some(t) = gs.transfer_log.as_ref().and_then(|l| l.get(logged)) {
                        uploaded = Some((t[1], t[3]));
                        writeln!(
                            log,
                            "{}: path {} transfer {} to {:#x} bw {} psm {:#x} at ({}, {}) {}x{}",
                            gs.drawn,
                            path + 1,
                            t[0],
                            t[1],
                            t[2],
                            t[3],
                            t[4],
                            t[5],
                            t[6],
                            t[7]
                        )?;
                    }
                    if gs.drawn != before {
                        let n = gs.drawn - 1;
                        if cmds {
                            print_draw(&mut log, n, path, &gs)?;
                        }
                        if palette == Some(gs.regs[usize::from(reg::TEX0_1)]) && !palette_shown {
                            palette_shown = true;
                            writeln!(log, "primitive {n}, frame {frame}: CLUT")?;
                            for row in gs.clut().chunks(16) {
                                let row: Vec<String> = row.iter().map(|c| format!("{c:08x}")).collect();
                                writeln!(log, "  {}", row.join(" "))?;
                            }
                        }
                        if let Some((a, b)) = draws
                            && (a..=b).contains(&n)
                        {
                            dump_target(&gs, &out, n)?;
                        }
                    }
                }
                packets += 1;
            }
            1 => {
                let _field = r.u8()?;
                gs.vblank();
                palette_shown = false;
                if cmds {
                    writeln!(log, "vsync {frame}")?;
                }
                if let Some(bp) = clut {
                    writeln!(log, "vsync {frame}: CT32 at {bp:#x}:")?;
                    for y in 0..16 {
                        let row: Vec<String> = (0..16)
                            .map(|x| format!("{:08x}", gs.mem.read(mem::psm::CT32, bp, 1, x, y)))
                            .collect();
                        writeln!(log, "  {}", row.join(" "))?;
                    }
                }
                let (w, h) = gs.display(&mut rgba);
                if w > 0 {
                    write_ppm(&out.join(format!("frame-{frame:03}.ppm")), w, h, &rgba)?;
                }
                frame += 1;
            }
            2 => {
                let _size = r.u32()?;
            }
            3 => {
                let p = r.bytes(8192)?;
                load_privileged(&mut gs, p);
            }
            id => return Err(format!("unknown packet {id} at byte {}", r.at - 1).into()),
        }
    }
    log.flush()?;
    if let Some((_, Some((w, h, texels)))) = &gs.tex_snap {
        let px: Vec<u8> = texels.iter().flat_map(|t| t.to_le_bytes()).collect();
        write_ppm(&out.join("texsnap.ppm"), *w as usize, *h as usize, &px)?;
    }
    println!(
        "{packets} transfers, {frame} vsyncs, {} primitives; frames in {}",
        gs.drawn,
        out.display()
    );
    Ok(())
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.data.len());
        let end = end.ok_or_else(|| format!("truncated at byte {} (wanted {n} more)", self.at))?;
        let b = &self.data[self.at..end];
        self.at = end;
        Ok(b)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.bytes(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
    }
}

/// `GSState::Freeze`'s layout, version 9: the registers (8 bytes each),
/// the transfer's state, the local memory, the GIF paths' tags and Q.
fn load_state(gs: &mut Gs, s: &[u8]) -> Result<(), String> {
    const VRAM: usize = mem::MEM_SIZE;
    let mut r = Reader { data: s, at: 4 };
    let next = |r: &mut Reader| -> Result<u64, String> { Ok(u64::from_le_bytes(r.bytes(8)?.try_into().unwrap())) };
    // The order Freeze writes them in.
    let env: [u8; 15] = [
        reg::PRIM,
        reg::PRMODECONT,
        reg::TEXCLUT,
        0x22, // SCANMSK
        reg::TEXA,
        reg::FOGCOL,
        0x44, // DIMX
        reg::DTHE,
        reg::COLCLAMP,
        reg::PABE,
        reg::BITBLTBUF,
        reg::TRXDIR,
        reg::TRXPOS,
        reg::TRXREG,
        0xFF, // TRXREG again (obsolete)
    ];
    let mut regs = Vec::new();
    for a in env {
        regs.push((a, next(&mut r)?));
    }
    // Per context: XYOFFSET, TEX0, TEX1, CLAMP, MIPTBP1, MIPTBP2, SCISSOR,
    // ALPHA, TEST, FBA, FRAME, ZBUF (context 2 one address up).
    let ctx: [u8; 12] = [0x18, 0x06, 0x14, 0x08, 0x34, 0x36, 0x40, 0x42, 0x47, 0x4A, 0x4C, 0x4E];
    for i in 0..2 {
        for a in ctx {
            regs.push((a + i, next(&mut r)?));
        }
    }
    // The vertex's RGBAQ and ST (8 bytes each), UV and FOG (4 bytes each:
    // GSVertex keeps UV's low word and FOG's F alone), XYZ (8 bytes).
    regs.push((reg::RGBAQ, next(&mut r)?));
    regs.push((reg::ST, next(&mut r)?));
    regs.push((reg::UV, u64::from(r.u32()?)));
    regs.push((reg::FOG, u64::from(r.u32()?) << 56));
    regs.push((reg::XYZ2, next(&mut r)?));
    r.at += 8; // obsolete
    // Then the transfer's state (x, y, w, h; BITBLTBUF, TRXPOS, TRXREG; a
    // rectangle; start, end, total; a byte), the local memory, and the
    // paths' 4 × (16-byte tag + 4-byte register) and Q
    // (4 bytes).
    let vram_at = r.at + 16 + 24 + 16 + 12 + 1;
    if s.len() != vram_at + VRAM + 4 * (16 + 4) + 4 {
        return Err(format!("state of {} bytes: not version 9's size", s.len()));
    }
    for (w, b) in gs
        .mem
        .words
        .iter_mut()
        .zip(s[vram_at..vram_at + VRAM].as_chunks::<4>().0)
    {
        *w = u32::from_le_bytes(*b);
    }
    if let Ok(path) = std::env::var("VRAM") {
        std::fs::write(path, &s[vram_at..vram_at + VRAM]).map_err(|e| e.to_string())?;
    }
    // Registers after the memory, so TEX0's CLUT loads read it. Not TRXDIR
    // (it would start a transfer) nor XYZ2 (it would draw).
    for (a, v) in regs {
        match a {
            0xFF => {}
            reg::TRXDIR | reg::XYZ2 => gs.regs[usize::from(a)] = v,
            _ => gs.write_reg(a, v),
        }
    }
    Ok(())
}

/// The privileged registers' 8 KiB as PCSX2 keeps them (PMODE to BGCOLOR
/// every 16 bytes from 0, CSR and the rest from 0x1000): the display ones.
fn load_privileged(gs: &mut Gs, p: &[u8]) {
    for off in (0..0xF0).step_by(16) {
        let v = u64::from_le_bytes(p[off..off + 8].try_into().unwrap());
        gs.write64(off as u32, v);
    }
    let imr = u64::from_le_bytes(p[0x1010..0x1018].try_into().unwrap());
    gs.write64(0x1010, imr);
}

/// FRAME_1's buffer within SCISSOR_1, and ZBUF_1's, after primitive `n`.
fn dump_target(gs: &Gs, out: &Path, n: u64) -> std::io::Result<()> {
    let f = |v: u64, lo: u32, bits: u32| ((v >> lo) & ((1 << bits) - 1)) as u32;
    let frame = gs.regs[usize::from(reg::FRAME_1)];
    let zbuf = gs.regs[usize::from(reg::ZBUF_1)];
    let sc = gs.regs[usize::from(reg::SCISSOR_1)];
    let (x1, y1) = (f(sc, 16, 11), f(sc, 48, 11));
    let (w, h) = (x1 as usize + 1, y1 as usize + 1);
    let (fbp, fbw, fpsm) = (f(frame, 0, 9) * 32, f(frame, 16, 6), f(frame, 24, 6));
    let (zbp, zpsm) = (f(zbuf, 0, 9) * 32, f(zbuf, 24, 4) | 0x30);
    let mut rgba = Vec::with_capacity(w * h * 4);
    let mut z = Vec::with_capacity(w * h);
    for y in 0..h as u32 {
        for x in 0..w as u32 {
            let c = gs.mem.read(fpsm, fbp, fbw, x, y);
            let c = if mem::bits(fpsm) == 16 {
                let e = |v: u32| ((v & 31) << 3) as u8;
                [e(c), e(c >> 5), e(c >> 10), 255]
            } else {
                [c as u8, (c >> 8) as u8, (c >> 16) as u8, 255]
            };
            rgba.extend_from_slice(&c);
            let d = gs.mem.read(zpsm, zbp, fbw, x, y);
            z.push((d >> 8) as u8);
        }
    }
    write_ppm(&out.join(format!("draw-{n:06}.ppm")), w, h, &rgba)?;
    let mut pgm = format!("P5\n{w} {h}\n255\n").into_bytes();
    pgm.extend_from_slice(&z);
    std::fs::write(out.join(format!("draw-{n:06}-z.pgm")), pgm)
}

fn print_draw(log: &mut impl std::io::Write, n: u64, path: usize, gs: &Gs) -> std::io::Result<()> {
    let g = |a: u8| gs.regs[usize::from(a)];
    writeln!(
        log,
        "{n}: PRIM {:x} path {} FRAME {:x} ZBUF {:x} TEST {:x} ALPHA {:x} TEX0 {:x} XYZ {:x} RGBAQ {:x}",
        g(reg::PRIM),
        path + 1,
        g(reg::FRAME_1),
        g(reg::ZBUF_1),
        g(reg::TEST_1),
        g(reg::ALPHA_1),
        g(reg::TEX0_1),
        g(reg::XYZ2),
        g(reg::RGBAQ)
    )
}

/// Writes RGBA pixels as a binary PPM.
fn write_ppm(path: &Path, w: usize, h: usize, rgba: &[u8]) -> std::io::Result<()> {
    let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
    for px in rgba.as_chunks::<4>().0 {
        out.extend_from_slice(&px[..3]);
    }
    std::fs::write(path, out)
}
