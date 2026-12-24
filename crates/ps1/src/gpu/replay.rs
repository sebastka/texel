//! Scaled drawing in software, from what the GPU records (`Gpu::set_recording`):
//! the same drawing as the GPU's own scaled pass, elsewhere (in a browser,
//! another worker: another core). Its VRAMs: the scaled one it draws, and
//! the native one textures are read from, as the recorder sends it.
//!
//! Precise triangles (`Command::Precise`) are drawn as the GPU renderer
//! draws them (`Raster::exact_triangle`).
//!
//! Deferred (`Gpu::set_deferred`), the native VRAM is drawn here too, from
//! the primitives recorded for it, and transfers and copies change it here,
//! their masks checked against it: the recorder's is brought up to date
//! from it (`native`) when read.
//!
//! For the GPU renderer (`for_gpu`), only the native VRAM is drawn here,
//! deferred, and the commands are passed on (`take_forwarded`) as recorded
//! without deferral: with the native VRAM the GPU reads textures from, as
//! the recorder sends it then (uploads of what was drawn, before textured
//! primitives read it), copies' and transfers' mask checks made here.

use super::{
    Command, Display, Picture, PixelMode, Prim, Raster, Spans, Transfer, VRAM_HEIGHT, VRAM_WIDTH, Vertex, display_15,
    display_rgba, reads_area, upload_of, wrapping_area,
};

pub struct Replay {
    scale: usize,
    hires: Box<[u16]>,
    native: Box<[u16]>,
    /// Deferred drawing (see `Command::Deferred`), and where primitives
    /// go (`Command::Target`: native, scaled).
    deferred: bool,
    target: (bool, bool),
    /// For the GPU renderer (see `for_gpu`): no scaled VRAM here.
    forward: Option<Forward>,
    /// Deferred at native resolution, the scaled VRAM is the native one
    /// (`native` stands for it): primitives are recorded once for both
    /// (`Command::Target`), and fills, copies and transfers change both
    /// alike, until a precise triangle, which is drawn into the scaled one
    /// only (see `unshare`).
    shared: bool,
}

/// What a `Replay` for the GPU renderer passes on (see `for_gpu`): the
/// commands, and the native area drawn here since the GPU was last sent
/// it (inclusive), as the recorder keeps it without deferral.
#[derive(Default)]
struct Forward {
    out: Vec<Command>,
    dirty: Option<[i32; 4]>,
}

impl Default for Replay {
    fn default() -> Self {
        Self::new()
    }
}

impl Replay {
    pub fn new() -> Self {
        Self {
            scale: 1,
            hires: vec![0; VRAM_WIDTH * VRAM_HEIGHT].into_boxed_slice(),
            native: vec![0; VRAM_WIDTH * VRAM_HEIGHT].into_boxed_slice(),
            deferred: false,
            target: (false, true),
            forward: None,
            shared: false,
        }
    }

    /// The native VRAM only, for the GPU renderer, which draws the scaled
    /// one: what it is to run is passed on (`take_forwarded`).
    pub fn for_gpu() -> Self {
        Self {
            hires: Box::new([]),
            forward: Some(Forward::default()),
            ..Self::new()
        }
    }

    /// For the GPU renderer (see `for_gpu`): the commands to run there
    /// since the last call, in order.
    pub fn take_forwarded(&mut self) -> Vec<Command> {
        self.forward
            .as_mut()
            .map(|f| std::mem::take(&mut f.out))
            .unwrap_or_default()
    }

    /// The native VRAM (1024 by 512 pixels), as drawn so far.
    pub fn native(&self) -> &[u16] {
        &self.native
    }

    pub fn scale(&self) -> usize {
        self.scale
    }

    /// Runs recorded commands, in order.
    pub fn apply(&mut self, commands: &[Command]) {
        for c in commands {
            if self.forward.is_some() {
                self.forward_command(c);
            } else {
                self.command(c);
            }
        }
    }

    /// Runs a recorded command.
    fn command(&mut self, c: &Command) {
        {
            match c {
                Command::Upload { x, y, w, h, data } => {
                    let (x, w) = (*x as usize, *w as usize);
                    for row in 0..*h as usize {
                        let at = (*y as usize + row) * VRAM_WIDTH + x;
                        self.native[at..at + w].copy_from_slice(&data[row * w..row * w + w]);
                    }
                }
                Command::Rescale { scale } => {
                    let s = (*scale as usize).clamp(1, super::MAX_SCALE);
                    self.scale = s;
                    if self.forward.is_some() {
                        return;
                    }
                    self.shared = false;
                    self.hires = vec![0; VRAM_WIDTH * VRAM_HEIGHT * s * s].into_boxed_slice();
                    for y in 0..VRAM_HEIGHT {
                        for x in 0..VRAM_WIDTH {
                            let v = self.native[y * VRAM_WIDTH + x];
                            self.block(x, y, v, false);
                        }
                    }
                }
                Command::Vertices { .. }
                | Command::Triangle { .. }
                | Command::Rect { .. }
                | Command::Line { .. }
                | Command::Precise { .. } => {
                    // Drawn into the scaled VRAM only: it is its own from now.
                    if self.shared && self.target == (false, true) {
                        self.unshare();
                    }
                    for &native in self.targets() {
                        self.draw(c, native);
                    }
                }
                Command::Target { native, scaled } => {
                    // The VRAMs part (a precise triangle follows).
                    if (*native, *scaled) != (true, true) {
                        self.unshare();
                    }
                    self.target = (*native, *scaled);
                }
                Command::Deferred { on } => {
                    if !*on {
                        self.unshare();
                    }
                    self.deferred = *on;
                    self.target = (false, true);
                    self.shared = *on && self.scale == 1 && self.forward.is_none();
                }
                Command::Fill { x, y, w, h, color } => {
                    for row in 0..*h {
                        let ny = ((y + row) & 0x1ff) as usize;
                        for col in 0..*w {
                            let nx = ((x + col) & 0x3ff) as usize;
                            if self.deferred {
                                self.native[ny * VRAM_WIDTH + nx] = *color;
                            }
                            self.block(nx, ny, *color, false);
                        }
                    }
                }
                Command::Copy {
                    sx,
                    sy,
                    dx,
                    dy,
                    w,
                    h,
                    check_mask,
                    set_mask,
                    skipped,
                } => {
                    let area = (*sx, *sy, *dx, *dy, *w, *h);
                    if self.deferred {
                        let skipped = self.copy_native(area, *check_mask, *set_mask);
                        if !self.shared {
                            self.copy(area, *check_mask, *set_mask, &skipped);
                        }
                    } else {
                        self.copy(area, *check_mask, *set_mask, skipped);
                    }
                }
                Command::Write {
                    x,
                    y,
                    w,
                    first,
                    check_mask,
                    pixels,
                    ..
                } => {
                    for (k, &p) in pixels.iter().enumerate() {
                        let i = first + k as u32;
                        let nx = ((x + i % w) & 0x3ff) as usize;
                        let ny = ((y + i / w) & 0x1ff) as usize;
                        if self.deferred {
                            // The mask checked here, the native VRAM written.
                            let at = ny * VRAM_WIDTH + nx;
                            if *check_mask && self.native[at] & 0x8000 != 0 {
                                continue;
                            }
                            self.native[at] = p as u16;
                        } else if p & 0x1_0000 != 0 {
                            continue;
                        }
                        self.block(nx, ny, p as u16, *check_mask);
                    }
                }
            }
        }
    }

    /// Draws a recorded primitive into the native VRAM (`native`) or the
    /// scaled one: the area drawn (inclusive), when known.
    fn draw(&mut self, c: &Command, native: bool) -> Option<[i32; 4]> {
        let s = if native { 1 } else { self.scale as i32 };
        match c {
            Command::Vertices { pixel, v, area } => {
                let v = v.map(|[x, y, r, g, b, u, v]| Vertex {
                    x,
                    y,
                    r,
                    g,
                    b,
                    u,
                    v,
                    ..Vertex::default()
                });
                let area = [area[0] * s, area[1] * s, area[2] * s + s - 1, area[3] * s + s - 1];
                let mut r = self.raster(native, pixel.check_mask, pixel.set_mask, area);
                r.triangle_prim(v, pixel.prim, pixel.textured, pixel.shaded);
                r.bounds
            }
            Command::Triangle { pixel, spans } => {
                let mut r = self.raster(native, pixel.check_mask, pixel.set_mask, [0, 0, 0, 0]);
                triangle(&mut r, *spans, &pixel.prim, pixel.textured, pixel.shaded);
                r.bounds
            }
            Command::Rect {
                pixel,
                x0,
                y0,
                xs,
                xe,
                ys,
                ye,
                u,
                v,
                color,
                flip,
            } => {
                let vertex = Vertex {
                    u: *u,
                    v: *v,
                    r: color.0,
                    g: color.1,
                    b: color.2,
                    ..Vertex::default()
                };
                let bbox = (*xs, *xe, *ys, *ye);
                let mut r = self.raster(native, pixel.check_mask, pixel.set_mask, [0, 0, 0, 0]);
                if pixel.textured {
                    r.rect_rows::<true>(vertex, (*x0, *y0), bbox, *flip, &pixel.prim);
                } else {
                    r.rect_rows::<false>(vertex, (*x0, *y0), bbox, *flip, &pixel.prim);
                }
                (xs <= xe && ys <= ye).then_some([*xs, *ys, *xe, *ye])
            }
            Command::Line { pixel, a, b, area } => {
                let mut r = self.raster(native, pixel.check_mask, pixel.set_mask, *area);
                r.line_scaled(*a, *b, pixel.shaded, &pixel.prim);
                r.bounds
            }
            Command::Precise { pixel, vertices, bbox } => {
                let mut r = self.raster(native, pixel.check_mask, pixel.set_mask, *bbox);
                r.exact_triangle(vertices, *bbox, pixel.textured, pixel.shaded, &pixel.prim);
                r.bounds
            }
            _ => None,
        }
    }

    /// For the GPU renderer (see `for_gpu`): runs a recorded command on the
    /// native VRAM, and passes on what the GPU is to run, as recorded
    /// without deferral.
    fn forward_command(&mut self, c: &Command) {
        if !self.deferred {
            // The recorder keeps the native VRAM, and sends it: as recorded
            // (uploads go to the native VRAM here too, for 24-bit pictures).
            self.command(c);
            self.pass(c.clone());
            return;
        }
        match c {
            Command::Upload { .. } => {
                self.command(c);
                self.pass(c.clone());
            }
            // The scaled VRAM made from the native one, or the recorder's
            // native VRAM its own again: the GPU's brought up to date first.
            Command::Rescale { .. } | Command::Deferred { .. } => {
                self.send_dirty();
                self.command(c);
                self.pass(c.clone());
            }
            Command::Target { .. } => self.command(c),
            Command::Vertices { pixel, v, area } => {
                let (native, scaled) = self.target;
                if native && let Some(b) = self.draw(c, true) {
                    self.mark_dirty(b);
                }
                if scaled {
                    // At native resolution, for both: set up here, as the
                    // recorder would without deferral.
                    let mut set_up = Vec::new();
                    let v = v.map(|[x, y, r, g, b, u, v]| Vertex {
                        x,
                        y,
                        r,
                        g,
                        b,
                        u,
                        v,
                        ..Vertex::default()
                    });
                    let mut r = Raster {
                        target: &mut [],
                        tex: None,
                        scale: 1,
                        stride: VRAM_WIDTH,
                        area: (area[0], area[1], area[2], area[3]),
                        check_mask: pixel.check_mask,
                        set_mask: pixel.set_mask,
                        tex_window: 0,
                        pixels: 0,
                        bounds: None,
                        rec: Some(&mut set_up),
                        count: false,
                        precise: false,
                        both: false,
                    };
                    r.triangle_prim(v, pixel.prim, pixel.textured, pixel.shaded);
                    for p in set_up {
                        self.sync_texture(pixel);
                        self.pass(p);
                    }
                }
            }
            Command::Triangle { pixel, .. }
            | Command::Rect { pixel, .. }
            | Command::Line { pixel, .. }
            | Command::Precise { pixel, .. } => {
                let (native, scaled) = self.target;
                if native && let Some(b) = self.draw(c, true) {
                    self.mark_dirty(b);
                }
                if scaled {
                    self.sync_texture(pixel);
                    self.pass(c.clone());
                }
            }
            Command::Fill { x, y, w, h, .. } => {
                self.command(c);
                self.mark_dirty(wrapping_area(*x, *y, *w, *h));
                self.pass(c.clone());
            }
            Command::Copy {
                sx,
                sy,
                dx,
                dy,
                w,
                h,
                check_mask,
                set_mask,
                ..
            } => {
                let skipped = self.copy_native((*sx, *sy, *dx, *dy, *w, *h), *check_mask, *set_mask);
                self.mark_dirty(wrapping_area(*dx, *dy, *w, *h));
                self.pass(Command::Copy {
                    sx: *sx,
                    sy: *sy,
                    dx: *dx,
                    dy: *dy,
                    w: *w,
                    h: *h,
                    check_mask: *check_mask,
                    set_mask: *set_mask,
                    skipped,
                });
            }
            Command::Write {
                x,
                y,
                w,
                h,
                first,
                check_mask,
                pixels,
            } => {
                // As `command` writes them, each with whether the native
                // destination's mask kept it (bit 16).
                let pixels = pixels
                    .iter()
                    .enumerate()
                    .map(|(k, &p)| {
                        let i = first + k as u32;
                        let nx = ((x + i % w) & 0x3ff) as usize;
                        let ny = ((y + i / w) & 0x1ff) as usize;
                        let at = ny * VRAM_WIDTH + nx;
                        if *check_mask && self.native[at] & 0x8000 != 0 {
                            return p | 0x1_0000;
                        }
                        self.native[at] = p as u16;
                        p & 0xffff
                    })
                    .collect();
                self.mark_dirty(wrapping_area(*x, *y, *w, *h));
                self.pass(Command::Write {
                    x: *x,
                    y: *y,
                    w: *w,
                    h: *h,
                    first: *first,
                    check_mask: *check_mask,
                    pixels,
                });
            }
        }
    }

    /// For the GPU renderer: a command passed on.
    fn pass(&mut self, c: Command) {
        // Deferral is this side's.
        let deferral = matches!(
            c,
            Command::Deferred { .. } | Command::Target { .. } | Command::Vertices { .. }
        );
        if let Some(f) = &mut self.forward
            && !deferral
        {
            f.out.push(c);
        }
    }

    /// For the GPU renderer: a native area drawn here (inclusive).
    fn mark_dirty(&mut self, r: [i32; 4]) {
        if let Some(f) = &mut self.forward {
            f.dirty = Some(super::union(f.dirty, r));
        }
    }

    /// For the GPU renderer: the native area drawn since it was last sent.
    fn send_dirty(&mut self) {
        if let Some(f) = &mut self.forward
            && let Some(d) = f.dirty.take()
            && let Some(upload) = upload_of(&self.native, d)
        {
            f.out.push(upload);
        }
    }

    /// For the GPU renderer: the native VRAM a textured primitive reads, if
    /// drawn since it was last sent (as the recorder's `sync_texture`).
    fn sync_texture(&mut self, pixel: &PixelMode) {
        let Some(d) = self.forward.as_ref().and_then(|f| f.dirty) else {
            return;
        };
        let p = &pixel.prim;
        let base = (p.base_x as u32, p.base_y as u32);
        if pixel.textured && reads_area(d, p.depth, base, (p.clut_x, p.clut_row / VRAM_WIDTH)) {
            self.send_dirty();
        }
    }

    /// The displayed picture, RGBA8888, into `out`: its size.
    pub fn render_display(&self, d: Display, out: &mut Vec<u8>) -> (usize, usize) {
        display_rgba(d, self.scale, self.scaled(), &self.native, out)
    }

    /// The displayed picture as the scaled VRAM holds it (see
    /// `display_15`; `None`: `render_display`).
    pub fn picture<'a>(&'a self, d: Display, wrapped: &'a mut Vec<u16>) -> Option<Picture<'a>> {
        display_15(d, self.scale, self.scaled(), wrapped)
    }

    /// The VRAMs primitives are drawn into (`Command::Target`), as `raster`
    /// takes them: native first.
    fn targets(&self) -> &'static [bool] {
        if self.forward.is_some() || self.shared {
            return if self.target.0 { &[true] } else { &[] };
        }
        match self.target {
            (true, true) => &[true, false],
            (true, false) => &[true],
            (false, true) => &[false],
            (false, false) => &[],
        }
    }

    /// The scaled VRAM as it is (see `shared`).
    fn scaled(&self) -> &[u16] {
        if self.shared { &self.native } else { &self.hires }
    }

    /// The scaled VRAM its own again (see `shared`): the native one, as it
    /// is.
    fn unshare(&mut self) {
        if self.shared {
            self.hires.copy_from_slice(&self.native);
            self.shared = false;
        }
    }

    /// A raster for the native VRAM (`native`), or the scaled one.
    fn raster(&mut self, native: bool, check_mask: bool, set_mask: bool, area: [i32; 4]) -> Raster<'_> {
        if native {
            // As the recorder drew it: native, textures from itself.
            return Raster {
                target: &mut self.native,
                tex: None,
                scale: 1,
                stride: VRAM_WIDTH,
                area: (area[0], area[1], area[2], area[3]),
                check_mask,
                set_mask,
                tex_window: 0,
                pixels: 0,
                bounds: None,
                rec: None,
                count: false,
                precise: false,
                both: false,
            };
        }
        let s = self.scale;
        Raster {
            target: &mut self.hires,
            tex: Some(&self.native),
            scale: s as i32,
            stride: VRAM_WIDTH * s,
            area: (area[0], area[1], area[2], area[3]),
            check_mask,
            set_mask,
            tex_window: 0,
            pixels: 0,
            bounds: None,
            rec: None,
            count: false,
            precise: false,
            both: false,
        }
    }

    /// A native pixel's block (`masked`: keeping pixels with the mask bit).
    fn block(&mut self, x: usize, y: usize, v: u16, masked: bool) {
        if self.forward.is_some() || self.shared {
            return;
        }
        let s = self.scale;
        let stride = VRAM_WIDTH * s;
        for dy in 0..s {
            let row = (y * s + dy) * stride + x * s;
            for p in &mut self.hires[row..row + s] {
                if masked && *p & 0x8000 != 0 {
                    continue;
                }
                *p = v;
            }
        }
    }

    /// A VRAM copy in the native VRAM, as the software GPU does it: the
    /// pixels its destination's mask kept (indices in it).
    fn copy_native(
        &mut self,
        (sx, sy, dx, dy, w, h): (u32, u32, u32, u32, u32, u32),
        check_mask: bool,
        set_mask: bool,
    ) -> Vec<u32> {
        let mut src = Transfer {
            x: sx,
            y: sy,
            w,
            h,
            i: 0,
        };
        let mut dst = Transfer {
            x: dx,
            y: dy,
            w,
            h,
            i: 0,
        };
        let mut skipped = Vec::new();
        while let (Some((fx, fy)), Some((tx, ty))) = (src.next(), dst.next()) {
            let v = self.native[fy * VRAM_WIDTH + fx];
            let p = &mut self.native[ty * VRAM_WIDTH + tx];
            if check_mask && *p & 0x8000 != 0 {
                skipped.push(dst.i - 1);
                continue;
            }
            *p = v | (u16::from(set_mask) << 15);
        }
        skipped
    }

    /// A VRAM copy, in the software GPU's order, but the pixels the native
    /// mask kept.
    fn copy(
        &mut self,
        (sx, sy, dx, dy, w, h): (u32, u32, u32, u32, u32, u32),
        check_mask: bool,
        set_mask: bool,
        skipped: &[u32],
    ) {
        if self.forward.is_some() {
            return;
        }
        let s = self.scale;
        let stride = VRAM_WIDTH * s;
        let mut src = Transfer {
            x: sx,
            y: sy,
            w,
            h,
            i: 0,
        };
        let mut dst = Transfer {
            x: dx,
            y: dy,
            w,
            h,
            i: 0,
        };
        let mut skip = skipped.iter().peekable();
        while let (Some((fx, fy)), Some((tx, ty))) = (src.next(), dst.next()) {
            if skip.next_if(|&&k| k == dst.i - 1).is_some() {
                continue;
            }
            for by in 0..s {
                for bx in 0..s {
                    let from = (fy * s + by) * stride + fx * s + bx;
                    let to = (ty * s + by) * stride + tx * s + bx;
                    let v = self.hires[from];
                    if check_mask && self.hires[to] & 0x8000 != 0 {
                        continue;
                    }
                    self.hires[to] = v | (u16::from(set_mask) << 15);
                }
            }
        }
    }
}

fn triangle(r: &mut Raster, spans: Spans, prim: &Prim, textured: bool, shaded: bool) {
    match (textured, shaded) {
        (true, true) => r.triangle_spans::<true, true>(spans, prim),
        (true, false) => r.triangle_spans::<true, false>(spans, prim),
        (false, true) => r.triangle_spans::<false, true>(spans, prim),
        (false, false) => r.triangle_spans::<false, false>(spans, prim),
    }
}
