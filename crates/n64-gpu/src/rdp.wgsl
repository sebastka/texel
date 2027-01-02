// The RDP's pixels, as `texel_n64::rdp` draws them, to the last bit: whole
// numbers only.
//
// Each thread has one pixel, and goes through the drawings that touch its
// tile (8 by 8 pixels) in their order, keeping the pixel's colour and depth
// until the end. So drawings that overlap need nothing of each other but the
// order they are listed in.

struct Job {
    // Where the list of tiles begins in `bins`, and how many across they go.
    tiles: u32,
    format: u32,
    size: u32,
    width: u32,
    image: u32,
    z_image: u32,
    // Whether any of it reads or writes depth.
    deep: u32,
    memory: u32,
}

@group(0) @binding(0) var<storage, read_write> ram: array<atomic<u32>>;
// Two bits for each halfword of memory.
@group(0) @binding(1) var<storage, read_write> ninth: array<atomic<u32>>;
@group(0) @binding(2) var<storage, read> prims: array<u32>;
@group(0) @binding(3) var<storage, read> states: array<u32>;
@group(0) @binding(4) var<storage, read> tmem: array<u32>;
@group(0) @binding(5) var<storage, read> bins: array<u32>;
@group(0) @binding(6) var<uniform> job: Job;

const PRIM: u32 = 48u;
const S: u32 = 4u;
const T: u32 = 5u;
const W: u32 = 6u;
const Z: u32 = 7u;
const RGBA: u32 = 0u;
const YUV: u32 = 1u;
const INDEXED: u32 = 2u;
const GREY_ALPHA: u32 = 3u;

// What is being drawn.
var<private> prim: u32;
var<private> state: u32;
var<private> texture: u32;
var<private> high: u32;
var<private> low: u32;
var<private> side: i32;

fn p(k: u32) -> i32 {
    return bitcast<i32>(prims[prim + k]);
}
fn st(k: u32) -> u32 {
    return states[state + k];
}
fn mode(n: u32) -> bool {
    if (n < 32u) {
        return ((low >> n) & 1u) != 0u;
    }
    return ((high >> (n - 32u)) & 1u) != 0u;
}
fn two(n: u32) -> u32 {
    if (n < 32u) {
        return (low >> n) & 3u;
    }
    return (high >> (n - 32u)) & 3u;
}
fn signed(v: i32, n: u32) -> i32 {
    return (v << (32u - n)) >> (32u - n);
}
fn colour(k: u32) -> vec4<i32> {
    let v = st(k);
    return vec4<i32>(vec4<u32>(v >> 24u, (v >> 16u) & 0xFFu, (v >> 8u) & 0xFFu, v & 0xFFu));
}
fn held9(v: vec4<i32>) -> vec4<i32> {
    return clamp(((v + 0x80) & vec4<i32>(0x1FF)) - 0x80, vec4<i32>(0), vec4<i32>(0xFF));
}

// Memory.

fn read32(at: u32) -> u32 {
    if (at >= job.memory) {
        return 0u;
    }
    return atomicLoad(&ram[at >> 2u]);
}
fn read16(at: u32) -> u32 {
    return (read32(at) >> (16u - 8u * (at & 2u))) & 0xFFFFu;
}
fn read8(at: u32) -> u32 {
    return (read32(at) >> (24u - 8u * (at & 3u))) & 0xFFu;
}
fn read_ninth(at: u32) -> u32 {
    if (at >= job.memory) {
        return 0u;
    }
    return (atomicLoad(&ninth[at >> 5u]) >> (at & 0x1Eu)) & 3u;
}
// (Others write to the rest of a word at the same time.)
fn write_part(at: u32, v: u32, mask: u32) {
    if (at >= job.memory) {
        return;
    }
    let old = atomicLoad(&ram[at >> 2u]) & mask;
    atomicXor(&ram[at >> 2u], old ^ v);
}
fn write16(at: u32, v: u32, hidden: u32) {
    let shift = 16u - 8u * (at & 2u);
    write_part(at, (v & 0xFFFFu) << shift, 0xFFFFu << shift);
    if (at < job.memory) {
        let to = at & 0x1Eu;
        let old = atomicLoad(&ninth[at >> 5u]) & (3u << to);
        atomicXor(&ninth[at >> 5u], old ^ (hidden << to));
    }
}
fn write8(at: u32, v: u32) {
    let shift = 24u - 8u * (at & 3u);
    write_part(at, (v & 0xFFu) << shift, 0xFFu << shift);
}

// A line of a drawing: see `Edges::walk`.

struct Line {
    nothing: bool,
    least: i32,
    most: i32,
    // The major edge's own pixel.
    origin: i32,
    // Where the varying values are from, down and across (in 256ths).
    down: i32,
    fraction: i32,
    offset: bool,
    edges: array<vec2<i32>, 4>,
    empty: vec4<bool>,
}

fn even(v: i32) -> i32 {
    return v & ~1;
}

struct Place {
    at: i32,
    under: bool,
    over: bool,
}
fn place(x: i32, left: i32, right: i32) -> Place {
    let sticky = i32(((x >> 1u) & 0x1FFF) > 0);
    var v = ((x >> 13u) & 0x1FFE) | sticky;
    let under = (x & 0x8000000) != 0 || (v < left && (x & 0x4000000) == 0);
    v = select(((x >> 13u) & 0x3FFE) | sticky, left, under);
    let over = (v & 0x2000) != 0 || (v & 0x1FFF) >= right;
    return Place(select(v, right, over) & 0x1FFF, under, over);
}

fn line(y: i32) -> Line {
    var l: Line;
    l.nothing = true;
    let is_left = (prims[prim] & 1u) != 0u;
    let bottom = min(p(1u), i32(st(7u)));
    let top = max(p(3u), i32(st(5u)));
    if (y < 0 || y >= 1024 || y * 4 >= bottom || y * 4 + 3 < top) {
        return l;
    }
    let field = st(8u);
    if (field != 0u && (field & 1u) != u32(y & 1)) {
        return l;
    }
    let clip_left = i32(st(4u)) << 1u;
    let clip_right = i32(st(6u)) << 1u;
    let first = p(3u) & ~3;
    let middle = p(2u);
    l.offset = (p(8u) < 0) == is_left;
    l.most = 0;
    l.least = 0xFFF;
    var all_over = true;
    var all_under = true;
    for (var sub = 0; sub < 4; sub++) {
        let k = y * 4 + sub;
        let major = even(p(5u)) + (k - first) * even(p(8u) >> 2u);
        var minor = even(p(6u)) + (k - first) * even(p(9u) >> 2u);
        if (middle >= first && k >= middle) {
            minor = even(p(4u)) + (k - middle) * even(p(7u) >> 2u);
        }
        let a = place(major, clip_left, clip_right);
        let b = place(minor, clip_left, clip_right);
        all_over = all_over && a.over && b.over;
        all_under = all_under && a.under && b.under;
        let oa = (major ^ 0x8000000) & 0xFFFC000;
        let ob = (minor ^ 0x8000000) & 0xFFFC000;
        let crossed = select(oa < ob, ob < oa, is_left);
        let empty = k < top || k >= bottom || crossed;
        l.edges[sub] = select(vec2<i32>(b.at, a.at), vec2<i32>(a.at, b.at), is_left);
        l.empty[sub] = empty;
        if (!empty) {
            l.nothing = false;
            l.most = max(l.most, l.edges[sub].y >> 3u);
            l.least = min(l.least, l.edges[sub].x >> 3u);
        }
        if (sub == select(0, 3, l.offset)) {
            l.origin = signed(major >> 16u, 12u);
            l.fraction = (major >> 8u) & 0xFF;
        }
    }
    l.nothing = l.nothing || all_over || all_under;
    l.down = y - (first >> 2u);
    return l;
}

fn samples(l: ptr<function, Line>, x: i32) -> u32 {
    var all = 0u;
    for (var sub = 0u; sub < 4u; sub++) {
        let ends = (*l).edges[sub];
        if ((*l).empty[sub] || x < (ends.x >> 3u) || x > (ends.y >> 3u)) {
            continue;
        }
        var four = 0xFu;
        if (x == (ends.x >> 3u)) {
            four &= 0xFu >> ((u32(ends.x & 7) + 1u) >> 1u);
        }
        if (x == (ends.y >> 3u)) {
            four &= 0xF0u >> ((u32(ends.y & 7) + 1u) >> 1u);
        }
        all |= (four & select(0x5u, 0xAu, (sub & 1u) == 0u)) << select(0u, 4u, sub < 2u);
    }
    return all;
}

// How a value changes from a pixel to the next one drawn.
fn step_of(k: u32) -> i32 {
    return (p(24u + k) & ~0x1F) * side;
}

// A value at a pixel so far along its line.
fn value_at(l: ptr<function, Line>, k: u32, along: i32, copy: bool) -> i32 {
    var v = (p(16u + k) + p(32u + k) * (*l).down) & ~0x1FF;
    if ((*l).offset) {
        let e = p(32u + k) & ~0x1FF;
        let y = p(40u + k) & ~0x1FF;
        v += e - (e >> 2u) - y + (y >> 2u);
    }
    if (!copy) {
        v -= (*l).fraction * ((p(24u + k) >> 8u) & ~1);
    }
    return (v & ~0x3FF) + step_of(k) * along;
}

// Textures.

fn limited(v: i32) -> i32 {
    if ((v & 0x40000) != 0) {
        return 0x7FFF;
    }
    if ((v & 0x20000) != 0) {
        return 0x8000;
    }
    switch (v & 0x18000) {
        case 0x8000: { return 0x7FFF; }
        case 0x10000: { return 0x8000; }
        default: { return v & 0xFFFF; }
    }
}

fn point(k: i32) -> i32 {
    return ((1 << 21u) / (64 + k) + 1) >> 1u;
}

fn divided(at: vec3<i32>) -> vec2<i32> {
    let st = at.xy >> vec2<u32>(16u);
    if (!mode(51u)) {
        return st & vec2<i32>(0x1FFFF);
    }
    let w = at.z >> 16u;
    let none = w <= 0;
    let low = u32(w & 0x7FFF);
    var shift = 14u;
    if (low != 0u) {
        shift = min(countLeadingZeros(low) - 17u, 14u);
    }
    let normal = i32((low << shift) & 0x3FFFu);
    let here = point(normal >> 8u);
    let slope = point((normal >> 8u) + 1) - here - 1;
    let factor = (((slope * ((normal & 0xFF) << 2u)) >> 10u) + here) & 0x7FFF;
    let mask = 0x3FFFFFFF & -((1 << 29u) >> shift);
    var out: vec2<i32>;
    for (var k = 0; k < 2; k++) {
        let product = st[k] * factor;
        let beyond = product & mask;
        var v = product << 1u;
        if (shift != 14u) {
            v = product >> (13u - shift);
        }
        var flag = 0;
        let far = beyond != 0 && beyond != mask;
        if (none || (far && (product & 0x20000000) == 0)) {
            flag = 0x40000;
        } else if (far) {
            flag = 0x20000;
        }
        out[k] = (v & 0x1FFFF) | flag;
    }
    return out;
}

struct Tile {
    format: u32,
    size: u32,
    line: u32,
    at: u32,
    palette: u32,
    clamped: vec2<bool>,
    mirror: vec2<bool>,
    mask: vec2<u32>,
    shift: vec2<u32>,
    low: vec2<i32>,
    high: vec2<i32>,
}

fn tile(n: u32) -> Tile {
    let k = 40u + 6u * n;
    let a = st(k);
    let b = st(k + 1u);
    return Tile(
        a & 7u, (a >> 3u) & 3u, (a >> 5u) & 0x1FFu, (a >> 14u) & 0x1FFu, (a >> 23u) & 15u,
        vec2<bool>((b & 1u) != 0u, (b & 2u) != 0u),
        vec2<bool>((b & 4u) != 0u, (b & 8u) != 0u),
        vec2<u32>((b >> 4u) & 15u, (b >> 8u) & 15u),
        vec2<u32>((b >> 12u) & 15u, (b >> 16u) & 15u),
        vec2<i32>(i32(st(k + 2u)), i32(st(k + 3u))),
        vec2<i32>(i32(st(k + 4u)), i32(st(k + 5u))),
    );
}

fn byte(at: u32) -> u32 {
    let k = at & 0xFFFu;
    return (tmem[texture + (k >> 2u)] >> (24u - 8u * (k & 3u))) & 0xFFu;
}
fn half(at: u32) -> u32 {
    let k = at & 0x7FFu;
    return (tmem[texture + (k >> 1u)] >> (16u - 16u * (k & 1u))) & 0xFFFFu;
}
fn raw(t: ptr<function, Tile>, at: vec2<i32>) -> u32 {
    let s = u32(at.x);
    let odd = u32(at.y) & 1u;
    let base = ((*t).line * u32(at.y) + (*t).at) & 0x1FFu;
    let limit = select(0xFFFu, 0x7FFu, mode(47u));
    switch ((*t).size) {
        case 0u: {
            let b = byte(((base * 8u + (s >> 1u)) ^ (odd * 4u)) & limit);
            return select(b >> 4u, b & 15u, (s & 1u) != 0u);
        }
        case 1u: { return byte(((base * 8u + s) ^ (odd * 4u)) & limit); }
        default: { return half(((base * 4u + s) ^ (odd * 2u)) & (limit >> 1u)); }
    }
}
fn looked_up(index: u32) -> u32 {
    return half(0x400u + (index & 0xFFu) * 4u);
}
fn rgba16(c: u32) -> vec4<i32> {
    let five = vec3<u32>(c >> 11u, c >> 6u, c >> 1u) & vec3<u32>(0x1Fu);
    return vec4<i32>(vec3<i32>((five << vec3<u32>(3u)) | (five >> vec3<u32>(2u))), select(0, 0xFF, (c & 1u) != 0u));
}
fn grey16(c: u32) -> vec4<i32> {
    return vec4<i32>(vec3<i32>(i32(c >> 8u)), i32(c & 0xFFu));
}

fn fetch(t: ptr<function, Tile>, at: vec2<i32>) -> vec4<i32> {
    let size = (*t).size;
    let format = (*t).format;
    let odd = u32(at.y) & 1u;
    let base = ((*t).line * u32(at.y) + (*t).at) & 0x1FFu;
    if (!mode(47u) && size >= 2u && (format == YUV || size == 3u)) {
        if (format == YUV) {
            let b = base * 8u + u32(at.x);
            let uv = half(((b >> 1u) ^ (odd * 2u)) & 0x3FFu);
            let y = i32(byte(((b & 0x7FFu) ^ (odd * 4u)) | 0x800u));
            return vec4<i32>(i32(uv >> 8u) - 0x80, i32(uv & 0xFFu) - 0x80, y, y);
        }
        let b = ((base * 4u + u32(at.x)) ^ (odd * 2u)) & 0x3FFu;
        let rg = half(b);
        let ba = half(b | 0x400u);
        return vec4<i32>(vec4<u32>(rg >> 8u, rg & 0xFFu, ba >> 8u, ba & 0xFFu));
    }
    let v = raw(t, at);
    if (mode(47u)) {
        var index = v;
        if (size == 0u) {
            index = ((*t).palette << 4u) | v;
        } else if (size >= 2u) {
            index = v >> 8u;
        }
        let c = looked_up(index);
        if (mode(46u)) {
            return grey16(c);
        }
        return rgba16(c);
    }
    if (size == 2u) {
        switch (format) {
            case RGBA: { return rgba16(v); }
            case GREY_ALPHA: { return grey16(v); }
            default: { return vec4<i32>(vec4<u32>(v >> 8u, v & 0xFFu, v >> 8u, v & 0xFFu)); }
        }
    }
    if (size == 1u) {
        if (format == GREY_ALPHA) {
            return vec4<i32>(vec3<i32>(i32((v >> 4u) * 0x11u)), i32((v & 15u) * 0x11u));
        }
        return vec4<i32>(i32(v));
    }
    if (format == INDEXED) {
        return vec4<i32>(i32(((*t).palette << 4u) | v));
    }
    if (format == GREY_ALPHA) {
        let i = v & 14u;
        return vec4<i32>(vec3<i32>(i32((i << 4u) | (i << 1u) | (i >> 2u))), select(0, 0xFF, (v & 1u) != 0u));
    }
    return vec4<i32>(i32(v * 0x11u));
}

struct Texel {
    at: i32,
    fraction: i32,
    // To the next one.
    next: i32,
}

fn texel(v0: i32, t: ptr<function, Tile>, axis: u32, offset: i32) -> Texel {
    let shift = (*t).shift[axis];
    var v: i32;
    if (shift < 11u) {
        v = signed(v0, 16u) >> shift;
    } else {
        v = signed(v0 << (16u - shift), 16u);
    }
    let over = v >> 3u >= (*t).high[axis];
    v = v - ((*t).low[axis] << 3u) + offset;
    var at = v >> 5u;
    var rest = v & 0x1F;
    let mask = (*t).mask[axis];
    if ((*t).clamped[axis] || mask == 0u) {
        if (over) {
            at = (((*t).high[axis] >> 2u) - ((*t).low[axis] >> 2u)) & 0x3FF;
            rest = 0;
        } else if ((v & 0x10000) != 0) {
            at = 0;
            rest = 0;
        }
    }
    if (mask == 0u) {
        return Texel(at & 0x1FFF, rest, 1);
    }
    let count = min(mask, 10u);
    let kept = (1 << count) - 1;
    if ((*t).mirror[axis]) {
        let back = (at >> count) & 1;
        let to = (at ^ -back) & kept;
        return Texel(to, rest, select(1 - 2 * back, 0, ((to - back) & kept) == kept));
    }
    let to = at & kept;
    return Texel(to, rest, select(1, -kept, to == kept));
}

fn converted(t: vec4<i32>) -> vec4<i32> {
    let u = signed(t.x, 9u);
    let v = signed(t.y, 9u);
    let y = signed(t.z, 9u);
    let k = array<i32, 4>(i32(st(18u)), i32(st(19u)), i32(st(20u)), i32(st(21u)));
    return vec4<i32>(
        y + ((k[0] * v + 0x80) >> 8u),
        y + ((k[1] * u + k[2] * v + 0x80) >> 8u),
        y + ((k[3] * u + 0x80) >> 8u),
        y,
    ) & vec4<i32>(0x1FF);
}

fn textured(at: vec2<i32>, n: u32, second: bool, previous: vec4<i32>) -> vec4<i32> {
    let filtered = mode(select(43u, 42u, second));
    let convert = second && mode(41u);
    var t = tile(n);
    let x = texel(at.x, &t, 0u, 0);
    let y = texel(at.y, &t, 1u, 0);
    let o = vec2<i32>(x.at, y.at);
    if (!filtered || !mode(45u)) {
        if (convert && !filtered) {
            return converted(previous);
        }
        let c = fetch(&t, o);
        if (filtered) {
            return c;
        }
        return converted(c);
    }
    let t1 = fetch(&t, o + vec2<i32>(x.next, 0));
    let t2 = fetch(&t, o + vec2<i32>(0, y.next));
    let upper = x.fraction + y.fraction >= 0x20;
    if (mode(44u) && x.fraction == 0x10 && y.fraction == 0x10) {
        let t0 = fetch(&t, o);
        let t3 = fetch(&t, o + vec2<i32>(x.next, y.next));
        return ((t0 + t1 + t2 + t3 + 2) >> vec4<u32>(2u)) & vec4<i32>(0x1FF);
    }
    let corner = fetch(&t, select(o, o + vec2<i32>(x.next, y.next), upper));
    let a = select(t1, t2, upper) - corner;
    let b = select(t2, t1, upper) - corner;
    if (convert) {
        let q = vec3<i32>(signed(previous.x, 9u), signed(previous.y, 9u), signed(previous.z, 9u));
        return (q.z + ((q.x * a + q.y * b + 0x80) >> vec4<u32>(8u))) & vec4<i32>(0x1FF);
    }
    let ga = select(x.fraction, 0x20 - x.fraction, upper);
    let gb = select(y.fraction, 0x20 - y.fraction, upper);
    return (corner + ((ga * a + gb * b + 0x10) >> vec4<u32>(5u))) & vec4<i32>(0x1FF);
}

// The two tiles, and how far between them.
fn levels(at: vec3<i32>, here: vec2<i32>) -> vec3<i32> {
    let flags = prims[prim];
    let first = i32((flags >> 1u) & 7u);
    let count = i32((flags >> 4u) & 7u);
    let sharpen = mode(49u);
    let detail = mode(50u);
    var most = 0;
    for (var way = 0u; way < 2u; way++) {
        var d: vec3<i32>;
        if (way == 0u) {
            d = vec3<i32>(step_of(S), step_of(T), step_of(W));
        } else {
            d = vec3<i32>(p(44u), p(45u), p(46u)) & vec3<i32>(~0x7FFF);
        }
        let next = divided(at + d);
        for (var k = 0; k < 2; k++) {
            var far = signed(next[k], 17u) - signed(here[k], 17u);
            if ((far & 0x20000) != 0) {
                far = ~far & 0x1FFFF;
            }
            most = max(most, far);
        }
    }
    var lod = most & 0x7FFF;
    if ((most & 0x1C000) != 0) {
        lod |= 0x4000;
    }
    if ((lod & 0x4000) != 0 || ((here.x | here.y) & 0x60000) != 0) {
        lod = 0x7FFF;
    } else {
        lod = max(lod, i32(st(14u)));
    }
    let near = lod < 32;
    let whole = u32((lod >> 5u) & 0xFF);
    var level = 0;
    if (whole != 0u) {
        level = i32(firstLeadingBit(whole));
    }
    let far = (lod & 0x6000) != 0 || level >= count;
    var fraction = ((lod << 3u) >> u32(level)) & 0xFF;
    if (!sharpen && !detail) {
        if (far) {
            fraction = 0xFF;
        } else if (near) {
            fraction = 0;
        }
    }
    if (sharpen && near) {
        fraction |= 0x100;
    }
    if (!mode(48u)) {
        return vec3<i32>(first, (first + 1) & 7, fraction);
    }
    let base = first + select(level, count, far);
    var a = base;
    var b = base + 1;
    if (detail) {
        a = select(base + 1, base, near);
        b = select(base + 1, base + 2, !far && !near);
    } else if (far || (!sharpen && near)) {
        b = base;
    }
    return vec3<i32>(a & 7, b & 7, fraction);
}

// The combiner.

var<private> inputs: array<vec4<i32>, 6>;
var<private> level: i32;
var<private> grain: i32;

fn nine(v: vec4<i32>) -> vec4<i32> {
    return ((v + 0x80) & vec4<i32>(0x1FF)) - 0x80;
}
fn key(k: u32) -> vec3<i32> {
    return vec3<i32>(i32(st(24u + k)), i32(st(27u + k)), i32(st(30u + k)));
}
fn alpha(n: u32) -> i32 {
    if (n < 6u) {
        return inputs[n].w;
    }
    return select(0, 0x100, n == 6u);
}

// `c`: eight choices of four bits (colours', then alpha's), but the third
// of the colours', of five, apart.
fn combined(c: u32, m: u32) -> vec4<i32> {
    var a: vec3<i32>;
    var b: vec3<i32>;
    var by: vec3<i32>;
    var d: vec3<i32>;
    switch (c & 15u) {
        case 0u, 1u, 2u, 3u, 4u, 5u: { a = inputs[c & 15u].xyz; }
        case 6u: { a = vec3<i32>(0x100); }
        case 7u: { a = vec3<i32>(grain); }
        default: {}
    }
    switch ((c >> 4u) & 15u) {
        case 0u, 1u, 2u, 3u, 4u, 5u: { b = inputs[(c >> 4u) & 15u].xyz; }
        case 6u: { b = key(1u); }
        case 7u: { b = vec3<i32>(i32(st(22u))); }
        default: {}
    }
    switch (m) {
        case 0u, 1u, 2u, 3u, 4u, 5u: { by = inputs[m].xyz; }
        case 6u: { by = key(2u); }
        case 7u, 8u, 9u, 10u, 11u, 12u: { by = vec3<i32>(inputs[m - 7u].w); }
        case 13u: { by = vec3<i32>(level); }
        case 14u: { by = vec3<i32>(i32(st(15u))); }
        case 15u: { by = vec3<i32>(i32(st(23u))); }
        default: {}
    }
    switch ((c >> 12u) & 15u) {
        case 0u, 1u, 2u, 3u, 4u, 5u: { d = inputs[(c >> 12u) & 15u].xyz; }
        case 6u: { d = vec3<i32>(0x100); }
        default: {}
    }
    var by_alpha = alpha((c >> 24u) & 15u);
    if (((c >> 24u) & 15u) == 0u) {
        by_alpha = level;
    } else if (((c >> 24u) & 15u) == 6u) {
        by_alpha = i32(st(15u));
    }
    let wa = nine(vec4<i32>(a, alpha((c >> 16u) & 15u)));
    let wb = nine(vec4<i32>(b, alpha((c >> 20u) & 15u)));
    let wd = nine(vec4<i32>(d, alpha(c >> 28u)));
    let wm = (vec4<i32>(by, by_alpha) << vec4<u32>(23u)) >> vec4<u32>(23u);
    return (((wa - wb) * wm + (wd << vec4<u32>(8u)) + 0x80) >> vec4<u32>(8u)) & vec4<i32>(0x1FF);
}

fn noise(x: i32, y: i32, n: u32) -> i32 {
    var v = (u32(x) * 0x9E3779B1u) ^ (u32(y) * 0x85EBCA77u) ^ (n * 0xC2B2AE3Du);
    v = (v ^ (v >> 15u)) * 0x2545F491u;
    return i32(v >> 16u);
}

// The pixel as it is so far: its colour as in memory (16 or 32 bits, or 8)
// and its ninth bits; its depth, the same.
var<private> now: u32;
var<private> now_ninth: u32;
var<private> deep: u32;
var<private> deep_ninth: u32;

fn blended(c: u32, source: vec4<i32>, pixel: i32, shade: i32, memory: vec4<i32>, shifts: vec2<u32>, divide: bool) -> vec4<i32> {
    var choices = array<vec4<i32>, 4>(source, memory, colour(11u), colour(10u));
    let first = choices[c & 3u];
    let second = choices[(c >> 4u) & 3u];
    var weights = array<i32, 4>(pixel, choices[3].w, shade, 0);
    var a = weights[(c >> 2u) & 3u];
    var others = array<i32, 4>(~a & 0xFF, memory.w, 0xFF, 0);
    var b = others[(c >> 6u) & 3u] >> 3u;
    a = a >> 3u;
    if (((c >> 6u) & 3u) == 1u) {
        a = (a >> shifts.x) & 0x3C;
        b = (b >> shifts.y) | 3;
    }
    let sum = (a & ~3) + (b & ~3) + 4;
    let v = first * a + second * (b + 1);
    if (!divide) {
        return (v >> vec4<u32>(5u)) & vec4<i32>(0xFF);
    }
    let by = (sum >> 2u) & 15;
    if (by == 0) {
        return vec4<i32>(0xFF);
    }
    return (((v >> vec4<u32>(2u)) & vec4<i32>(0x7FF)) / by) & vec4<i32>(0xFF);
}

const MAGIC = array<i32, 16>(0, 6, 1, 7, 4, 2, 5, 3, 3, 5, 2, 4, 7, 1, 6, 0);
const BAYER = array<i32, 16>(0, 4, 1, 5, 4, 0, 5, 1, 3, 7, 2, 6, 7, 3, 6, 2);

fn packed(z: i32) -> u32 {
    let v = u32(z) & 0x3FFFFu;
    let exponent = min(countLeadingZeros(~(v << 14u)), 7u);
    return (exponent << 11u) | ((v >> (6u - min(exponent, 6u))) & 0x7FFu);
}

fn pixel(x: i32, y: i32, l: ptr<function, Line>) {
    let covered = samples(l, x);
    if (covered == 0u) {
        return;
    }
    let along = (x - (*l).origin) * side;
    // How many samples, and the first one's place.
    var count = i32(countOneBits(covered));
    let whole = count == 8;
    var row = 0u;
    var four = (covered >> 4u) & 0xAu;
    if (four == 0u) {
        row = 1u;
        four = (covered >> 4u) & 0x5u;
    }
    if (four == 0u) {
        row = 2u;
        four = covered & 0xAu;
    }
    if (four == 0u) {
        row = 3u;
        four = covered & 0x5u;
    }
    let over = i32(min(countLeadingZeros(four) - 28u, 3u));
    let down = i32(row);
    let plan = st(33u);

    var shade: vec4<i32>;
    if ((plan & 8u) != 0u) {
        for (var k = 0u; k < 4u; k++) {
            let v = value_at(l, k, along, false) >> 14u;
            if (whole) {
                shade[k] = v >> 2u;
            } else {
                shade[k] = ((v << 2u) + (step_of(k) >> 14u) * over + (p(40u + k) >> 14u) * down) >> 4u;
            }
        }
        shade = held9(shade);
    }
    var z = i32(st(16u));
    if (!mode(2u)) {
        let v = value_at(l, Z, along, false);
        if (whole) {
            z = v >> 13u;
        } else {
            z = (((v >> 10u) << 2u) + (step_of(Z) >> 10u) * over + (p(47u) >> 10u) * down) >> 5u;
        }
        z = clamp(((z + 0x20000) & 0x7FFFF) - 0x20000, 0, 0x3FFFF);
    }
    let random = noise(x, y, prims[prim + 11u]);

    // Texture.
    var texels: array<vec4<i32>, 2>;
    level = 0;
    if ((plan & 7u) != 0u) {
        let at = vec3<i32>(value_at(l, S, along, false), value_at(l, T, along, false), value_at(l, W, along, false));
        let here = divided(at);
        let first = (prims[prim] >> 1u) & 7u;
        var tiles = vec3<i32>(i32(first), i32((first + 1u) & 7u), 0);
        if ((plan & 4u) != 0u) {
            tiles = levels(at, here);
            level = tiles.z;
        }
        let where_ = vec2<i32>(limited(here.x), limited(here.y));
        if ((plan & 1u) != 0u) {
            texels[0] = textured(where_, u32(tiles.x), false, vec4<i32>(0));
        }
        if ((plan & 2u) != 0u) {
            texels[1] = textured(where_, u32(tiles.y), true, texels[0]);
        }
    }

    // Combiner.
    let cycles = ((high >> 20u) & 3u) == 1u;
    inputs = array<vec4<i32>, 6>(vec4<i32>(0), texels[0], texels[1], colour(12u), shade, colour(13u));
    grain = ((random & 7) << 6u) | 0x20;
    if (cycles) {
        inputs[0] = combined(st(34u), st(36u) & 31u);
        inputs[1] = texels[1];
        inputs[2] = texels[0];
    } else {
        inputs[2] = texels[0];
    }
    let uncut = combined(st(35u), (st(36u) >> 8u) & 31u);
    var c = held9(uncut);
    if (mode(40u)) {
        let far = abs((uncut.xyz << vec3<u32>(23u)) >> vec3<u32>(23u));
        let inside = key(0u) - far;
        c.w = clamp(min(inside.x, min(inside.y, inside.z)), 0, 0xFF);
    }

    // Dither.
    let cell = ((y & 3) << 2u) | (x & 3);
    let colours = two(38u);
    var pattern: i32;
    if ((colours & 1u) == 0u) {
        pattern = MAGIC[cell];
    } else {
        pattern = BAYER[cell];
    }
    var dither = vec3<i32>(7);
    if (colours < 2u) {
        dither = vec3<i32>(pattern);
    } else if (colours == 2u) {
        dither = vec3<i32>(random, random >> 3u, random >> 6u) & vec3<i32>(7);
    }
    var alphas = array<i32, 4>(pattern, ~pattern & 7, (random >> 9u) & 7, 0);
    let alpha_dither = alphas[two(36u)];
    let full = select(c.w, 0x100, c.w == 0xFF);
    let scaled = (full * count + 4) >> 3u;
    if (mode(13u)) {
        c.w = min(select(count << 5u, scaled, mode(12u)), 0xFF);
    } else {
        c.w = min(full + alpha_dither, 0xFF);
    }
    if (mode(12u)) {
        count = (scaled >> 5u) & 15;
    }
    shade.w = min(shade.w + alpha_dither, 0xFF);
    if (mode(0u) && c.w < select(colour(11u).w, (random >> 4u) & 0xFF, mode(1u))) {
        return;
    }
    if (select((covered & 0x80u) == 0u, count == 0, mode(3u))) {
        return;
    }

    // Memory, as it is.
    var memory = vec4<i32>(0);
    var there = 7;
    if (job.size == 2u) {
        if (job.format == 0u) {
            let v = i32(now);
            memory = vec4<i32>(((v >> 8u) & 0xF8) | (v >> 13u), ((v >> 3u) & 0xF8) | ((v >> 8u) & 7), ((v << 2u) & 0xF8) | ((v >> 3u) & 7), 0);
            there = ((v & 1) << 2u) | i32(now_ninth);
        } else {
            memory = vec4<i32>(i32(now >> 8u));
            there = i32((now >> 5u) & 7u);
        }
    } else if (job.size == 3u) {
        memory = vec4<i32>(vec4<u32>(now >> 24u, (now >> 16u) & 0xFFu, (now >> 8u) & 0xFFu, 0u));
        there = i32((now >> 5u) & 7u);
    } else {
        memory = vec4<i32>(i32(now));
    }
    if (!mode(6u)) {
        there = 7;
    }
    memory.w = there << 5u;

    // Depth.
    let dz = p(12u);
    let code = p(13u);
    let forced = mode(14u);
    let smoothed = mode(3u);
    let overflow = ((there + count) & 8) != 0;
    var blends = forced || (!overflow && smoothed);
    var shifts = vec2<u32>(0u, u32(min(0xF - code, 4)));
    if (mode(4u)) {
        let exponent = (deep >> 13u) & 7u;
        let base = 0x40000 - (0x40000 >> exponent);
        let old = i32(((deep >> 2u) & 0x7FFu) << (6u - min(exponent, 6u))) + base;
        let old_code = i32(((deep & 3u) << 2u) | deep_ninth);
        shifts = vec2<u32>(vec2<i32>(clamp(code - old_code, 0, 4), clamp(old_code - code, 0, 4)));
        var old_dz = 1 << u32(old_code);
        var coplanar = false;
        if (exponent < 3u) {
            if (old_dz == 0x8000) {
                coplanar = true;
                old_dz = 0xFFFF;
            } else {
                old_dz = max(old_dz << 1u, 16 >> exponent);
            }
        }
        let steep = (1 << firstLeadingBit(u32(dz | old_dz))) << 3u;
        let farther = coplanar || z + steep >= old;
        let nearer = coplanar || z - steep <= old;
        let infront = z < old;
        let nothing = old == 0x3FFFF;
        blends = forced || (!overflow && smoothed && farther);
        var passes: bool;
        let how = two(10u);
        if (how == 1u && infront && farther && overflow) {
            let by = firstLeadingBit(max(u32(steep & 0xFFFF), 1u));
            count = (((((old >> by) - (z >> by)) & 15) * count) >> 3u) & 15;
            passes = true;
        } else if (how < 2u) {
            passes = nothing || select(nearer, infront, overflow);
        } else if (how == 2u) {
            passes = infront || nothing;
        } else {
            passes = farther && nearer && !nothing;
        }
        if (!passes) {
            return;
        }
    }

    // Blender.
    var source = c;
    let choices = low >> 16u;
    // (Each cycle's four are every other two bits.)
    let first_cycle = ((choices >> 14u) & 3u) | (((choices >> 10u) & 3u) << 2u) | (((choices >> 6u) & 3u) << 4u) | (((choices >> 2u) & 3u) << 6u);
    var last = first_cycle;
    if (cycles) {
        last = ((choices >> 12u) & 3u) | (((choices >> 8u) & 3u) << 2u) | (((choices >> 4u) & 3u) << 4u) | ((choices & 3u) << 6u);
        source = blended(first_cycle, c, c.w, shade.w, memory, shifts, false);
    }
    var chosen = array<vec4<i32>, 4>(source, memory, colour(11u), colour(10u));
    var out: vec4<i32>;
    if (mode(7u) && !overflow) {
        out = chosen[(last >> 4u) & 3u];
    } else if (!blends || ((last & 0xCCu) == 0u && c.w >= 0xFF)) {
        out = chosen[last & 3u];
    } else {
        out = blended(last, source, c.w, shade.w, memory, shifts, !forced);
    }
    let up = min((out.xyz & vec3<i32>(0xF8)) + 8, vec3<i32>(255));
    let rgb = vec3<u32>(select(out.xyz, up, (out.xyz & vec3<i32>(7)) > dither));

    // And to memory.
    let total = there + count;
    var all: i32;
    switch (two(8u)) {
        case 0u: {
            if (!blends) {
                all = ((count - 1) & 7) | select(0, 7, ((count - 1) & 8) != 0);
            } else {
                all = select(total & 7, 7, (total & 8) != 0);
            }
        }
        case 1u: { all = total & 7; }
        case 2u: { all = 7; }
        default: { all = there; }
    }
    let cover = u32(all);
    if (job.size == 2u) {
        if (job.format == 0u) {
            now = ((rgb.x & 0xF8u) << 8u) | ((rgb.y & 0xF8u) << 3u) | ((rgb.z & 0xF8u) >> 2u) | (cover >> 2u);
        } else {
            now = (rgb.x << 8u) | (cover << 5u);
        }
        now_ninth = cover & 3u;
    } else if (job.size == 3u) {
        now = (rgb.x << 24u) | (rgb.y << 16u) | (rgb.z << 8u) | (cover << 5u);
        now_ninth = select(0u, 3u, (rgb.y & 1u) != 0u);
    } else {
        now = rgb.x & 0xFFu;
    }
    if (mode(5u)) {
        deep = (packed(z) << 2u) | (u32(code) >> 2u);
        deep_ninth = u32(code) & 3u;
    }
}

fn filled(x: i32, y: i32, l: ptr<function, Line>) {
    if (x < (*l).least || x > (*l).most) {
        return;
    }
    let c = st(9u);
    let at = job.image + (((u32(y) * job.width + u32(x)) << job.size) >> 1u);
    if (job.size == 1u) {
        now = (c >> (8u * (~at & 3u))) & 0xFFu;
    } else if (job.size == 2u) {
        now = select(c & 0xFFFFu, c >> 16u, (at & 2u) == 0u);
        now_ninth = select(0u, 3u, (now & 1u) != 0u);
    } else {
        now = c;
        now_ninth = select(0u, 3u, ((c >> 16u) & 1u) != 0u) | (select(0u, 3u, (c & 1u) != 0u) << 2u);
    }
}

fn copied(x: i32, y: i32, l: ptr<function, Line>) {
    if (x < (*l).least || x > (*l).most) {
        return;
    }
    let major = select((*l).most, (*l).least, side > 0);
    let along = (x - major) * side + max((major - (*l).origin) * side, 0);
    let quarter = along >> 2u;
    let at = divided(vec3<i32>(value_at(l, S, quarter, true), value_at(l, T, quarter, true), value_at(l, W, quarter, true)));
    var t = tile((prims[prim] >> 1u) & 7u);
    let s = texel(limited(at.x), &t, 0u, (along & 3) << 5u);
    let v = raw(&t, vec2<i32>(s.at, texel(limited(at.y), &t, 1u, 0).at));
    if (job.size == 1u) {
        var b = v;
        if (t.size == 0u) {
            b = v * 0x11u;
        } else if (t.size >= 2u) {
            b = v >> 8u;
        }
        if (mode(0u) && b < max(st(11u) & 0xFFu, 1u)) {
            return;
        }
        now = b;
        return;
    }
    var c: u32;
    if (mode(47u)) {
        var index = v;
        if (t.size == 0u) {
            index = (t.palette << 4u) | v;
        } else if (t.size >= 2u) {
            index = v >> 8u;
        }
        c = looked_up(index);
    } else if (t.size == 0u) {
        c = v * 0x1111u;
    } else if (t.size == 1u) {
        c = v * 0x101u;
    } else {
        c = v;
    }
    if (mode(0u) && (c & 1u) == 0u) {
        return;
    }
    now = c;
    now_ninth = select(0u, 3u, (c & 1u) != 0u);
}

@compute @workgroup_size(8, 8)
fn draw(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let entry = job.tiles + 2u * group.x;
    let x = (bins[entry] & 0xFFu) * 8u + local.x;
    let y = ((bins[entry] >> 8u) & 0xFFu) * 8u + local.y;
    let list = bins[entry + 1u];
    let end = list + (bins[entry] >> 16u);

    let place = y * job.width + x;
    let at = (job.image + ((place << job.size) >> 1u)) & (0xFFFFFFu & ~(((1u << job.size) >> 1u) - 1u));
    let z_at = (job.z_image + 2u * place) & 0xFFFFFEu;
    if (job.size == 1u) {
        now = read8(at);
    } else if (job.size == 2u) {
        now = read16(at);
        now_ninth = read_ninth(at);
    } else {
        now = read32(at);
        now_ninth = read_ninth(at) | (read_ninth(at + 2u) << 2u);
    }
    if (job.deep != 0u) {
        deep = read16(z_at);
        deep_ninth = read_ninth(z_at);
    }
    let was = vec4<u32>(now, now_ninth, deep, deep_ninth);

    for (var k = list; k < end; k++) {
        prim = bins[k] * PRIM;
        state = prims[prim + 10u];
        texture = prims[prim + 14u];
        high = st(0u);
        low = st(1u);
        side = select(-1, 1, (prims[prim] & 1u) != 0u);
        var l = line(i32(y));
        if (l.nothing || i32(x) < l.least || i32(x) > l.most) {
            continue;
        }
        switch ((high >> 20u) & 3u) {
            case 3u: { filled(i32(x), i32(y), &l); }
            case 2u: { copied(i32(x), i32(y), &l); }
            default: { pixel(i32(x), i32(y), &l); }
        }
    }

    if (now != was.x || now_ninth != was.y) {
        if (job.size == 1u) {
            write8(at, now);
        } else if (job.size == 2u) {
            write16(at, now, now_ninth);
        } else {
            write16(at, now >> 16u, now_ninth & 3u);
            write16(at + 2u, now & 0xFFFFu, now_ninth >> 2u);
        }
    }
    if (deep != was.z || deep_ninth != was.w) {
        write16(z_at, deep, deep_ninth);
    }
}

// Words the console wrote where drawings were: place, value, which bits.
// (`tiles`: where they are listed; `size`: how many.)
@compute @workgroup_size(64)
fn patch_words(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= job.size) {
        return;
    }
    let entry = job.tiles + 3u * id.x;
    let at = bins[entry];
    if (at * 4u < job.memory) {
        let mask = bins[entry + 2u];
        atomicStore(&ram[at], (atomicLoad(&ram[at]) & ~mask) | (bins[entry + 1u] & mask));
    }
}
