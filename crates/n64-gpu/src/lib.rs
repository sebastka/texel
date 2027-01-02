//! The RDP on the graphics card: `GpuDrawer` takes the messages
//! `texel_n64::away::Drawer` takes, answers the same, and shows the same
//! pictures, to the last bit: a room's members may each draw with either.
//!
//! Commands are still read here, and textures loaded into texture memory
//! here: what goes to the card are triangles and rectangles, each with the
//! state and the texture memory as they were (`rdp.wgsl` draws them). Those
//! onto one image make a batch, sorted into tiles of 8×8 pixels: a batch is
//! one run of the shader, over the tiles something touches.
//!
//! The console's memory is both here and on the card. Each page of it is the
//! same in both, or newer here (the console wrote to it: it goes to the card
//! before the next batch that touches it), or newer there (drawn on: it
//! comes back when the console, a texture or the picture asks for it).
//!
//! What cannot be drawn by pixels that do not wait for one another (depth
//! and colours in the same memory, lines that run into the next) is drawn by
//! the software RDP instead, on pages brought back.

mod batch;
mod card;

use batch::Batch;
pub use card::Poker;
use card::{Card, Op};
use std::collections::BTreeMap;
use std::future::Future;
use std::ops::Range;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use texel_n64::Region;
use texel_n64::away::{self, Record};
use texel_n64::map::PAGE;
use texel_n64::ram::Ram;
use texel_n64::rdp::edges::{Edges, Z, steepness};
use texel_n64::rdp::pixel::{Plan, in_order};
use texel_n64::rdp::{self, COPY, FILL, Rdp};
use texel_n64::scan::{self, Picture};
use texel_n64::vi::{ORIGIN, Vi};

/// Words of a page, and those of its ninth bits.
const WORDS: u32 = PAGE / 4;
const NINTHS: u32 = PAGE / 32;
/// Primitives' words given to the card at once: it starts on them while
/// more are made.
const ENOUGH: usize = 1 << 16;
/// The same of texture memories.
const ENOUGH_TEXTURES: usize = 1 << 20;

/// Where a page is newer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Same,
    Here,
    There,
}

/// A picture on its way from the card.
pub type Shown = Pin<Box<dyn Future<Output = Picture>>>;

/// What came of a message.
#[derive(Default)]
pub struct Taken {
    pub answer: Vec<u32>,
    /// Pictures other than the last ones, to await in their order.
    pub pictures: Vec<Shown>,
}

pub struct GpuDrawer {
    card: Card,
    ram: Ram,
    rdp: Rdp,
    pages: Vec<Page>,
    plan: Plan,
    batch: Batch,
    /// Words written over what was drawn: value, and which bits.
    patches: BTreeMap<u32, (u32, u32)>,
    /// Where the state and texture memory are in what is to be sent, while
    /// they are the same.
    state_at: Option<u32>,
    texture_at: Option<u32>,
    /// The last picture: a field is drawn between the lines of the other.
    picture: Arc<Mutex<Picture>>,
    any_shown: bool,
    /// Counted, for the curious: batches, drawings, those in software, and
    /// times it waited for the card.
    pub counts: [u64; 4],
}

impl GpuDrawer {
    /// On this machine's best card (natively).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new_blocking() -> Result<Self, String> {
        pollster::block_on(Self::new())
    }

    pub async fn new() -> Result<Self, String> {
        Ok(Self {
            card: Card::new().await?,
            ram: Ram::new(0),
            rdp: Rdp::new(0),
            pages: Vec::new(),
            plan: Plan::default(),
            batch: Batch::default(),
            patches: BTreeMap::new(),
            state_at: None,
            texture_at: None,
            picture: Arc::default(),
            any_shown: false,
            counts: [0; 4],
        })
    }

    /// The card's name, when it says.
    pub fn adapter(&self) -> &str {
        &self.card.adapter
    }

    /// The card went away, or refused something: nothing it gives counts.
    pub fn is_lost(&self) -> bool {
        self.card.is_lost()
    }

    /// To ask the card with, while `take` or a picture is awaited.
    pub fn poker(&self) -> Poker {
        self.card.poker()
    }

    /// What it refused, if it said.
    pub fn refused(&self) -> Option<String> {
        self.card.refused()
    }

    /// Does all a message says, as `Drawer::take`. None: it is not one.
    pub async fn take(&mut self, mut m: &[u32]) -> Option<Taken> {
        let mut out = Taken::default();
        while !m.is_empty() {
            let (what, rest) = away::record(m)?;
            m = rest;
            match what {
                Record::Page(page, words) => self.put_page(page, words),
                Record::Words(at, data) => {
                    self.before_write(at, 4 * data.len() as u32);
                    away::write_words(&mut self.ram, at, data);
                    for (k, v) in data.iter().enumerate() {
                        self.patch(at / 4 + k as u32, *v, !0);
                    }
                }
                Record::Bytes(at, data) => {
                    self.before_write(at, data.len() as u32);
                    away::write_bytes(&mut self.ram, at, data);
                    for (k, v) in (at..).zip(data) {
                        let shift = 24 - 8 * (k & 3);
                        self.patch(k / 4, (v & 0xFF) << shift, 0xFF << shift);
                    }
                }
                Record::Draw(words) => self.run(&away::commands(words)).await,
                Record::Show(same, region, vi) => {
                    if !same || !self.any_shown {
                        self.any_shown = true;
                        out.pictures.push(self.show(*vi, region));
                    }
                }
                Record::All(ram, rdp) => {
                    self.batch = Batch::default();
                    self.patches.clear();
                    (self.state_at, self.texture_at) = (None, None);
                    self.pages = vec![Page::Here; ram.len().div_ceil(PAGE as usize)];
                    self.card.start(ram.len());
                    (self.ram, self.rdp) = (ram, *rdp);
                }
                Record::Pages(pages) => {
                    self.bring(pages.iter().copied()).await;
                    for page in pages {
                        out.answer.extend(away::page_words(&self.ram, *page)?);
                    }
                }
                Record::Rest => {
                    self.bring(0..self.pages.len() as u32).await;
                    away::put_rest(&mut out.answer, &self.rdp);
                }
            }
        }
        Some(out)
    }

    fn page(&self, page: u32) -> Page {
        // (Past the end of memory there is nothing to bring or send.)
        self.pages.get(page as usize).copied().unwrap_or(Page::Same)
    }

    fn is_there(&self, page: u32) -> bool {
        self.page(page) == Page::There
    }

    fn put_page(&mut self, page: u32, words: &[u32]) {
        self.before_write(page * PAGE, PAGE);
        away::put_page(&mut self.ram, page, words);
        if self.is_there(page) {
            // (Its ninth bits stay the card's.)
            let first = page * WORDS;
            self.patches.retain(|at, _| !(first..first + WORDS).contains(at));
            self.card.send(false, first, words.iter().copied());
        }
    }

    /// Memory from here is about to change: what is drawn there is drawn
    /// first, and the card is told.
    fn before_write(&mut self, at: u32, len: u32) {
        if len == 0 {
            return;
        }
        let pages = at / PAGE..(at + len - 1) / PAGE + 1;
        if self.batch.touches(&pages) {
            self.close();
        }
        for page in pages {
            if let Some(p) = self.pages.get_mut(page as usize)
                && *p == Page::Same
            {
                *p = Page::Here;
            }
        }
    }

    /// A word's bits changed: on the card, if it has the page.
    fn patch(&mut self, word: u32, v: u32, mask: u32) {
        if self.is_there(word / WORDS) {
            let e = self.patches.entry(word).or_default();
            *e = (e.0 & !mask | v & mask, e.1 | mask);
        }
    }

    fn send_patches(&mut self) {
        if self.patches.is_empty() {
            return;
        }
        let patches = std::mem::take(&mut self.patches);
        let first = self.card.bins.len() as u32;
        self.card
            .bins
            .extend(patches.iter().flat_map(|(at, (v, mask))| [*at, *v, *mask]));
        let count = patches.len() as u32;
        let memory = self.ram.len() as u32;
        self.card.ops.push(Op::Patch {
            job: [first, 0, count, 0, 0, 0, 0, memory],
            groups: count.div_ceil(64),
        });
    }

    /// Ends the batch: the pages it needs go first.
    fn close(&mut self) {
        // (Written before what comes now, and after the batch before.)
        self.send_patches();
        if self.batch.is_empty() {
            return;
        }
        let batch = std::mem::take(&mut self.batch);
        for (range, written) in batch.ranges() {
            for page in range {
                self.send_page(page);
                if let Some(p) = self.pages.get_mut(page as usize)
                    && written
                {
                    *p = Page::There;
                }
            }
        }
        self.counts[0] += 1;
        let op = batch.close(&mut self.card.bins, self.ram.len() as u32);
        self.card.ops.push(op);
        if self.card.prims.len() > ENOUGH || self.card.textures.len() > ENOUGH_TEXTURES {
            self.submit();
        }
    }

    fn submit(&mut self) {
        self.close();
        (self.state_at, self.texture_at) = (None, None);
        self.card.submit();
    }

    /// Sends a page that is newer here.
    fn send_page(&mut self, page: u32) {
        if self.page(page) != Page::Here {
            return;
        }
        self.pages[page as usize] = Page::Same;
        if let Some(words) = away::page_words(&self.ram, page) {
            self.card.send(false, page * WORDS, words);
        }
        let from = (page * PAGE / 2) as usize;
        if let Some(ninths) = self.rdp.hidden.get(from..from + PAGE as usize / 2) {
            let words = ninths
                .chunks(16)
                .map(|all| all.iter().rev().fold(0, |v, b| v << 2 | u32::from(b & 3)));
            self.card.send(true, page * NINTHS, words);
        }
    }

    /// Runs of pages newer there, among these (in order).
    fn runs(&self, pages: impl Iterator<Item = u32>) -> Vec<Range<u32>> {
        let mut runs: Vec<Range<u32>> = Vec::new();
        for page in pages.filter(|p| self.is_there(*p)) {
            match runs.last_mut() {
                Some(r) if r.end == page => r.end += 1,
                _ => runs.push(page..page + 1),
            }
        }
        runs
    }

    /// Brings pages back from the card, those of them that are newer there.
    async fn bring(&mut self, pages: impl Iterator<Item = u32> + Clone) {
        if pages.clone().any(|p| self.batch.touches(&(p..p + 1))) {
            self.close();
        }
        let runs = self.runs(pages);
        if runs.is_empty() {
            return;
        }
        self.counts[3] += 1;
        self.submit();
        let words = self.card.copy_out(&runs).await;
        put(&words, &runs, 0, &mut self.ram, &mut self.rdp.hidden);
        for page in runs.into_iter().flatten() {
            self.pages[page as usize] = Page::Same;
        }
    }

    /// Runs the RDP's commands; what is not complete waits for the rest.
    async fn run(&mut self, words: &[u64]) {
        let mut all = std::mem::take(&mut self.rdp.waiting);
        all.extend_from_slice(words);
        let mut rest = &all[..];
        while let Some(first) = rest.first() {
            let op = rdp::bits(*first, 56, 6);
            let n = rdp::length(op);
            if rest.len() < n {
                break;
            }
            let (command, after) = rest.split_at(n);
            rest = after;
            if let Some((from, to)) = rdp::loaded(*first, self.rdp.state.source) {
                let pages = from / PAGE..to.div_ceil(PAGE).min(self.pages.len() as u32);
                if self.batch.writes(&pages) {
                    self.close();
                }
                if pages.clone().any(|p| self.is_there(p)) {
                    // (With what is drawn around it: pictures are often taken
                    // as textures in pieces.)
                    let (mut from, mut to) = (pages.start, pages.end);
                    while from > 0 && self.is_there(from - 1) {
                        from -= 1;
                    }
                    while self.is_there(to) {
                        to += 1;
                    }
                    self.bring(from..to).await;
                }
            }
            match op {
                0x08..=0x0F | 0x24 | 0x25 | 0x36 => {}
                // (Their tiles change too.)
                0x30 | 0x33 | 0x34 => (self.state_at, self.texture_at) = (None, None),
                _ => self.state_at = None,
            }
            if let Some(edges) = self.rdp.command(&self.ram, command) {
                self.draw(&edges).await;
            }
        }
        self.rdp.waiting = rest.to_vec();
    }

    async fn draw(&mut self, edges: &Edges) {
        let state = &self.rdp.state;
        let modes = state.modes;
        let [_, size, width, image] = state.image;
        let cycle = modes.cycle();
        let deep = [cycle < COPY && modes.bit(4), cycle < COPY && modes.bit(5)];
        let Some(shape) = batch::Shape::new(edges, state) else {
            // (Nothing of it is drawn: it only counts.)
            self.rdp.drawn = self.rdp.drawn.wrapping_add(1);
            return;
        };
        self.counts[1] += 1;
        let lines = shape.lines.clone();
        let of = |base: u32, bytes: u32| base + lines.start * bytes..base + lines.end * bytes;
        let colours = of(image, width << size >> 1);
        let depth = if deep[0] || deep[1] {
            of(state.z_image, 2 * width)
        } else {
            0..0
        };
        let apart = (image | if depth.is_empty() { 0 } else { state.z_image }) & 7 == 0;
        // (The shader has a pixel's colour and depth as two values.)
        let one = !depth.is_empty() && image == state.z_image;
        let odd = size == 0 || cycle == COPY && size == 3 || !apart || one;
        if odd || colours.end.max(depth.end) > 1 << 24 || in_order(state, edges) {
            self.draw_here(edges, colours, depth).await;
            return;
        }
        if !self.batch.takes(state, &colours, &depth) {
            self.close();
        }
        let state = &self.rdp.state;
        if self.plan.of != (modes, state.combine) {
            self.plan = Plan::new(modes, state.combine);
        }
        let plan = &self.plan;
        let state_at = *self.state_at.get_or_insert_with(|| {
            let at = self.card.states.len() as u32;
            batch::put_state(&mut self.card.states, state, &self.rdp.tiles, plan);
            at
        });
        let textured = cycle == COPY || cycle < COPY && (plan.textures[0] || plan.textures[1] || plan.leveled);
        let texture_at = if textured {
            *self.texture_at.get_or_insert_with(|| {
                let at = self.card.textures.len() as u32;
                let words = self.rdp.tmem.as_chunks::<4>().0.iter().map(|b| u32::from_be_bytes(*b));
                self.card.textures.extend(words);
                at
            })
        } else {
            0
        };
        self.rdp.drawn = self.rdp.drawn.wrapping_add(1);
        let dz = if modes.bit(2) {
            state.primitive_dz
        } else {
            steepness(edges.dx[Z], edges.dy[Z])
        };
        let number = (self.card.prims.len() / batch::PRIM) as u32;
        batch::put_prim(&mut self.card.prims, edges, state_at, texture_at, self.rdp.drawn, dz);
        self.batch.add(number, &shape, state, (colours, depth), deep);
        // (A tile's list is counted in 16 bits.)
        if self.batch.len() >= 0xFFFF {
            self.close();
        }
        debug_assert!(cycle <= FILL);
    }

    /// Draws in software, on pages brought back.
    async fn draw_here(&mut self, edges: &Edges, colours: Range<u32>, depth: Range<u32>) {
        self.counts[2] += 1;
        let end = self.pages.len() as u32;
        let pages = |r: &Range<u32>| {
            if r.end > 1 << 24 {
                // (It goes on from the start of memory.)
                return 0..end;
            }
            // (Lines that run into the next: one more.)
            r.start / PAGE..((r.end + 0x1000).div_ceil(PAGE)).min(end)
        };
        for r in [pages(&colours), pages(&depth)] {
            self.bring(r.clone()).await;
            if self.batch.touches(&r) {
                self.close();
            }
        }
        self.rdp.fill(&mut self.ram, edges);
        for page in pages(&colours).chain(pages(&depth)) {
            self.pages[page as usize] = Page::Here;
        }
    }

    /// The picture as it is now, once the card has given its pages.
    fn show(&mut self, mut vi: Vi, region: Region) -> Shown {
        // (As all there is: what is read of it is a part only.)
        let pages = scan::layout(&vi, region).map_or(0..0, |l| {
            let (from, to) = l.place();
            let end = self.pages.len() as u32;
            (from / PAGE).min(end)..to.div_ceil(PAGE).min(end)
        });
        self.close();
        let runs = self.runs(pages.clone());
        self.submit();
        let coming = (!runs.is_empty()).then(|| self.card.copy_out(&runs));
        let (from, to) = ((pages.start * PAGE) as usize, (pages.end * PAGE) as usize);
        let mut ram = Ram {
            bytes: self.ram.bytes[from..to].into(),
        };
        let mut hidden: Box<[u8]> = self.rdp.hidden[from / 2..to / 2].into();
        if !pages.is_empty() {
            vi.regs[ORIGIN] = (vi.regs[ORIGIN] & 0xFF_FFFF).wrapping_sub(from as u32);
        }
        let picture = self.picture.clone();
        Box::pin(async move {
            if let Some(coming) = coming {
                put(&coming.await, &runs, pages.start, &mut ram, &mut hidden);
            }
            let mut picture = picture.lock().unwrap_or_else(PoisonError::into_inner);
            scan::scan(&vi, region, &ram, &hidden, &mut picture);
            picture.clone()
        })
    }
}

/// (Natively: each message waits for its pictures.)
#[cfg(not(target_arch = "wasm32"))]
impl away::Draws for GpuDrawer {
    fn draws(&mut self, message: &[u32]) -> Option<(Vec<u32>, Option<Picture>)> {
        pollster::block_on(async {
            let taken = self.take(message).await?;
            let mut last = None;
            for picture in taken.pictures {
                last = Some(picture.await);
            }
            (!self.is_lost()).then_some((taken.answer, last))
        })
    }
}

/// Puts pages as the card gave them (all runs' words, then all their ninth
/// bits) into memory that begins at page `first`.
fn put(words: &[u32], runs: &[Range<u32>], first: u32, ram: &mut Ram, hidden: &mut [u8]) {
    let count: usize = runs.iter().map(ExactSizeIterator::len).sum();
    let (words, ninths) = words.split_at(count * WORDS as usize);
    let (words, ninths) = (words.chunks(WORDS as usize), ninths.chunks(NINTHS as usize));
    for (page, (words, ninths)) in runs.iter().cloned().flatten().zip(words.zip(ninths)) {
        let at = ((page - first) * PAGE) as usize;
        if let Some(to) = ram.bytes.get_mut(at..at + PAGE as usize) {
            for (to, w) in to.as_chunks_mut::<4>().0.iter_mut().zip(words) {
                *to = w.to_le_bytes();
            }
        }
        if let Some(to) = hidden.get_mut(at / 2..(at + PAGE as usize) / 2) {
            for (to, w) in to.as_chunks_mut::<16>().0.iter_mut().zip(ninths) {
                *to = std::array::from_fn(|k| (w >> (2 * k) & 3) as u8);
            }
        }
    }
}
