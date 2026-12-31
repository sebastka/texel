// The GS on the GPU: its 4 MiB local memory, in its own layouts, and the
// kernels that write it: drawing batches of primitives (one thread per
// pixel, going through the batch's primitives in order), host transfers,
// local copies, CLUT loads, and reading the display out.
//
// The same rules as the software GS (crates/ps2/src/gs), which is the
// reference: see its draw.rs for the pixel pipeline.

const WORDS: u32 = 1048576u;

// Pixel formats.
const CT32: u32 = 0x00u;
const CT24: u32 = 0x01u;
const CT16: u32 = 0x02u;
const CT16S: u32 = 0x0Au;
const T8: u32 = 0x13u;
const T4: u32 = 0x14u;
const T8H: u32 = 0x1Bu;
const T4HL: u32 = 0x24u;
const T4HH: u32 = 0x2Cu;
const Z32: u32 = 0x30u;
const Z24: u32 = 0x31u;
const Z16: u32 = 0x32u;
const Z16S: u32 = 0x3Au;

@group(0) @binding(0) var<storage, read_write> vram: array<atomic<u32>>;
@group(0) @binding(1) var<storage, read> prims: array<u32>;
@group(0) @binding(2) var<uniform> job: Job;
@group(0) @binding(3) var<storage, read_write> cluts: array<u32>;
@group(0) @binding(4) var<storage, read> data: array<u32>;
@group(0) @binding(5) var<storage, read_write> screen: array<u32>;
// GS memory as the batch began (see prims.rs's `feedback`): what textures
// are read from while `from_snapshot`.
@group(0) @binding(6) var<storage, read_write> snap: array<u32>;
@group(0) @binding(7) var<storage, read> bodies: array<u32>;
var<private> from_snapshot: bool = false;

struct Job {
    // Draw: first primitive, count, its tiles' first word in `data`; where
    // the register sets start (b.x).
    // Pixels: offset in `data`, count, rectangle.
    a: vec4<u32>,
    b: vec4<u32>,
    c: vec4<u32>,
    d: vec4<u32>,
}

// --- Memory layouts (as in mem.rs, as bit operations) ----------------------

fn block32(x: u32, y: u32) -> u32 {
    let bx = (x >> 3u) & 7u;
    let by = (y >> 3u) & 3u;
    return (bx & 1u) | ((by & 1u) << 1u) | ((bx & 2u) << 1u) | ((by & 2u) << 2u) | ((bx & 4u) << 2u);
}

fn column32(x: u32, y: u32) -> u32 {
    return (x & 1u) | ((y & 1u) << 1u) | ((x & 6u) << 1u) | ((y & 6u) << 3u);
}

fn addr32(bp: u32, bw: u32, x: u32, y: u32, z: bool) -> u32 {
    let page = (x >> 6u) + (y >> 5u) * max(bw, 1u);
    var block = block32(x, y);
    if (z) { block ^= 24u; }
    return (bp * 64u + page * 2048u + block * 64u + column32(x, y)) % WORDS;
}

fn addr16(bp: u32, bw: u32, x: u32, y: u32, psm: u32) -> u32 {
    let page = (x >> 6u) + (y >> 6u) * max(bw, 1u);
    let bx = (x >> 4u) & 3u;
    let by = (y >> 3u) & 7u;
    var block: u32;
    if (psm == CT16S || psm == Z16S) {
        block = (by & 1u) | ((bx & 1u) << 1u) | (by & 4u) | ((by & 2u) << 2u) | ((bx & 2u) << 3u);
    } else {
        block = (by & 1u) | ((bx & 1u) << 1u) | ((by & 2u) << 1u) | ((bx & 2u) << 2u) | ((by & 4u) << 2u);
    }
    if (psm == Z16 || psm == Z16S) { block ^= 24u; }
    let column = ((x & 1u) << 1u) | ((x & 6u) << 2u) | ((x & 8u) >> 3u) | ((y & 1u) << 2u) | ((y & 6u) << 4u);
    return (bp * 128u + page * 4096u + block * 128u + column) % (WORDS * 2u);
}

fn addr8(bp: u32, bw: u32, x: u32, y: u32) -> u32 {
    let page = (x >> 7u) + (y >> 6u) * max(bw >> 1u, 1u);
    let block = block32(x >> 1u, y >> 1u);
    let flip = ((x >> 2u) & 1u) ^ ((y >> 1u) & 1u) ^ ((y >> 2u) & 1u);
    let column = ((x & 1u) << 2u) | ((x & 2u) << 3u) | (flip << 5u) | ((x & 8u) >> 2u) | ((y >> 1u) & 1u)
        | ((y & 1u) << 3u) | ((y & 12u) << 4u);
    return (bp * 256u + page * 8192u + block * 256u + column) % (WORDS * 4u);
}

fn addr4(bp: u32, bw: u32, x: u32, y: u32) -> u32 {
    let page = (x >> 7u) + (y >> 7u) * max(bw >> 1u, 1u);
    // BLOCK16's layout, on 32×16 blocks.
    let bx = (x >> 5u) & 3u;
    let by = (y >> 4u) & 7u;
    let block = (by & 1u) | ((bx & 1u) << 1u) | ((by & 2u) << 1u) | ((bx & 2u) << 2u) | ((by & 4u) << 2u);
    let flip = ((x >> 2u) & 1u) ^ ((y >> 1u) & 1u) ^ ((y >> 2u) & 1u);
    let column = ((x & 1u) << 3u) | ((x & 2u) << 4u) | (flip << 6u) | ((x & 24u) >> 2u) | ((y >> 1u) & 1u)
        | ((y & 1u) << 4u) | ((y & 12u) << 5u);
    return (bp * 512u + page * 16384u + block * 512u + column) % (WORDS * 8u);
}

fn bits_of(psm: u32) -> u32 {
    switch psm {
        case 0x02u, 0x0Au, 0x32u, 0x3Au: { return 16u; }
        case 0x13u, 0x1Bu: { return 8u; }
        case 0x14u, 0x24u, 0x2Cu: { return 4u; }
        default: { return 32u; }
    }
}

fn mem_read(psm: u32, bp: u32, bw: u32, x: u32, y: u32) -> u32 {
    // One load after the switch: a driver (Honeykrisp) miscompiled
    // a load in each case.
    var word = 0u;
    var shift = 0u;
    var mask = 0xFFFFFFFFu;
    switch psm {
        case 0x00u, 0x30u: { word = addr32(bp, bw, x, y, psm == Z32); }
        case 0x01u, 0x31u: {
            word = addr32(bp, bw, x, y, psm == Z24);
            mask = 0xFFFFFFu;
        }
        case 0x02u, 0x0Au, 0x32u, 0x3Au: {
            let a = addr16(bp, bw, x, y, psm);
            word = a >> 1u;
            shift = (a & 1u) * 16u;
            mask = 0xFFFFu;
        }
        case 0x13u: {
            let a = addr8(bp, bw, x, y);
            word = a >> 2u;
            shift = (a & 3u) * 8u;
            mask = 0xFFu;
        }
        case 0x14u: {
            let a = addr4(bp, bw, x, y);
            word = a >> 3u;
            shift = (a & 7u) * 4u;
            mask = 0xFu;
        }
        case 0x1Bu: {
            word = addr32(bp, bw, x, y, false);
            shift = 24u;
            mask = 0xFFu;
        }
        case 0x24u: {
            word = addr32(bp, bw, x, y, false);
            shift = 24u;
            mask = 0xFu;
        }
        case 0x2Cu: {
            word = addr32(bp, bw, x, y, false);
            shift = 28u;
            mask = 0xFu;
        }
        default: { mask = 0u; }
    }
    var v: u32;
    if (from_snapshot) { v = snap[word]; } else { v = atomicLoad(&vram[word]); }
    return (v >> shift) & mask;
}

/// Writes `bits` of a word (the others are other pixels').
fn store_bits(word: u32, shift: u32, mask: u32, v: u32) {
    atomicAnd(&vram[word], ~(mask << shift));
    atomicOr(&vram[word], (v & mask) << shift);
}

fn mem_write(psm: u32, bp: u32, bw: u32, x: u32, y: u32, v: u32) {
    switch psm {
        case 0x00u, 0x30u: { atomicStore(&vram[addr32(bp, bw, x, y, psm == Z32)], v); }
        case 0x01u, 0x31u: { store_bits(addr32(bp, bw, x, y, psm == Z24), 0u, 0xFFFFFFu, v); }
        case 0x02u, 0x0Au, 0x32u, 0x3Au: {
            let a = addr16(bp, bw, x, y, psm);
            store_bits(a >> 1u, (a & 1u) * 16u, 0xFFFFu, v);
        }
        case 0x13u: {
            let a = addr8(bp, bw, x, y);
            store_bits(a >> 2u, (a & 3u) * 8u, 0xFFu, v);
        }
        case 0x14u: {
            let a = addr4(bp, bw, x, y);
            store_bits(a >> 3u, (a & 7u) * 4u, 0xFu, v);
        }
        case 0x1Bu: { store_bits(addr32(bp, bw, x, y, false), 24u, 0xFFu, v); }
        case 0x24u: { store_bits(addr32(bp, bw, x, y, false), 24u, 0xFu, v); }
        case 0x2Cu: { store_bits(addr32(bp, bw, x, y, false), 28u, 0xFu, v); }
        default: {}
    }
}

fn expand16(c: u32) -> u32 {
    let r = (c & 0x1Fu) << 3u;
    let g = ((c >> 5u) & 0x1Fu) << 3u;
    let b = ((c >> 10u) & 0x1Fu) << 3u;
    let a = select(0u, 0x80u, (c & 0x8000u) != 0u);
    return r | (g << 8u) | (b << 16u) | (a << 24u);
}

fn field(v: u32, lo: u32, n: u32) -> u32 {
    return (v >> lo) & ((1u << n) - 1u);
}

// --- Primitives ---------------------------------------------------------------
//
// A primitive has a head of HEAD_WORDS words in `prims` (see prims.rs, which
// writes them; short, for `draw` to look through a batch's):
//   0      kind (0 rectangle, 1 triangle, 2 line, 3 triangle by its
//          vertices) in bits 0-1; its register
//          set's index from bit 2
//   1-2    bounding box: x0 and y0, x1 and y1 (end excluded), 16 bits each
//   3      where its body starts in `bodies`
// Its body is as long as it needs:
//   0      flat color
//   then   the attributes its registers use (where, the register set's
//          REG_LAYOUT says), as planes: value at (x0, y0), per pixel, per
//          row; of z, r g b a, s t q or u v, fog
//   last   triangles: 3 edge values at (x0, y0), 3 steps per pixel, 3 per row
//          lines: x0, y0, x1, y1 (i32, 1/16 pixels), steps (i32)
// or, for kind 3 (all triangles but huge ones), three vertices, which a
// strip's triangles share (where they have what, REG_CLUT's high half says):
//   0      x and y before the offset (12.4), 16 bits each
//   1      colour (the third's, without Gouraud shading)
//   then   z; s, t and q, or u and v (16 bits each); fog
// A register set is REG_WORDS words, after the heads (from job.b.x in a
// draw), shared by consecutive primitives:
//   0-15   registers (see REG_*)
//   16-21  mipmap levels 1 to 6: base pointer, buffer width from bit 14
//   22     where bodies have z, r, s or u, fog and what follows them: six
//          bits each, 0 when the registers do not use it
//   23     XYOFFSET's x and y, 16 bits each

const HEAD_WORDS: u32 = 4u;
const REG_WORDS: u32 = 24u;
const MIPS: u32 = 16u;
const REG_PRIM: u32 = 0u;
const REG_FRAME: u32 = 1u;
const REG_FBMSK: u32 = 2u;
const REG_ZBUF: u32 = 3u;
const REG_TEST: u32 = 4u;
const REG_ALPHA: u32 = 5u;
const REG_FIX: u32 = 6u;
const REG_TEX0: u32 = 7u;
const REG_TEX0_HI: u32 = 8u;
const REG_CLAMP: u32 = 9u;
const REG_CLAMP_HI: u32 = 10u;
const REG_TEXA: u32 = 11u;
const REG_TA1: u32 = 12u;
const REG_FOGCOL: u32 = 13u;
const REG_FLAGS: u32 = 14u;  // bit 0: FBA, bit 1: COLCLAMP; TEX1: 2-4 MXL, 8 LCM, 9-10 L, 11 MMAG, 12-14 MMIN, 16-27 K
const REG_CLUT: u32 = 15u;   // the CLUT slot; from bit 16, where vertices have z, s or u, fog, and their size, 4 bits each
const REG_LAYOUT: u32 = 22u;
const REG_OFFSET: u32 = 23u;

fn head(p: u32, i: u32) -> u32 { return prims[p * HEAD_WORDS + i]; }
fn bi(at: u32) -> i32 { return bitcast<i32>(bodies[at]); }
fn bf(at: u32) -> f32 { return bitcast<f32>(bodies[at]); }
/// Word `i` of primitive `p`'s register set.
fn rw(p: u32, i: u32) -> u32 { return prims[job.b.x + (head(p, 0u) >> 2u) * REG_WORDS + i]; }

/// The attribute whose plane is at `at`, at pixel offset (i, j) from the
/// bounding box's corner.
fn plane(at: u32, i: f32, j: f32) -> f32 {
    return bf(at) + bf(at + 1u) * i + bf(at + 2u) * j;
}

/// The vertices (kind 3) of the body at `at`, `size` words each, from the
/// pixel (x, y), in 1/16 pixels: x of each, y of each.
struct Corners { x: vec3<i32>, y: vec3<i32> }
fn corners(at: u32, size: u32, offset: u32, x: i32, y: i32) -> Corners {
    let v = vec3<u32>(bodies[at], bodies[at + size], bodies[at + 2u * size]);
    return Corners(
        vec3<i32>(v & vec3<u32>(0xFFFFu)) - i32(offset & 0xFFFFu) - x * 16,
        vec3<i32>(v >> vec3<u32>(16u)) - i32(offset >> 16u) - y * 16,
    );
}

/// The edges' values at the pixel `c` is from, each that of the edge across
/// from its vertex: twice the area of the triangle it makes with the pixel.
/// (They add up to the whole's.)
fn edges(c: Corners) -> vec3<i32> {
    return c.x.yzx * c.y.zxy - c.y.yzx * c.x.zxy;
}

/// floor((a * steps + (b - a) * n) / (16 * steps)): a line's pixel n.
fn line_at(a: i32, b: i32, n: i32, steps: i32) -> i32 {
    let num = a * steps + (b - a) * n;
    let den = 16 * steps;
    // Floor division (WGSL's rounds towards zero).
    return select((num - den + 1) / den, num / den, num >= 0);
}

/// The position along the line whose ends are at `at` (0 to 1: the planes' i)
/// of pixel (x, y), or -1 when it is not on it.
fn line_position(at: u32, x: i32, y: i32) -> f32 {
    // A line: its pixels are floor(a + (b - a) * n / steps), with the ends
    // in 1/16 pixels (exactly, in integers), and each column (or row, along
    // its major axis) has at most one.
    let ax = bi(at);
    let ay = bi(at + 1u);
    let bx = bi(at + 2u);
    let by = bi(at + 3u);
    let steps = max(bi(at + 4u), 1);
    let major_x = abs(bx - ax) >= abs(by - ay);
    let c = select(f32(y * 16 + 8 - ay), f32(x * 16 + 8 - ax), major_x);
    let span = f32(select(by - ay, bx - ax, major_x));
    let guess = i32(floor(c / span * f32(steps)));
    for (var n = guess - 1; n <= guess + 1; n++) {
        if (n < 0 || n >= steps) { continue; }
        if (line_at(ax, bx, n, steps) == x && line_at(ay, by, n, steps) == y) {
            return f32(n) / f32(steps);
        }
    }
    return -1.0;
}

// --- Textures ------------------------------------------------------------------

fn wrap(mode: u32, c: i32, size: i32, mn: i32, mx: i32) -> i32 {
    switch mode {
        case 0u: { return c & (size - 1); }
        case 1u: { return clamp(c, 0, size - 1); }
        case 2u: { return clamp(c, mn, mx); }
        default: { return (c & mn) | mx; }
    }
}

fn expand16_texa(p: u32, raw: u32) -> u32 {
    let rgb = expand16(raw) & 0xFFFFFFu;
    let texa = rw(p, REG_TEXA);
    var a: u32;
    if ((raw & 0x8000u) != 0u) {
        a = rw(p, REG_TA1) & 0xFFu;
    } else if (((texa >> 15u) & 1u) != 0u && (raw & 0x7FFFu) == 0u) {
        a = 0u;
    } else {
        a = texa & 0xFFu;
    }
    return rgb | (a << 24u);
}

// A level's texel (draw.rs's texel): levels above 0 halve the size and
// the region clamp's bounds each.
fn texel(p: u32, level: u32, uu: i32, vv: i32) -> vec4<u32> {
    let t0 = rw(p, REG_TEX0);
    let t1 = rw(p, REG_TEX0_HI);
    let cl = rw(p, REG_CLAMP);
    let ch = rw(p, REG_CLAMP_HI);
    var tbp = field(t0, 0u, 14u);
    var tbw = field(t0, 14u, 6u);
    let psm = field(t0, 20u, 6u);
    let wms = field(cl, 0u, 2u);
    let wmt = field(cl, 2u, 2u);
    var w = 1 << min(field(t0, 26u, 4u), 10u);
    var h = 1 << min(field(t0, 30u, 2u) | (field(t1, 0u, 2u) << 2u), 10u);
    var minu = i32(field(cl, 4u, 10u));
    var maxu = i32(field(cl, 14u, 10u));
    var minv = i32(field(cl, 24u, 8u) | (field(ch, 0u, 2u) << 8u));
    var maxv = i32(field(ch, 2u, 10u));
    if (level > 0u) {
        let m = rw(p, MIPS + level - 1u);
        tbp = field(m, 0u, 14u);
        tbw = field(m, 14u, 6u);
        w = max(w >> level, 1);
        h = max(h >> level, 1);
        if (wms == 2u) { minu = minu >> level; maxu = maxu >> level; }
        if (wmt == 2u) { minv = minv >> level; maxv = maxv >> level; }
    }
    let u = wrap(wms, uu, i32(w), minu, maxu);
    let v = wrap(wmt, vv, i32(h), minv, maxv);
    // A primitive reading what it draws: from the snapshot (PRIM bit 31).
    from_snapshot = (rw(p, REG_PRIM) >> 31u) != 0u;
    let raw = mem_read(psm, tbp, tbw, u32(u), u32(v));
    from_snapshot = false;
    let texa = rw(p, REG_TEXA);
    var c: u32;
    // A depth buffer read as a texture reads as the colour format of its
    // size (as the software GS).
    switch psm {
        case 0x00u, 0x30u: { c = raw; }
        case 0x01u, 0x31u: {
            var a = texa & 0xFFu;
            if (((texa >> 15u) & 1u) != 0u && (raw & 0xFFFFFFu) == 0u) { a = 0u; }
            c = (raw & 0xFFFFFFu) | (a << 24u);
        }
        case 0x02u, 0x0Au, 0x32u, 0x3Au: { c = expand16_texa(p, raw); }
        default: {
            let cpsm = field(t1, 19u, 4u);
            let csa = field(t1, 24u, 5u);
            var index = raw & 255u;
            if (bits_of(psm) == 4u) { index = (csa * 16u + raw) & 255u; }
            let entry = cluts[(rw(p, REG_CLUT) & 0xFFFFu) * 256u + index];
            if (cpsm == CT32 || cpsm == CT24) { c = entry; } else { c = expand16_texa(p, entry); }
        }
    }
    return vec4<u32>(c & 0xFFu, (c >> 8u) & 0xFFu, (c >> 16u) & 0xFFu, c >> 24u);
}

// The level of detail at that Q (TEX1's LCM, L and K; draw.rs's lod).
fn lod_at(p: u32, q: f32) -> f32 {
    let f = rw(p, REG_FLAGS);
    let k = f32(i32(((f >> 16u) & 0xFFFu) << 20u) >> 20u) / 16.0;
    if (((f >> 8u) & 1u) != 0u) { return k; }
    return log2(1.0 / abs(q)) * f32(1u << ((f >> 9u) & 3u)) + k;
}

// The texel at (u, v), filtered or not, from a level or two (draw.rs's
// sample): the magnifying filter at a level of detail of 0 or less, else
// the minifying one, and with MMIN 2 to 5 a mipmap: the nearest level
// (2, 4) or the two around it blended in sixteenths (3, 5), up to MXL.
fn sample(p: u32, tc: vec3<f32>) -> vec4<u32> {
    let f = rw(p, REG_FLAGS);
    let mmin = (f >> 12u) & 7u;
    let mxl = (f >> 2u) & 7u;
    let lod = lod_at(p, tc.z);
    if (lod <= 0.0 || mmin < 2u || mmin > 5u || mxl == 0u) {
        var linear = mmin == 1u || mmin == 4u || mmin == 5u;
        if (lod <= 0.0) { linear = ((f >> 11u) & 1u) != 0u; }
        return sample_level(p, 0u, tc.x, tc.y, linear);
    }
    let linear = mmin >= 4u;
    if ((mmin & 1u) == 0u) {
        let level = min(i32(floor(lod + 0.5)), i32(mxl));
        return sample_level(p, u32(level), tc.x, tc.y, linear);
    }
    let m = i32(floor(lod));
    if (m >= i32(mxl)) {
        return sample_level(p, mxl, tc.x, tc.y, linear);
    }
    let w = u32(floor((lod - f32(m)) * 16.0));
    let near = sample_level(p, u32(m), tc.x, tc.y, linear);
    let far = sample_level(p, u32(m) + 1u, tc.x, tc.y, linear);
    return (near * (16u - w) + far * w) >> vec4<u32>(4u);
}

// The texel at (u, v) (level 0's texels) in a level, point sampled or
// bilinear (draw.rs's sample_level).
fn sample_level(p: u32, level: u32, uu: f32, vv: f32, linear: bool) -> vec4<u32> {
    let scale = f32(1u << level);
    let u = uu / scale;
    let v = vv / scale;
    if (!linear) {
        return texel(p, level, i32(floor(u)), i32(floor(v)));
    }
    // The four texels around (u - 0.5, v - 0.5), weighted in sixteenths;
    // a hair under a sixteenth counts as on it (draw.rs's SIXTEENTH_SLACK).
    let fu = i32(floor((u - 0.5) * 16.0 + 0.015625));
    let fv = i32(floor((v - 0.5) * 16.0 + 0.015625));
    let u0 = fu >> 4u;
    let v0 = fv >> 4u;
    let a = u32(fu & 15);
    let b = u32(fv & 15);
    let t00 = texel(p, level, u0, v0);
    let t10 = texel(p, level, u0 + 1, v0);
    let t01 = texel(p, level, u0, v0 + 1);
    let t11 = texel(p, level, u0 + 1, v0 + 1);
    let top = t00 * (16u - a) + t10 * a;
    let bottom = t01 * (16u - a) + t11 * a;
    return (top * (16u - b) + bottom * b) >> vec4<u32>(8u);
}

// --- The pixel pipeline (draw.rs's fragment) ------------------------------------

fn shade(p: u32, x: u32, y: u32, z_in: u32, color: vec4<u32>, tc: vec3<f32>, fog_in: u32) {
    // Depth first: where it fails nothing is written, whatever the alpha
    // test says, and the texture is not needed.
    let test = rw(p, REG_TEST);
    let zbuf = rw(p, REG_ZBUF);
    let zmsk = ((zbuf >> 31u) & 1u) != 0u;
    let frame = rw(p, REG_FRAME);
    let fbp = field(frame, 0u, 9u) * 32u;
    let fbw = field(frame, 16u, 6u);
    let fpsm = field(frame, 24u, 6u);
    let zbp = field(zbuf, 0u, 9u) * 32u;
    let zpsm = field(zbuf, 24u, 4u) | 0x30u;
    var zmax = 0xFFFFFFFFu;
    if (zpsm == Z24) { zmax = 0xFFFFFFu; }
    if (zpsm == Z16 || zpsm == Z16S) { zmax = 0xFFFFu; }
    let z = min(z_in, zmax);
    let zte = ((test >> 16u) & 1u) != 0u;
    if (zte) {
        let ztst = field(test, 17u, 2u);
        if (ztst == 0u) { return; }
        if (ztst >= 2u) {
            let old = mem_read(zpsm, zbp, fbw, x, y);
            if (ztst == 2u && z < old) { return; }
            if (ztst == 3u && z <= old) { return; }
        }
    }
    let prim = rw(p, REG_PRIM);
    let fge = ((prim >> 5u) & 1u) != 0u;
    let abe = ((prim >> 6u) & 1u) != 0u;
    let tme = ((prim >> 4u) & 1u) != 0u;
    var r = color.x;
    var g = color.y;
    var b = color.z;
    var a = color.w;
    if (tme) {
        let t = sample(p, tc);
        let t1 = rw(p, REG_TEX0_HI);
        let tcc = ((t1 >> 2u) & 1u) != 0u;
        let tfx = (t1 >> 3u) & 3u;
        let mr = min((t.x * r) >> 7u, 255u);
        let mg = min((t.y * g) >> 7u, 255u);
        let mb = min((t.z * b) >> 7u, 255u);
        switch tfx {
            case 0u: {
                if (tcc) { a = min((t.w * a) >> 7u, 255u); }
                r = mr; g = mg; b = mb;
            }
            case 1u: {
                r = t.x; g = t.y; b = t.z;
                if (tcc) { a = t.w; }
            }
            case 2u: {
                r = min(mr + a, 255u); g = min(mg + a, 255u); b = min(mb + a, 255u);
                if (tcc) { a = min(t.w + a, 255u); }
            }
            default: {
                r = min(mr + a, 255u); g = min(mg + a, 255u); b = min(mb + a, 255u);
                if (tcc) { a = t.w; }
            }
        }
    }
    if (fge) {
        let f = min(fog_in, 255u);
        let fc = rw(p, REG_FOGCOL);
        r = (f * r + (255u - f) * (fc & 0xFFu)) >> 8u;
        g = (f * g + (255u - f) * ((fc >> 8u) & 0xFFu)) >> 8u;
        b = (f * b + (255u - f) * ((fc >> 16u) & 0xFFu)) >> 8u;
    }
    var write_fb = true;
    var write_z = !zmsk;
    var write_alpha = true;
    if ((test & 1u) != 0u) {
        let aref = field(test, 4u, 8u);
        var passed: bool;
        switch field(test, 1u, 3u) {
            case 0u: { passed = false; }
            case 1u: { passed = true; }
            case 2u: { passed = a < aref; }
            case 3u: { passed = a <= aref; }
            case 4u: { passed = a == aref; }
            case 5u: { passed = a >= aref; }
            case 6u: { passed = a > aref; }
            default: { passed = a != aref; }
        }
        if (!passed) {
            switch field(test, 12u, 2u) {
                case 0u: { return; }
                case 1u: { write_z = false; }
                case 2u: { write_fb = false; }
                default: { write_z = false; write_alpha = false; }
            }
        }
    }
    let fbmsk = rw(p, REG_FBMSK);
    let date = ((test >> 14u) & 1u) != 0u;
    var old_raw = 0u;
    var old = 0u;
    if (abe || date || fbmsk != 0u || !write_alpha) {
        old_raw = mem_read(fpsm, fbp, fbw, x, y);
        if (fpsm == CT16 || fpsm == CT16S) {
            old = expand16(old_raw);
        } else if (fpsm == CT24) {
            old = old_raw | 0x80000000u;
        } else {
            old = old_raw;
        }
    }
    if (date) {
        var bit: bool;
        if (fpsm == CT16 || fpsm == CT16S) { bit = (old_raw & 0x8000u) != 0u; } else { bit = (old_raw & 0x80000000u) != 0u; }
        let datm = ((test >> 15u) & 1u) != 0u;
        if (bit != datm) { return; }
    }
    let flags = rw(p, REG_FLAGS);
    if (abe) {
        let alpha = rw(p, REG_ALPHA);
        let src = vec3<i32>(i32(r), i32(g), i32(b));
        let dst = vec3<i32>(i32(old & 0xFFu), i32((old >> 8u) & 0xFFu), i32((old >> 16u) & 0xFFu));
        let ad = old >> 24u;
        var cf: i32;
        switch field(alpha, 4u, 2u) {
            case 0u: { cf = i32(a); }
            case 1u: { cf = i32(ad); }
            default: { cf = i32(rw(p, REG_FIX)); }
        }
        var sa = vec3<i32>(0);
        var sb = vec3<i32>(0);
        var sd = vec3<i32>(0);
        switch field(alpha, 0u, 2u) { case 0u: { sa = src; } case 1u: { sa = dst; } default: {} }
        switch field(alpha, 2u, 2u) { case 0u: { sb = src; } case 1u: { sb = dst; } default: {} }
        switch field(alpha, 6u, 2u) { case 0u: { sd = src; } case 1u: { sd = dst; } default: {} }
        let o = (((sa - sb) * cf) >> vec3<u32>(7u)) + sd;
        if ((flags & 2u) != 0u) {
            let c = clamp(o, vec3<i32>(0), vec3<i32>(255));
            r = u32(c.x); g = u32(c.y); b = u32(c.z);
        } else {
            r = u32(o.x) & 0xFFu; g = u32(o.y) & 0xFFu; b = u32(o.z) & 0xFFu;
        }
    }
    if ((flags & 1u) != 0u) { a |= 0x80u; }
    if (write_fb) {
        var nw = r | (g << 8u) | (b << 16u) | (min(a, 255u) << 24u);
        var mask = fbmsk;
        if (!write_alpha) { mask |= 0xFF000000u; }
        if (mask != 0u) { nw = (old & mask) | (nw & ~mask); }
        var raw = nw;
        if (fpsm == CT16 || fpsm == CT16S) {
            raw = ((nw & 0xFFu) >> 3u) | ((((nw >> 8u) & 0xFFu) >> 3u) << 5u)
                | ((((nw >> 16u) & 0xFFu) >> 3u) << 10u) | ((nw >> 31u) << 15u);
        }
        mem_write(fpsm, fbp, fbw, x, y, raw);
    }
    if (write_z && zte) {
        mem_write(zpsm, zbp, fbw, x, y, z);
    }
}

// --- Kernels ------------------------------------------------------------------------

// A batch: job.a = (first primitive, count, first word in `data`), job.b.x =
// the first register set's word. Its tiles of 64×32 pixels, in `data`: two
// words each, the tile (its column in bits 0-4, its row from bit 5) and which
// runs of 32 of the batch's primitives meet it (a bit each).
//
// A tile (the group's y) is 32 groups of 8×8 pixels (its x). First, each
// invocation takes its share of the primitives in the tile's runs and marks
// which of the group's pixels each covers (a bit a primitive); then each
// pixel goes through those that cover it, in order. (Pixels looking for them
// themselves, one primitive after another, was most of the card's work with
// meshes of small triangles.)
// (32 runs: as many primitives as lib.rs's BATCH.)
const RUNS: u32 = 32u;
/// Each pixel's primitives, by run; and those that cover the whole group.
var<workgroup> covers: array<atomic<u32>, 2048>;
var<workgroup> covers_all: array<atomic<u32>, RUNS>;

/// Marks the pixels of the group at (left, top) that primitive `n` of the
/// batch covers.
fn mark(n: u32, left: i32, top: i32) {
    let p = job.a.x + n;
    let corner = head(p, 1u);
    let end = head(p, 2u);
    let px = i32(corner & 0xFFFFu);
    let py = i32(corner >> 16u);
    let x0 = max(px - left, 0);
    let y0 = max(py - top, 0);
    let x1 = min(i32(end & 0xFFFFu) - left, 8);
    let y1 = min(i32(end >> 16u) - top, 8);
    if (x0 >= x1 || y0 >= y1) { return; }
    let run = n >> 5u;
    let bit = 1u << (n & 31u);
    let kind = head(p, 0u) & 3u;
    let whole = x1 - x0 == 8 && y1 - y0 == 8;
    // The edges' values at the group's corner, and their steps (a
    // rectangle's: always inside).
    var w = vec3<i32>(0);
    var sx = vec3<i32>(0);
    var sy = vec3<i32>(0);
    var at = head(p, 3u);
    if (kind == 3u) {
        let c = corners(at, rw(p, REG_CLUT) >> 28u, rw(p, REG_OFFSET), left, top);
        w = edges(c);
        // Oriented so that the inside is positive.
        let turn = select(1, -1, w.x + w.y + w.z < 0);
        let dx = (c.x.zxy - c.x.yzx) * turn;
        let dy = (c.y.zxy - c.y.yzx) * turn;
        sx = dy * -16;
        sy = dx * 16;
        // The top-left rule: a left edge goes up, a top edge right.
        let owned = (dy < vec3<i32>(0)) | ((dy == vec3<i32>(0)) & (dx > vec3<i32>(0)));
        w = w * turn - select(vec3<i32>(1), vec3<i32>(0), owned);
    } else {
        at += rw(p, REG_LAYOUT) >> 24u;
    }
    if (kind == 1u) {
        sx = vec3<i32>(bi(at + 3u), bi(at + 4u), bi(at + 5u));
        sy = vec3<i32>(bi(at + 6u), bi(at + 7u), bi(at + 8u));
        w = vec3<i32>(bi(at), bi(at + 1u), bi(at + 2u)) + sx * (left - px) + sy * (top - py);
    }
    if (whole && kind != 2u) {
        // Inside at its four corners (the steps are under 2^20).
        let a = w + sx * 7;
        let b = w + sy * 7;
        let c = a + sy * 7;
        if (all(min(min(w, a), min(b, c)) >= vec3<i32>(0)) && all(w < vec3<i32>(1 << 30u))) {
            atomicOr(&covers_all[run], bit);
            return;
        }
    }
    // One loop over the box, not two: the invocations, in step, would wait
    // for the longest of each row.
    var x = x0;
    var y = y0;
    loop {
        var inside: bool;
        if (kind == 2u) {
            inside = line_position(at, left + x, top + y) >= 0.0;
        } else {
            inside = all(w + sx * x + sy * y >= vec3<i32>(0));
        }
        if (inside) { atomicOr(&covers[u32(y * 8 + x) * RUNS + run], bit); }
        x++;
        if (x == x1) {
            x = x0;
            y++;
            if (y == y1) { break; }
        }
    }
}

/// Texels from s, t and q; and q.
fn projected(p: u32, stq: vec3<f32>) -> vec3<f32> {
    let q = select(stq.z, 1.0, stq.z == 0.0);
    let t0 = rw(p, REG_TEX0);
    let t1 = rw(p, REG_TEX0_HI);
    let w = f32(1u << min(field(t0, 26u, 4u), 10u));
    let h = f32(1u << min(field(t0, 30u, 2u) | (field(t1, 0u, 2u) << 2u), 10u));
    return vec3<f32>(stq.x / q * w, stq.y / q * h, q);
}

fn rgba8(v: u32) -> vec4<f32> {
    return vec4<f32>(f32(v & 0xFFu), f32((v >> 8u) & 0xFFu), f32((v >> 16u) & 0xFFu), f32(v >> 24u));
}

/// Shades a pixel that primitive `p` covers, a triangle by its vertices, at
/// `a`: each attribute the first vertex's, and the others' differences from
/// it by their weights (so exactly itself where the three are the same).
fn shade_corners(p: u32, a: u32, x: i32, y: i32) {
    let places = rw(p, REG_CLUT);
    let size = places >> 28u;
    let b = a + size;
    let c = b + size;
    let w = edges(corners(a, size, rw(p, REG_OFFSET), x, y));
    let area = f32(w.x + w.y + w.z);
    let u = f32(w.y) / area;
    let v = f32(w.z) / area;
    let prim = rw(p, REG_PRIM);
    var z = 0u;
    let z_at = field(places, 16u, 4u);
    if (z_at != 0u) {
        let za = bodies[a + z_at];
        let zb = bodies[b + z_at];
        let zc = bodies[c + z_at];
        z = za;
        if (zb != za || zc != za) {
            let f = f32(za);
            z = u32(clamp(f + (f32(zb) - f) * u + (f32(zc) - f) * v, 0.0, 4294967040.0));
        }
    }
    var color: vec4<u32>;
    let last = bodies[c + 1u];
    if ((prim & 8u) != 0u) {
        let f = rgba8(bodies[a + 1u]);
        let mixed = f + (rgba8(bodies[b + 1u]) - f) * u + (rgba8(last) - f) * v;
        color = vec4<u32>(clamp(mixed, vec4<f32>(0.0), vec4<f32>(255.0)));
    } else {
        color = vec4<u32>(last & 0xFFu, (last >> 8u) & 0xFFu, (last >> 16u) & 0xFFu, last >> 24u);
    }
    var tc = vec3<f32>(0.0, 0.0, 1.0);
    let tex_at = field(places, 20u, 4u);
    if (tex_at != 0u) {
        if ((prim & 0x100u) != 0u) {
            let uv = vec3<u32>(bodies[a + tex_at], bodies[b + tex_at], bodies[c + tex_at]);
            let us = vec3<f32>(uv & vec3<u32>(0xFFFFu));
            let vs = vec3<f32>(uv >> vec3<u32>(16u));
            tc = vec3<f32>(
                (us.x + (us.y - us.x) * u + (us.z - us.x) * v) / 16.0,
                (vs.x + (vs.y - vs.x) * u + (vs.z - vs.x) * v) / 16.0,
                1.0,
            );
        } else {
            let f = stq(a + tex_at);
            tc = projected(p, f + (stq(b + tex_at) - f) * u + (stq(c + tex_at) - f) * v);
        }
    }
    var fog = 0u;
    let fog_at = field(places, 24u, 4u);
    if (fog_at != 0u) {
        let f = f32(bodies[a + fog_at]);
        fog = u32(max(f + (f32(bodies[b + fog_at]) - f) * u + (f32(bodies[c + fog_at]) - f) * v, 0.0));
    }
    shade(p, u32(x), u32(y), z, color, tc, fog);
}

fn stq(at: u32) -> vec3<f32> { return vec3<f32>(bf(at), bf(at + 1u), bf(at + 2u)); }

@compute @workgroup_size(8, 8)
fn draw(
    @builtin(local_invocation_id) id: vec3<u32>,
    @builtin(local_invocation_index) mine: u32,
    @builtin(workgroup_id) group: vec3<u32>,
) {
    let tile = data[job.a.z + 2u * group.y];
    let runs = data[job.a.z + 2u * group.y + 1u];
    let left = i32((tile & 31u) * 64u + (group.x & 7u) * 8u);
    let top = i32((tile >> 5u) * 32u + (group.x >> 3u) * 8u);
    // Two runs at a time: half of the invocations each.
    var rest = runs;
    var half = mine >> 5u;
    while (rest != 0u) {
        let n = countTrailingZeros(rest) * 32u + (mine & 31u);
        rest &= rest - 1u;
        if (half == 0u && n < job.a.y) { mark(n, left, top); }
        half ^= 1u;
    }
    workgroupBarrier();
    let x = left + i32(id.x);
    let y = top + i32(id.y);
    rest = runs;
    var run = 0u;
    var bits = 0u;
    loop {
        while (bits == 0u) {
            if (rest == 0u) { return; }
            run = countTrailingZeros(rest);
            rest &= rest - 1u;
            bits = atomicLoad(&covers[mine * RUNS + run]) | atomicLoad(&covers_all[run]);
        }
        let p = job.a.x + run * 32u + countTrailingZeros(bits);
        bits &= bits - 1u;
        let kind = head(p, 0u) & 3u;
        let body = head(p, 3u);
        if (kind == 3u) {
            shade_corners(p, body, x, y);
            continue;
        }
        let places = rw(p, REG_LAYOUT);
        // Rectangles and triangles: planes by pixel; lines: by position.
        let corner = head(p, 1u);
        var i = f32(x - i32(corner & 0xFFFFu));
        var j = f32(y - i32(corner >> 16u));
        if (kind == 2u) {
            i = line_position(body + (places >> 24u), x, y);
            j = 0.0;
        }
        var z = 0u;
        let z_at = field(places, 0u, 6u);
        if (z_at != 0u) { z = u32(clamp(plane(body + z_at, i, j), 0.0, 4294967040.0)); }
        var color: vec4<u32>;
        let rgba_at = field(places, 6u, 6u);
        if (rgba_at != 0u) {
            let at = body + rgba_at;
            color = vec4<u32>(
                u32(clamp(plane(at, i, j), 0.0, 255.0)),
                u32(clamp(plane(at + 3u, i, j), 0.0, 255.0)),
                u32(clamp(plane(at + 6u, i, j), 0.0, 255.0)),
                u32(clamp(plane(at + 9u, i, j), 0.0, 255.0)),
            );
        } else {
            let f = bodies[body];
            color = vec4<u32>(f & 0xFFu, (f >> 8u) & 0xFFu, (f >> 16u) & 0xFFu, f >> 24u);
        }
        var tc = vec3<f32>(0.0, 0.0, 1.0);
        let tex_at = field(places, 12u, 6u);
        if (tex_at != 0u) {
            let at = body + tex_at;
            if ((rw(p, REG_PRIM) & 0x100u) != 0u) {
                tc = vec3<f32>(plane(at, i, j) / 16.0, plane(at + 3u, i, j) / 16.0, 1.0);
            } else {
                tc = projected(p, vec3<f32>(plane(at, i, j), plane(at + 3u, i, j), plane(at + 6u, i, j)));
            }
        }
        var fog = 0u;
        let fog_at = field(places, 18u, 6u);
        if (fog_at != 0u) { fog = u32(max(plane(body + fog_at, i, j), 0.0)); }
        shade(p, u32(x), u32(y), z, color, tc, fog);
    }
}

// Host to local transfers, to different blocks: job.a = (first word in `data`,
// groups). There, a word a group: the transfer it is part of, as ten words
// further on, and from bit 16 which group of the transfer it is (64 pixels).
// The ten words: (data offset, count, first pixel, w), (bp, bw, psm, bits a
// pixel), (x, y). The pixels packed as they came: 4, 8, 16 or 32 bits each,
// from the words' low bits.
@compute @workgroup_size(64)
fn pixels(@builtin(workgroup_id) id: vec3<u32>, @builtin(local_invocation_index) i: u32) {
    let group = id.x + id.y * 65535u;
    if (group >= job.a.y) { return; }
    let part = data[job.a.x + group];
    let t = job.a.x + job.a.y + 10u * (part & 0xFFFFu);
    let n = (part >> 16u) * 64u + i;
    if (n >= data[t + 1u]) { return; }
    let index = data[t + 2u] + n;
    let w = max(data[t + 3u], 1u);
    let x = (data[t + 8u] + index % w) % 2048u;
    let y = (data[t + 9u] + index / w) % 2048u;
    let bits = data[t + 7u];
    let at = n * bits;
    var v = data[data[t] + (at >> 5u)];
    if (bits < 32u) { v = (v >> (at & 31u)) & ((1u << bits) - 1u); }
    mem_write(data[t + 6u], data[t + 4u], data[t + 5u], x, y, v);
}

// Local to local: job.a = (sbp, sbw, spsm, w), job.b = (dbp, dbw, dpsm, h),
// job.c = (sx, sy, dx, dy).
@compute @workgroup_size(8, 8)
fn copy(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= job.a.w || id.y >= job.b.w) { return; }
    let v = mem_read(job.a.z, job.a.x, job.a.y, (job.c.x + id.x) % 2048u, (job.c.y + id.y) % 2048u);
    mem_write(job.b.z, job.b.x, job.b.y, (job.c.z + id.x) % 2048u, (job.c.w + id.y) % 2048u, v);
}

// CLUT loads, in order: job.a = (first word in `data`, count), each load
// four words (slot, the slot it starts from, TEX0 low, high). An invocation
// per entry: entry i of a slot depends on entry i of the one before only, so
// each invocation runs the loads in order on its own entry.
// The snapshot: job.a = (first word, count), 64 a group along x, rows of
// 65535 groups.
@compute @workgroup_size(64)
fn snapshot(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x + id.y * 65535u * 64u;
    if (i >= job.a.y) { return; }
    snap[job.a.x + i] = atomicLoad(&vram[job.a.x + i]);
}

@compute @workgroup_size(64)
fn clut(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x;
    if (i >= 256u) { return; }
    for (var n = 0u; n < job.a.y; n++) {
        let at = job.a.x + 4u * n;
        clut_entry(i, data[at], data[at + 1u], data[at + 2u], data[at + 3u]);
    }
}

// Entry i of a CLUT load into `slot`, from `prev`'s contents.
fn clut_entry(i: u32, slot: u32, prev: u32, t0: u32, t1: u32) {
    let psm = field(t0, 20u, 6u);
    let cbp = field(t1, 5u, 14u);
    let cpsm = field(t1, 19u, 4u);
    let csa = field(t1, 24u, 5u);
    var src = CT32;
    if (cpsm != CT32 && cpsm != CT24) { src = cpsm; }
    var v = cluts[prev * 256u + i];
    if (bits_of(psm) == 8u) {
        // 16×16 entries; bits 3 and 4 of the index swapped.
        let j = (i & 0xE7u) | ((i & 0x08u) << 1u) | ((i & 0x10u) >> 1u);
        v = mem_read(src, cbp, 1u, j & 15u, j >> 4u);
    } else {
        // 8×2 entries, at the CSA offset.
        let k = (i + 256u - csa * 16u) & 255u;
        if (k < 16u) { v = mem_read(src, cbp, 1u, k & 7u, k >> 3u); }
    }
    cluts[slot * 256u + i] = v;
}

// The display: job.a = (fbp, fbw, psm, w), job.b = (x, y, h, background),
// job.c.x = the alpha over the background (0x100: each pixel's); RGBA out. As
// `Shown::blend`.
@compute @workgroup_size(8, 8)
fn display(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = job.a.w;
    let h = job.b.z;
    if (id.x >= w || id.y >= h) { return; }
    let c = mem_read(job.a.z, job.a.x, job.a.y, job.b.x + id.x, job.b.y + id.y);
    var rgba = c;
    if (job.a.z == CT16 || job.a.z == CT16S) { rgba = expand16(c); }
    if (job.a.z == CT24) { rgba = c | 0x80000000u; }
    var alpha = job.c.x;
    if (alpha == 0x100u) { alpha = min((rgba >> 24u) * 2u, 255u); }
    let s = (vec3<u32>(rgba) >> vec3<u32>(0u, 8u, 16u)) & vec3<u32>(255u);
    let d = (vec3<u32>(job.b.w) >> vec3<u32>(0u, 8u, 16u)) & vec3<u32>(255u);
    let o = (s * alpha + d * (255u - alpha)) / 255u;
    screen[id.y * w + id.x] = o.x | (o.y << 8u) | (o.z << 16u) | 0xFF000000u;
}
