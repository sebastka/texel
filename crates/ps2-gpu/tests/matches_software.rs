//! The GPU GS draws what the software GS draws: each test drives the
//! software GS in `Both` mode, replays its commands on the GPU, and compares
//! the whole GS memory. Without a GPU adapter, the tests pass and say so.

use texel_ps2::gif::Gif;
use texel_ps2::gs::mem::psm;
use texel_ps2::gs::{Command, Gs, Rendering, reg};
use texel_ps2_gpu::GpuGs;

/// A 64×64 CT32 frame at page 0, no depth test, scissor over it all.
fn gs() -> Gs {
    let mut gs = Gs::default();
    gs.rendering = Rendering::Both;
    gs.write_reg(reg::FRAME_1, 1 << 16);
    gs.write_reg(reg::SCISSOR_1, (63 << 16) | (63 << 48));
    gs.write_reg(reg::TEST_1, 0);
    gs.write_reg(reg::PRMODECONT, 1);
    gs
}

fn xyz(x: u32, y: u32) -> u64 {
    u64::from(x * 16) | (u64::from(y * 16) << 16)
}

fn uv(u: u32, v: u32) -> u64 {
    u64::from(u * 16) | (u64::from(v * 16) << 16)
}

/// Uploads `data` (64-bit words) as a `w`×`h` image of `format` at block
/// `bp`, 64 pixels wide.
fn upload(gs: &mut Gs, bp: u64, format: u32, w: u64, h: u64, data: &[u64]) {
    gs.write_reg(reg::BITBLTBUF, (bp << 32) | (1 << 48) | (u64::from(format) << 56));
    gs.write_reg(reg::TRXPOS, 0);
    gs.write_reg(reg::TRXREG, w | (h << 32));
    gs.write_reg(reg::TRXDIR, 0);
    for &d in data {
        gs.write_reg(reg::HWREG, d);
    }
}

/// Replays the software GS's commands on the GPU and compares memories; the
/// batches it took (none without a GPU).
fn check(mut gs: Gs) -> u64 {
    let mut gpu = match GpuGs::new_blocking() {
        Ok(gpu) => gpu,
        Err(e) => {
            eprintln!("skipped: {e}");
            return 0;
        }
    };
    let recorded = gs.take_commands();
    gpu.submit(recorded.recorded());
    let vram = gpu.read_vram();
    let differ: Vec<usize> = (0..vram.len()).filter(|&i| vram[i] != gs.mem.words[i]).collect();
    let mut pages: Vec<usize> = differ.iter().map(|i| i / 2048).collect();
    pages.dedup();
    assert!(
        differ.is_empty(),
        "{} words differ, in pages {pages:?}, first at {:#x}: GPU {:#010x}, software {:#010x}",
        differ.len(),
        differ[0],
        vram[differ[0]],
        gs.mem.words[differ[0]]
    );
    gpu.batches
}

#[test]
fn flat_sprites_triangles_and_lines() {
    let mut gs = gs();
    gs.write_reg(reg::PRIM, 6);
    gs.write_reg(reg::RGBAQ, 0x8011_2233);
    gs.write_reg(reg::XYZ2, xyz(2, 2));
    gs.write_reg(reg::XYZ2, xyz(30, 14));
    gs.write_reg(reg::PRIM, 3);
    gs.write_reg(reg::RGBAQ, 0x80FF_0000);
    gs.write_reg(reg::XYZ2, xyz(10, 10));
    gs.write_reg(reg::XYZ2, xyz(10, 50));
    gs.write_reg(reg::XYZ2, xyz(60, 40));
    gs.write_reg(reg::PRIM, 1);
    gs.write_reg(reg::RGBAQ, 0x8000_FF00);
    gs.write_reg(reg::XYZ2, xyz(0, 63));
    gs.write_reg(reg::XYZ2, xyz(63, 0));
    check(gs);
}

#[test]
fn alpha_blending() {
    let mut gs = gs();
    gs.write_reg(reg::PRIM, 6);
    gs.write_reg(reg::RGBAQ, 0x8000_00C8);
    gs.write_reg(reg::XYZ2, xyz(0, 0));
    gs.write_reg(reg::XYZ2, xyz(32, 32));
    // (Cs - Cd) * As + Cd, over the first sprite and beyond.
    gs.write_reg(reg::ALPHA_1, 0b01_00_01_00);
    gs.write_reg(reg::PRIM, 6 | (1 << 6));
    gs.write_reg(reg::RGBAQ, 0x4030_6090);
    gs.write_reg(reg::XYZ2, xyz(16, 16));
    gs.write_reg(reg::XYZ2, xyz(48, 48));
    check(gs);
}

#[test]
fn textured_sprites() {
    let mut gs = gs();
    // An 8×8 CT32 texture at page 4, drawn 1:1 then stretched.
    let texels: Vec<u64> = (0..32u64)
        .map(|i| (0x8000_0000 | (i * 0x0102_0304)) | ((0x8000_0000 | (i * 0x0102_0304 + 0x10_2030)) << 32))
        .collect();
    upload(&mut gs, 128, psm::CT32, 8, 8, &texels);
    // TBP0 128, TBW 1, CT32, 8×8 (TW = TH = 3), TCC, decal.
    gs.write_reg(
        reg::TEX0_1,
        128 | (1 << 14) | (3 << 26) | (3 << 30) | (1 << 34) | (1 << 35),
    );
    // Sprite, textured (TME), UV coordinates (FST).
    gs.write_reg(reg::PRIM, 6 | (1 << 4) | (1 << 8));
    gs.write_reg(reg::UV, uv(0, 0));
    gs.write_reg(reg::XYZ2, xyz(0, 0));
    gs.write_reg(reg::UV, uv(8, 8));
    gs.write_reg(reg::XYZ2, xyz(8, 8));
    gs.write_reg(reg::UV, uv(0, 0));
    gs.write_reg(reg::XYZ2, xyz(16, 16));
    gs.write_reg(reg::UV, uv(8, 8));
    gs.write_reg(reg::XYZ2, xyz(48, 40));
    check(gs);
}

#[test]
fn paletted_texture() {
    let mut gs = gs();
    // A 256-colour CT32 palette at page 8, 16×16 entries.
    let clut: Vec<u64> = (0..128u64)
        .map(|i| (0x8000_0000 | (i * 0x0203_0405)) | ((0x8000_0000 | (i * 0x0203_0405 + 0x01_0101)) << 32))
        .collect();
    upload(&mut gs, 256, psm::CT32, 16, 16, &clut);
    // A 16×16 PSMT8 texture at page 12.
    let indices: Vec<u64> = (0..32u64)
        .map(|i| {
            u64::from_le_bytes(std::array::from_fn(|k| {
                (i as u8).wrapping_mul(8).wrapping_add((k as u8).wrapping_mul(37))
            }))
        })
        .collect();
    upload(&mut gs, 384, psm::T8, 16, 16, &indices);
    // TBP0 384, TBW 1, T8, 16×16, TCC, decal, CBP 256, CT32, load (CLD 1).
    let tex0 = 384
        | (1 << 14)
        | (u64::from(psm::T8) << 20)
        | (4 << 26)
        | (4 << 30)
        | (1 << 34)
        | (1 << 35)
        | (256 << 37)
        | (1 << 61);
    gs.write_reg(reg::TEX0_1, tex0);
    gs.write_reg(reg::PRIM, 6 | (1 << 4) | (1 << 8));
    gs.write_reg(reg::UV, uv(0, 0));
    gs.write_reg(reg::XYZ2, xyz(4, 4));
    gs.write_reg(reg::UV, uv(16, 16));
    gs.write_reg(reg::XYZ2, xyz(36, 36));
    check(gs);
}

/// Four CLUTs at pages 8 to 11, and a texture of every index at page 12.
fn four_cluts() -> Gs {
    let mut gs = gs();
    for k in 0..4 {
        upload(&mut gs, 256 + 32 * k, psm::CT32, 16, 16, &palette(k));
    }
    let indices: Vec<u64> = (0..32u64)
        .map(|i| u64::from_le_bytes(std::array::from_fn(|k| (8 * i) as u8 + k as u8)))
        .collect();
    upload(&mut gs, 384, psm::T8, 16, 16, &indices);
    gs
}

fn palette(k: u64) -> Vec<u64> {
    (0..128u64)
        .map(|i| 0x8000_0000_8000_0000 | ((i * 0x0002_0304 + k * 0x11_0000) << 32) | (i * 0x0003_0102 + k * 0x1100))
        .collect()
}

/// That texture as the sprite `n` of 8×8 (there is room for 64), with the
/// CLUT at page 8 + `k`: all its entries loaded, or 16 to `csa`.
fn clut_sprite(gs: &mut Gs, n: u32, k: u64, csa: Option<u64>) {
    let format = |f: u32| u64::from(f) << 20;
    let common = 384 | (1 << 14) | (4 << 26) | (4 << 30) | (1 << 34) | (1 << 35) | ((256 + 32 * k) << 37);
    if let Some(csa) = csa {
        gs.write_reg(reg::TEX0_1, common | format(psm::T4) | (csa << 56) | (1 << 61));
    }
    gs.write_reg(reg::TEX0_1, common | format(psm::T8) | (u64::from(csa.is_none()) << 61));
    let (x, y) = (n % 8 * 8, n / 8 * 8);
    gs.write_reg(reg::PRIM, 6 | (1 << 4) | (1 << 8));
    gs.write_reg(reg::UV, uv(0, 0));
    gs.write_reg(reg::XYZ2, xyz(x, y));
    gs.write_reg(reg::UV, uv(16, 16));
    gs.write_reg(reg::XYZ2, xyz(x + 8, y + 8));
}

/// CLUTs loaded again and again, as a game going back and forth between
/// textures does: the GPU loads one again only when its memory changed (by a
/// transfer, a draw or a copy), or, of 16 entries, when the others may have.
#[test]
fn cluts_loaded_again() {
    let mut gs = four_cluts();
    let mut places = 0..64;
    let mut sprite = |gs: &mut Gs, k, csa| clut_sprite(gs, places.next().expect("room"), k, csa);
    // Back and forth.
    for k in [0, 1, 0, 1, 2, 0, 1] {
        sprite(&mut gs, k, None);
    }
    // A transfer over the first one.
    upload(&mut gs, 256, psm::CT32, 16, 16, &palette(5));
    sprite(&mut gs, 0, None);
    sprite(&mut gs, 1, None);
    // A draw over the second: a frame there, then back.
    gs.write_reg(reg::FRAME_1, 9 | (1 << 16));
    gs.write_reg(reg::PRIM, 6);
    gs.write_reg(reg::RGBAQ, 0x8012_3456);
    gs.write_reg(reg::XYZ2, xyz(2, 2));
    gs.write_reg(reg::XYZ2, xyz(12, 9));
    gs.write_reg(reg::FRAME_1, 1 << 16);
    sprite(&mut gs, 1, None);
    sprite(&mut gs, 0, None);
    // The second copied over the third.
    gs.write_reg(reg::BITBLTBUF, 288 | (1 << 16) | (320 << 32) | (1 << 48));
    gs.write_reg(reg::TRXPOS, 0);
    gs.write_reg(reg::TRXREG, 16 | (16 << 32));
    gs.write_reg(reg::TRXDIR, 2);
    sprite(&mut gs, 2, None);
    // Sixteen entries at a time, on this one or that; the same onto the
    // same, and onto another.
    for (k, csa) in [(3, 1), (3, 2), (3, 1), (0, 1), (3, 1), (0, 5)] {
        sprite(&mut gs, k, Some(csa));
    }
    sprite(&mut gs, 1, None);
    sprite(&mut gs, 3, Some(1));
    sprite(&mut gs, 2, None);
    sprite(&mut gs, 3, Some(1));
    check(gs);
}

/// A CLUT sent to the same place before each sprite, as Liberty City Stories
/// does: one batch draws them all, each with its own, though the loads wait
/// for the transfers. Then the transfer writes what the batch draws in or
/// reads as a texture: it waits for it.
#[test]
fn a_clut_sent_before_each_sprite() {
    let mut gs = four_cluts();
    for k in 0..40 {
        upload(&mut gs, 256, psm::CT32, 16, 16, &palette(k));
        clut_sprite(&mut gs, k as u32, 0, (k % 3 == 2).then_some(k % 16));
    }
    let batches = check(gs);
    assert!(batches <= 1, "{batches} batches");

    let mut gs = four_cluts();
    clut_sprite(&mut gs, 0, 0, None);
    upload(&mut gs, 384, psm::T8, 16, 8, &[0x0102_0304_0506_0708; 16]);
    clut_sprite(&mut gs, 1, 1, None);
    upload(&mut gs, 0, psm::CT32, 8, 8, &palette(3)[..32]);
    clut_sprite(&mut gs, 9, 2, None);
    // A copy of what was drawn, over a CLUT.
    gs.write_reg(reg::BITBLTBUF, (1 << 16) | (256 << 32) | (1 << 48));
    gs.write_reg(reg::TRXPOS, 0);
    gs.write_reg(reg::TRXREG, 16 | (16 << 32));
    gs.write_reg(reg::TRXDIR, 2);
    clut_sprite(&mut gs, 2, 0, None);
    check(gs);
}

/// Transfers one after the other, to blocks of their own (one dispatch does
/// them) or over each other's, whole or in part, of several formats: the
/// last one's pixels stay.
#[test]
fn transfers_over_each_other() {
    let mut gs = gs();
    let mut k = 0u64;
    let mut send = |gs: &mut Gs, bp: u64, format: u32, w: u64, h: u64| {
        k += 1;
        let bits = u64::from(texel_ps2::gs::mem::bits(format));
        let data: Vec<u64> = (0..(w * h * bits).div_ceil(64))
            .map(|i| (i + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15 ^ (k << 32)))
            .collect();
        upload(gs, bp, format, w, h, &data);
    };
    for (bp, format, w, h) in [
        (256, psm::CT32, 64, 32),
        (320, psm::CT16, 64, 64),
        (352, psm::T8, 64, 64),
        (368, psm::T4, 64, 64),
        // Over the first's end; over the second's, by a block, of 4 bits.
        (300, psm::CT32, 16, 16),
        (330, psm::T4, 32, 8),
        (330, psm::T8, 16, 4),
        (330, psm::CT32, 8, 2),
        // Less than a block each, in the same one.
        (400, psm::CT32, 4, 4),
        (400, psm::CT32, 2, 2),
    ] {
        send(&mut gs, bp, format, w, h);
    }
    check(gs);
}

/// The picture shown over BGCOLOR (PMODE's merge circuit), in each format,
/// by ALP and by the pixels' own alpha.
#[test]
fn the_picture_shown_over_the_background() {
    let Ok(mut gpu) = GpuGs::new_blocking() else { return };
    let mut gs = gs();
    gs.write_reg(reg::PRIM, 6);
    for k in 0..8u32 {
        gs.write_reg(reg::RGBAQ, 0x1020_4080 + u64::from(k) * 0x1713_0B07);
        gs.write_reg(reg::XYZ2, xyz(8 * k, 0));
        gs.write_reg(reg::XYZ2, xyz(8 * k + 8, 64));
    }
    gpu.submit(gs.take_commands().recorded());
    // Circuit 1: the buffer at 0, 64 wide; a picture of 64x32.
    gs.privileged.regs[8] = 63 << 32 | 31 << 44;
    gs.privileged.regs[14] = 0x30_90_F0;
    let mut soft = Vec::new();
    for format in [0, 1, 2, 0xA] {
        for pmode in [0x0021, 0x0121, 0x80A1, 0xE621, 0xFF21, 0x0001] {
            gs.privileged.regs[7] = 1 << 9 | format << 15;
            gs.privileged.regs[0] = pmode;
            let size = gs.display(&mut soft);
            let (w, h, hard) = gpu.display(&gs.privileged).expect("a picture");
            assert_eq!((w, h), size);
            assert!(hard == soft, "format {format:#x}, PMODE {pmode:#x}");
        }
    }
}

/// A shadow volume counted in the frame buffer's alpha, as Jak and Daxter
/// does: triangles one over the other, the frame as their texture, a texel a
/// pixel, each changing the alpha only. Every pixel reads its own: one batch
/// draws them. Not so a texel aside, or filtered.
#[test]
fn a_shadow_volume_in_alpha() {
    let volume = |aside: f32, filter: u64| {
        let mut gs = gs();
        gs.write_reg(reg::PRIM, 6);
        for k in 0..8u32 {
            gs.write_reg(reg::RGBAQ, 0x7020_3040 + (u64::from(k) << 27));
            gs.write_reg(reg::XYZ2, xyz(8 * k, 0));
            gs.write_reg(reg::XYZ2, xyz(8 * k + 8, 64));
        }
        // The alpha alone; the frame as a texture: 64x64, CT32, MODULATE
        // with its alpha.
        gs.write_reg(reg::FRAME_1, (1 << 16) | (0x00FF_FFFF << 32));
        gs.write_reg(reg::TEX0_1, (1 << 14) | (6 << 26) | (6 << 30) | (1 << 34));
        gs.write_reg(reg::TEX1_1, filter << 5 | filter << 6);
        gs.write_reg(reg::CLAMP_1, 1 | 1 << 2);
        for k in 0..60u32 {
            gs.write_reg(reg::PRIM, 3 | 1 << 4);
            let factor = if k % 3 == 0 { 127 } else { 130 };
            // (In sixteenths of a pixel.)
            for (x, y) in [
                (40 + 7 * k, 30 + 3 * k),
                (900 - 5 * k, 200 + 9 * k),
                (300 + k, 950 - 6 * k),
            ] {
                let st = |v: u32| ((v as f32 / 16.0 + 0.53 + aside) / 64.0).to_bits();
                gs.write_reg(reg::ST, u64::from(st(x)) | u64::from(st(y)) << 32);
                gs.write_reg(reg::RGBAQ, 0x3F80_0000 << 32 | factor << 24);
                gs.write_reg(reg::XYZ2, u64::from(x) | u64::from(y) << 16);
            }
        }
        gs
    };
    let batches = check(volume(0.0, 0));
    assert!(batches <= 1, "{batches} batches");
    // (What such a triangle reads of itself is left to chance on the console
    // too: only that it is no longer taken for its own pixels.)
    for gs in [volume(1.0, 0), volume(0.0, 1)] {
        if let Ok(mut gpu) = GpuGs::new_blocking() {
            let mut gs = gs;
            gpu.submit(gs.take_commands().recorded());
            gpu.read_vram();
            assert!(gpu.batches > 30, "{} batches", gpu.batches);
        }
    }
}

/// Draws past the buffer's width: a pixel there is another's, a row of
/// pages down, which another thread draws. Those come in order all the same.
#[test]
fn past_the_buffer_width() {
    let mut gs = gs();
    // 16 bits a pixel, 128 wide; the scissor lets 16 more through.
    gs.write_reg(reg::FRAME_1, (2 << 16) | (u64::from(psm::CT16) << 24));
    gs.write_reg(reg::SCISSOR_1, (143 << 16) | (191 << 48));
    for k in 0..12u32 {
        gs.write_reg(reg::PRIM, 6);
        gs.write_reg(
            reg::RGBAQ,
            (0x8000_0000 * u64::from(k & 1)) | (0x0015_2B40 * u64::from(k + 1)),
        );
        // The columns past the width, then those at its start, lower.
        let (x, y) = if k & 1 == 0 { (120, k) } else { (0, 60 + k) };
        gs.write_reg(reg::XYZ2, xyz(x, y));
        gs.write_reg(reg::XYZ2, xyz(x + 24, y + 70));
    }
    check(gs);
}

/// One CLUT kept in use while more than there are slots are loaded, within
/// the same batches.
#[test]
fn a_clut_among_many() {
    let mut gs = four_cluts();
    // (Its slot in the middle of a batch's: a batch's loads are a quarter
    // of the slots.)
    for k in 0..100 {
        clut_sprite(&mut gs, 63, 1 + k % 3, Some(k));
    }
    for turn in 0..32u32 {
        clut_sprite(&mut gs, turn, 0, None);
        // (Each from the one before: all different.)
        for k in 0..50 {
            clut_sprite(&mut gs, 32 + turn, 1 + k % 3, Some(u64::from(turn) + k));
        }
    }
    check(gs);
}

#[test]
fn local_to_local_copy() {
    let mut gs = gs();
    gs.write_reg(reg::PRIM, 6);
    gs.write_reg(reg::RGBAQ, 0x8044_5566);
    gs.write_reg(reg::XYZ2, xyz(0, 0));
    gs.write_reg(reg::XYZ2, xyz(16, 8));
    // Copy (0, 0)-(16, 8) to (20, 30), in the same buffer.
    gs.write_reg(reg::BITBLTBUF, (1 << 16) | (1 << 48));
    gs.write_reg(reg::TRXPOS, (20 << 32) | (30 << 48));
    gs.write_reg(reg::TRXREG, 16 | (8 << 32));
    gs.write_reg(reg::TRXDIR, 2);
    check(gs);
}

#[test]
fn a_state_reads_back_and_restores() {
    let Ok(mut gpu) = GpuGs::new_blocking() else {
        eprintln!("skipped: no GPU");
        return;
    };
    let mut gs = gs();
    let clut: Vec<u64> = (0..128u64)
        .map(|i| 0x8000_0000_8000_0000 | (i * 0x0003_0001_0005_0007))
        .collect();
    upload(&mut gs, 256, psm::CT32, 16, 16, &clut);
    let indices: Vec<u64> = (0..32u64).map(|i| i.wrapping_mul(0x0F1E_2D3C_4B5A_6978)).collect();
    upload(&mut gs, 384, psm::T8, 16, 16, &indices);
    // As `paletted_texture`, loading the CLUT; then drawing with it, unloaded.
    let tex0 =
        384 | (1 << 14) | (u64::from(psm::T8) << 20) | (4 << 26) | (4 << 30) | (1 << 34) | (1 << 35) | (256 << 37);
    gs.write_reg(reg::TEX0_1, tex0 | (1 << 61));
    let recorded = gs.take_commands();
    gpu.submit(recorded.recorded());
    let (vram, clut) = pollster::block_on(gpu.read_state());
    assert!(vram == gs.mem.words[..], "the GS memory differs");
    assert_eq!(clut, gs.clut()[..]);
    // Another GPU GS, restored, draws as the software GS goes on.
    let Ok(mut restored) = GpuGs::new_blocking() else {
        return;
    };
    restored.restore(&vram, &clut);
    gs.write_reg(reg::TEX0_1, tex0);
    gs.write_reg(reg::PRIM, 6 | (1 << 4) | (1 << 8));
    gs.write_reg(reg::UV, uv(0, 0));
    gs.write_reg(reg::XYZ2, xyz(4, 4));
    gs.write_reg(reg::UV, uv(16, 16));
    gs.write_reg(reg::XYZ2, xyz(36, 36));
    let recorded = gs.take_commands();
    restored.submit(recorded.recorded());
    assert!(
        restored.read_vram() == gs.mem.words[..],
        "the restored GPU draws otherwise"
    );
}

/// A filtered (TEX1: MMAG and MMIN linear) 8×8 CT32 texture at page 4.
fn filtered_texture(gs: &mut Gs) {
    let texels: Vec<u64> = (0..32u64)
        .map(|i| (0x8000_0000 | (i * 0x0507_0B0D)) | ((0x8000_0000 | (i * 0x0D0B_0705 + 0x40_2010)) << 32))
        .collect();
    upload(gs, 128, psm::CT32, 8, 8, &texels);
    gs.write_reg(
        reg::TEX0_1,
        128 | (1 << 14) | (3 << 26) | (3 << 30) | (1 << 34) | (1 << 35),
    );
    gs.write_reg(reg::TEX1_1, (1 << 5) | (1 << 6));
}

#[test]
fn bilinear_sprites() {
    let mut gs = gs();
    filtered_texture(&mut gs);
    // Magnified (UV), then shrunk.
    gs.write_reg(reg::PRIM, 6 | (1 << 4) | (1 << 8));
    gs.write_reg(reg::UV, uv(0, 0));
    gs.write_reg(reg::XYZ2, xyz(0, 0));
    gs.write_reg(reg::UV, uv(8, 8));
    gs.write_reg(reg::XYZ2, xyz(40, 30));
    gs.write_reg(reg::UV, uv(0, 0));
    gs.write_reg(reg::XYZ2, xyz(44, 34));
    gs.write_reg(reg::UV, uv(8, 8));
    gs.write_reg(reg::XYZ2, xyz(48, 38));
    check(gs);
}

#[test]
fn bilinear_triangle() {
    let mut gs = gs();
    filtered_texture(&mut gs);
    // STQ, its Q varying: both filters by level of detail.
    gs.write_reg(reg::PRIM, 3 | (1 << 4));
    for (x, y, s, t, q) in [
        (2u32, 40u32, 0.0f32, 0.0f32, 1.0f32),
        (60, 42, 2.0, 0.0, 2.0),
        (30, 63, 0.5, 4.0, 4.0),
    ] {
        gs.write_reg(reg::ST, u64::from(s.to_bits()) | (u64::from(t.to_bits()) << 32));
        gs.write_reg(reg::RGBAQ, 0x8080_8080 | (u64::from(q.to_bits()) << 32));
        gs.write_reg(reg::XYZ2, xyz(x, y));
    }
    check(gs);
}

/// A 16×16 CT32 texture at page 4 with mipmap levels after it (TEX1's
/// MTBA lays out levels 1 to 3), and the given MMIN; MXL 3, MMAG linear.
fn mipmapped_texture(gs: &mut Gs, mmin: u64) {
    for (bp, w) in [(128u64, 16u64), (132, 8), (133, 4)] {
        let texels: Vec<u64> = (0..w * w / 2)
            .map(|i| (0x8000_0000 | (i * 0x0507_0B0D + bp)) | ((0x8000_0000 | (i * 0x0D0B_0705 + 0x40_2010)) << 32))
            .collect();
        upload(gs, bp, psm::CT32, w, w, &texels);
    }
    gs.write_reg(reg::TEX1_1, (3 << 2) | (1 << 5) | (mmin << 6) | (1 << 9));
    gs.write_reg(
        reg::TEX0_1,
        128 | (1 << 14) | (4 << 26) | (4 << 30) | (1 << 34) | (1 << 35),
    );
}

#[test]
fn mipmapped_triangles() {
    // Repeated whole, or a region of it (UMSK 7, UFIX 8; VMSK 3, VFIX 4).
    let region = 3 | 3 << 2 | 7 << 4 | 8 << 14 | 3 << 24 | 4 << 34;
    for (mmin, clamp) in (2..=5).flat_map(|mmin| [(mmin, 0), (mmin, region)]) {
        let mut gs = gs();
        mipmapped_texture(&mut gs, mmin);
        gs.write_reg(reg::CLAMP_1, clamp);
        // STQ, its Q falling from 1 to 1/8 and less: every level.
        gs.write_reg(reg::PRIM, 3 | (1 << 4));
        for (x, y, s, t, q) in [
            (0u32, 0u32, 0.0f32, 0.0f32, 1.0f32),
            (63, 4, 0.2, 0.0, 0.125),
            (10, 63, 0.0, 0.05, 0.05),
        ] {
            gs.write_reg(reg::ST, u64::from(s.to_bits()) | (u64::from(t.to_bits()) << 32));
            gs.write_reg(reg::RGBAQ, 0x8080_8080 | (u64::from(q.to_bits()) << 32));
            gs.write_reg(reg::XYZ2, xyz(x, y));
        }
        check(gs);
    }
}

/// A pile of small and large primitives of every kind over one another, in
/// and out of the scissor: each pixel's coverage, their order, depth and
/// blending, in many batches' worth.
#[test]
fn a_pile_of_primitives() {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut rand = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for _ in 0..4 {
        let mut gs = Gs::default();
        gs.rendering = Rendering::Both;
        // 320×224, a depth buffer after it.
        gs.write_reg(reg::FRAME_1, 5 << 16);
        gs.write_reg(reg::ZBUF_1, 40);
        gs.write_reg(reg::SCISSOR_1, 3 | 317 << 16 | 5 << 32 | 219 << 48);
        gs.write_reg(reg::XYOFFSET_1, (1024 * 16 + 5) | ((1024 * 16 + 9) << 32));
        gs.write_reg(reg::ALPHA_1, 0x44);
        gs.write_reg(reg::PRMODECONT, 1);
        gs.write_reg(reg::TEST_1, 5 << 16);
        for k in 0..6000 {
            if k % 700 == 0 {
                gs.write_reg(reg::TEST_1, (2 * rand(2) + 3) << 16);
            }
            let kind = rand(7);
            // Lines not blended: software draws a pixel of a short one twice
            // at times (1.5 pixels are two steps), the GPU once.
            let blend = if matches!(kind, 1 | 2) { 0 } else { rand(2) << 6 };
            gs.write_reg(reg::PRIM, kind | blend);
            gs.write_reg(reg::RGBAQ, rand(1 << 32));
            // (The last: triangles the shader has as planes and edges, not
            // as vertices.)
            let size = [40, 100, 300, 5000, 40_000][rand(18) as usize / 4];
            let (x, y) = (rand(340 * 16), rand(240 * 16));
            // Flat in depth too: planes' rounding is another matter.
            let z = rand(1 << 16);
            for _ in 0..3 + rand(4) {
                let at = |v: u64, r: u64| (1024 * 16 - 100 + v + r) & 0xFFFF;
                let (x, y) = (at(x, rand(size)), at(y, rand(size)));
                gs.write_reg(reg::XYZ2, x | y << 16 | z << 32);
            }
        }
        check(gs);
    }
}

/// Strips, fans and triangles of their own, shaded, fogged and textured (by
/// s, t and q, or u and v), small and huge: each colour's channels within a
/// step or two of the software's, which rounds elsewhere.
#[test]
fn shaded_strips_and_fans() {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut rand = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for by_uv in [0, 1 << 8] {
        for (kind, reach) in [(3, 900), (4, 900), (5, 900), (4, 30_000)] {
            let mut gs = gs();
            // An 8×8 texture, each texel's channels near its neighbours'.
            let texels: Vec<u64> = (0..32u64)
                .map(|i| {
                    let texel = |x: u64, y: u64| 0x8000_0000 | (0x60 + x) | (0x60 + y) << 8 | (0x70 - x) << 16;
                    texel(i % 4 * 2, i / 4) | texel(i % 4 * 2 + 1, i / 4) << 32
                })
                .collect();
            upload(&mut gs, 64, psm::CT32, 8, 8, &texels);
            gs.write_reg(reg::TEX0_1, 64 | (1 << 14) | (3 << 26) | (3 << 30));
            gs.write_reg(reg::XYOFFSET_1, (1024 * 16) | ((1024 * 16) << 32));
            gs.write_reg(reg::FOGCOL, 0x20_4060);
            // Shaded, textured, fogged.
            gs.write_reg(reg::PRIM, kind | 1 << 3 | 1 << 4 | 1 << 5 | by_uv);
            for _ in 0..30 {
                gs.write_reg(
                    reg::RGBAQ,
                    (rand(1 << 32) & 0x7F7F_7F7F) | u64::from(1.0f32.to_bits()) << 32,
                );
                let st = |v: u64| u64::from((v as f32 / 64.0).to_bits());
                gs.write_reg(reg::ST, st(rand(64)) | st(rand(64)) << 32);
                gs.write_reg(reg::UV, rand(100) | rand(100) << 16);
                let at = |v: u64| 1024 * 16 + 512 + v - reach / 2;
                let (x, y) = (at(rand(reach)), at(rand(reach)));
                gs.write_reg(reg::XYZF2, x | y << 16 | rand(1 << 24) << 32 | rand(256) << 56);
            }
            let Ok(mut gpu) = GpuGs::new_blocking() else {
                eprintln!("skipped: no GPU");
                return;
            };
            let recorded = gs.take_commands();
            gpu.submit(recorded.recorded());
            let vram = gpu.read_vram();
            let far = |a: u32, b: u32| {
                let (a, b) = (a.to_le_bytes(), b.to_le_bytes());
                (0..4).any(|k| a[k].abs_diff(b[k]) > 2)
            };
            let drawn = gs.mem.words[..4096].iter().filter(|&&w| w != 0).count();
            let differ = (0..4096).filter(|&i| far(vram[i], gs.mem.words[i])).count();
            // (A texel's edge on a pixel may fall either way.)
            assert!(drawn > 1000, "kind {kind}: {drawn} pixels drawn");
            assert!(
                differ <= drawn / 500,
                "kind {kind}, uv {by_uv}, {reach}: {differ} of {drawn} differ"
            );
        }
    }
}

/// Strips recorded with their vertices once (`Rendering::Stream`) leave in
/// memory what their triangles leave one by one, whatever of the vertices
/// their registers use, from a pixel to thousands.
#[test]
fn strips_as_single_triangles() {
    let mut seed = 0x1234_5678_9ABC_DEF1u64;
    let mut rand = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let mut q: Vec<u128> = Vec::new();
    let ad = |r: u8, v: u64| [1 | 1 << 60 | 0xEu128 << 64, u128::from(v) | u128::from(r) << 64];
    q.extend(ad(reg::FRAME_1, 5 << 16));
    q.extend(ad(reg::ZBUF_1, 40));
    q.extend(ad(reg::SCISSOR_1, 3 | 317 << 16 | 5 << 32 | 219 << 48));
    q.extend(ad(reg::XYOFFSET_1, (1024 * 16 + 5) | ((1024 * 16 + 9) << 32)));
    q.extend(ad(reg::PRMODECONT, 1));
    q.extend(ad(reg::FOGCOL, 0x20_4060));
    // (Its texture is what was drawn first.)
    q.extend(ad(reg::TEX0_1, 5 << 14 | 6 << 26 | 6 << 30 | 1 << 34));
    for _ in 0..1500 {
        if rand(4) == 0 {
            q.extend(ad(reg::TEST_1, [0, 3 << 16, 5 << 16][rand(3) as usize]));
            q.extend(ad(reg::ALPHA_1, 0x44));
            q.extend(ad(reg::UV, rand(900) | rand(900) << 16));
        }
        // Shaded, textured, fogged, blended, by u and v: any of them.
        let prim = 4 | u128::from(rand(32)) << 3 & 0x78 | u128::from(rand(2)) << 8;
        let n = 1 + rand(12);
        let fog = rand(2) == 0;
        let regs = if fog { 0x412 } else { 0x512 };
        q.push(u128::from(n) | 1 << 46 | prim << 47 | 3 << 60 | regs << 64);
        let size = [40, 100, 300, 5000, 40_000][rand(18) as usize / 4];
        let (x, y) = (rand(340 * 16), rand(240 * 16));
        for _ in 0..n {
            let f = |v: u64| u128::from((v as f32 / 64.0).to_bits());
            q.push(f(rand(64)) | f(rand(64)) << 32 | f(32 + rand(64)) << 64);
            q.push((0..4).fold(0, |c, k| c | u128::from(rand(256)) << (32 * k)));
            let at = |v: u64, r: u64| u128::from((1024 * 16 - 100 + v + r) & 0xFFFF);
            let (x, y) = (at(x, rand(size)), at(y, rand(size)));
            let adc = u128::from(rand(8) == 0) << 111;
            q.push(x | y << 32 | u128::from(rand(1 << 20)) << 64 | u128::from(rand(256)) << 100 | adc);
        }
    }
    let bytes: Vec<u8> = q.iter().flat_map(|q| q.to_le_bytes()).collect();
    let mut memories = Vec::new();
    for rendering in [Rendering::Record, Rendering::Stream] {
        let (mut gif, mut gs) = (Gif::default(), Gs::default());
        gs.rendering = rendering;
        gif.write_bytes(2, &bytes, &mut gs);
        let Ok(mut gpu) = GpuGs::new_blocking() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let strips = (gs.commands().iter()).any(|c| matches!(c, Command::Strip { .. }));
        assert_eq!(strips, rendering == Rendering::Stream);
        gpu.submit(gs.recorded());
        memories.push((gpu.primitives, gpu.read_vram()));
    }
    assert!(memories[0].0 > 3000, "{} primitives", memories[0].0);
    assert_eq!(memories[0].0, memories[1].0);
    let differ = (memories[0].1.iter().zip(&memories[1].1)).filter(|(a, b)| a != b);
    assert_eq!(differ.count(), 0);
}

/// A picture's channel changed in place through a CLUT, in strips of 16×2,
/// each page of the frame a texture of its own (True Crime's effect, some
/// 8,000 strips a frame): as in software, in a few batches.
#[test]
fn a_channel_of_each_page_in_place() {
    let mut gs = gs();
    gs.write_reg(reg::FRAME_1, 2 << 16);
    gs.write_reg(reg::SCISSOR_1, (127 << 16) | (63 << 48));
    let noise = |n: u64| (n + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let pages: Vec<u64> = (0..4 * 1024).map(|n| noise(n) ^ noise(n) >> 29).collect();
    for (page, data) in pages.chunks(1024).enumerate() {
        upload(&mut gs, 32 * page as u64, psm::CT32, 64, 32, data);
    }
    let clut: Vec<u64> = (0..128).map(|n| noise(n + 7777)).collect();
    upload(&mut gs, 1024, psm::CT32, 16, 16, &clut);
    for page in 0..4u32 {
        let (left, top) = (page % 2 * 64, page / 2 * 32);
        gs.write_reg(
            reg::TEX0_1,
            u64::from(page * 32)
                | 2 << 14
                | u64::from(psm::T8) << 20
                | 7 << 26
                | 6 << 30
                | 1 << 34
                | 1 << 35
                | 1024 << 37
                | 1 << 61,
        );
        for y in (0..32).step_by(2) {
            for x in (0..64).step_by(8) {
                // The texel of the red of the strip's first pixel (see
                // `Texture::is_own_word`).
                let (u, v) = (x * 2 + 4 * ((y / 2) & 1), y * 2);
                gs.write_reg(reg::PRIM, 0x116);
                gs.write_reg(reg::UV, uv(u, v) + (8 | 8 << 16));
                gs.write_reg(reg::XYZ2, xyz(left + x, top + y));
                gs.write_reg(reg::UV, uv(u + 8, v + 2) + (8 | 8 << 16));
                gs.write_reg(reg::XYZ2, xyz(left + x + 8, top + y + 2));
            }
        }
    }
    let batches = check(gs);
    assert!(batches <= 8, "{batches} batches");
}
