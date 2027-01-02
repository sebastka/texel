//! Drawing done somewhere else: on another thread, or in another worker of
//! the browser's, while the processors go on.
//!
//! What draws (`Drawer`) has a copy of the console's memory of its own, and
//! is sent, in order, the RDP's commands and what it needs of memory for
//! them. Of each page of 4 KB, one of three things is known here:
//!
//! - only ours is right (`Ours`): a page drawn on, or read as a texture, is
//!   sent first;
//! - both are (`Both`): the processor's first write makes it ours;
//! - a part of it was drawn on (`Theirs`): reading that part asks for the
//!   page and waits for it; what is written to the page meanwhile is sent
//!   too, in its turn.
//!
//! So the console finds in memory what it would if everything were drawn at
//! once, here, whatever the time drawing takes: everyone in a room has the
//! same. What is asked for is told by the map's flags, for the processor's
//! plain accesses not to have to look.

use crate::Region;
use crate::map::{DRAWN, Map, PAGE, SHARED};
use crate::ram::Ram;
use crate::rdp::{self, COPY, FILL, Modes, Rdp, bits, image, length, signed};
use crate::scan::{self, Picture};
use crate::vi::Vi;

/// The way to what draws.
pub trait Link {
    /// Takes a message for `Drawer::take`, in order. `pictures`: how many it
    /// shows at its end; what is too far behind is to be waited for.
    fn send(&mut self, message: Vec<u32>, pictures: u32);

    /// Waits for the answer to the message sent last. None: it is lost.
    fn answer(&mut self) -> Option<Vec<u32>>;

    /// The latest picture done, if it comes back.
    fn picture(&mut self) -> Option<Picture> {
        None
    }
}

// Messages are records, each of these first:

/// A page: which, and its words.
const WHOLE: u32 = 1;
/// Words written: where, how many, and they.
const WORDS: u32 = 2;
/// Bytes, one to a word.
const BYTES: u32 = 3;
/// Commands: how many, and two words of each.
const DRAW: u32 = 4;
/// A picture to show: whether it is the last one again, the region, and the
/// video interface's.
const SHOW: u32 = 5;
/// Everything from now on: memory's size in words and it, its ninth bits
/// (sixteen to a word), then how many bytes the RDP's own state is, and it.
const ALL: u32 = 6;
/// Pages wanted: how many, which.
const PAGES: u32 = 7;
/// The ninth bits and the RDP's state wanted, as in `ALL`.
const REST: u32 = 8;

const WORDS_OF_PAGE: usize = PAGE as usize / 4;
/// Messages are sent once this long, for drawing to begin.
const ENOUGH: usize = 1 << 14;
/// Pages asked for at once: pictures are read from one end to the other.
const AHEAD: u32 = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Ours,
    Both,
    /// From here to there in it.
    Theirs(u16, u16),
}

fn region_number(region: Region) -> u32 {
    match region {
        Region::Pal => 0,
        Region::Ntsc => 1,
        Region::Mpal => 2,
    }
}

/// What is followed of the commands, to know what of memory they concern.
#[derive(Default)]
struct Watch {
    modes: Modes,
    scissor: [i32; 4],
    image: [u32; 4],
    z_image: u32,
    source: [u32; 4],
    /// Lines drawn on since the image was last set, and whether depth was.
    lines: Option<(u32, u32)>,
    deep: bool,
}

impl Watch {
    /// Where the lines drawn on are in an image. (The scissor's right is
    /// drawn on too, when it fills.)
    fn place(&self, base: u32, size: u32, (top, bottom): (u32, u32)) -> (u32, u32) {
        let [left, _, right, _] = self.scissor.map(|v| (v >> 2) as u32);
        let width = self.image[2];
        let at = |x: u32, y: u32| base + ((y * width + x) << size >> 1);
        (at(left, top), at(right + 1, bottom - 1) + 1)
    }
}

/// The console's side.
pub struct Away {
    link: Box<dyn Link>,
    region: Region,
    message: Vec<u32>,
    pictures: u32,
    pages: Vec<Page>,
    /// When (by pictures shown) each page last changed there.
    changed: Vec<u32>,
    shown: u32,
    /// What the last picture was of.
    last: Vec<u32>,
    watch: Watch,
    /// It does not answer any more.
    pub lost: bool,
    /// Pages asked for, for diagnostics.
    pub asked: u64,
}

impl Away {
    pub fn new(link: Box<dyn Link>, region: Region) -> Self {
        Self {
            link,
            region,
            message: Vec::new(),
            pictures: 0,
            pages: Vec::new(),
            changed: Vec::new(),
            shown: 0,
            last: Vec::new(),
            watch: Watch::default(),
            lost: false,
            asked: 0,
        }
    }

    fn flush(&mut self) {
        if !self.message.is_empty() {
            self.link.send(std::mem::take(&mut self.message), self.pictures);
            self.pictures = 0;
        }
    }

    fn set(&mut self, map: &mut Map, page: u32, to: Page) {
        self.pages[page as usize] = to;
        map.flag(page, SHARED, to == Page::Both);
        map.flag(page, DRAWN, matches!(to, Page::Theirs(..)));
    }

    /// Everything, as it is here now.
    pub fn send_all(&mut self, ram: &Ram, map: &mut Map, rdp: &Rdp) {
        let m = &mut self.message;
        m.extend([ALL, ram.len() as u32 / 4]);
        m.extend(ram.bytes.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)));
        put_rest(m, rdp);
        self.changed = vec![self.shown; ram.len() / PAGE as usize];
        self.pages = vec![Page::Both; self.changed.len()];
        (0..self.pages.len() as u32).for_each(|page| self.set(map, page, Page::Both));
        let s = &rdp.state;
        self.watch = Watch {
            modes: s.modes,
            scissor: s.scissor,
            image: s.image,
            z_image: s.z_image,
            source: s.source,
            ..Default::default()
        };
        self.last.clear();
        self.flush();
    }

    /// All that was drawn, here: for a state.
    pub fn bring_all(&mut self, ram: &mut Ram, map: &mut Map, rdp: &mut Rdp) {
        let drawn: Vec<u32> = (0..self.pages.len() as u32)
            .filter(|p| matches!(self.pages[*p as usize], Page::Theirs(..)))
            .collect();
        self.bring(&drawn, ram, map);
        self.message.push(REST);
        self.flush();
        let Some(answer) = self.link.answer() else {
            self.lost = true;
            return;
        };
        if let Some((new, _)) = take_rest(&answer, ram.len()) {
            *rdp = new;
        }
    }

    fn bring(&mut self, which: &[u32], ram: &mut Ram, map: &mut Map) {
        if which.is_empty() {
            return;
        }
        self.message.extend([PAGES, which.len() as u32]);
        self.message.extend(which);
        self.flush();
        self.asked += which.len() as u64;
        let Some(answer) = self.link.answer() else {
            self.lost = true;
            return;
        };
        for (page, words) in which.iter().zip(answer.as_chunks::<WORDS_OF_PAGE>().0) {
            put_page(ram, *page, words);
            self.set(map, *page, Page::Both);
        }
    }

    fn range(&self, at: u32, len: u32) -> std::ops::Range<u32> {
        let end = (at + len).div_ceil(PAGE).min(self.pages.len() as u32);
        at / PAGE..end
    }

    /// This is about to be read here.
    pub fn before_read(&mut self, at: u32, len: u32, ram: &mut Ram, map: &mut Map) {
        for page in self.range(at, len) {
            let Page::Theirs(from, to) = self.pages[page as usize] else {
                continue;
            };
            let base = page * PAGE;
            if at + len <= base + u32::from(from) || base + u32::from(to) <= at {
                continue;
            }
            let more = (page..self.pages.len() as u32)
                .take(AHEAD as usize)
                .take_while(|p| matches!(self.pages[*p as usize], Page::Theirs(..)));
            let more: Vec<u32> = more.collect();
            self.bring(&more, ram, map);
        }
    }

    /// This was written here.
    pub fn after_write(&mut self, at: u32, len: u32, ram: &Ram, map: &mut Map) {
        for page in self.range(at, len) {
            match self.pages[page as usize] {
                Page::Ours => {}
                Page::Both => self.set(map, page, Page::Ours),
                Page::Theirs(..) => {
                    let from = at.max(page * PAGE);
                    let to = (at + len).min((page + 1) * PAGE);
                    self.changed[page as usize] = self.shown;
                    if from & 3 == 0 && to & 3 == 0 {
                        self.message.extend([WORDS, from, (to - from) / 4]);
                        self.message
                            .extend((from..to).step_by(4).map(|at| ram.read32(at as usize)));
                    } else {
                        self.message.extend([BYTES, from, to - from]);
                        self.message
                            .extend((from..to).map(|at| u32::from(ram.read8(at as usize))));
                    }
                }
            }
        }
    }

    /// What draws is about to read this.
    fn lend(&mut self, from: u32, to: u32, ram: &Ram, map: &mut Map) {
        for page in self.range(from, to.saturating_sub(from)) {
            if self.pages[page as usize] == Page::Ours {
                self.message.extend([WHOLE, page]);
                let base = (page * PAGE) as usize;
                let words = ram.bytes[base..base + PAGE as usize].as_chunks::<4>().0;
                self.message.extend(words.iter().map(|b| u32::from_le_bytes(*b)));
                self.changed[page as usize] = self.shown;
                self.set(map, page, Page::Both);
            }
        }
    }

    /// It is about to draw there.
    fn give(&mut self, from: u32, to: u32, ram: &Ram, map: &mut Map) {
        self.lend(from, to, ram, map);
        for page in self.range(from, to.saturating_sub(from)) {
            let base = page * PAGE;
            let mut part = (from.max(base) - base, to.min(base + PAGE) - base);
            if let Page::Theirs(from, to) = self.pages[page as usize] {
                part = (part.0.min(from.into()), part.1.max(to.into()));
            }
            self.changed[page as usize] = self.shown;
            self.set(map, page, Page::Theirs(part.0 as u16, part.1 as u16));
        }
    }

    /// The lines drawn on so far are theirs.
    fn give_lines(&mut self, ram: &Ram, map: &mut Map) {
        let Some(lines) = self.watch.lines.take() else { return };
        let w = &self.watch;
        let (from, to) = w.place(w.image[3], w.image[1], lines);
        let depth = w.deep.then(|| w.place(w.z_image, 2, lines));
        self.watch.deep = false;
        // (Past the end of memory there is nothing.)
        self.give(from, to, ram, map);
        if let Some((from, to)) = depth {
            self.give(from, to, ram, map);
        }
    }

    /// Whole commands, to be drawn there.
    pub fn draw(&mut self, words: &[u64], ram: &Ram, map: &mut Map) {
        let mut rest = words;
        while let Some(&v) = rest.first() {
            let op = bits(v, 56, 6);
            let (command, after) = rest.split_at(length(op).min(rest.len()));
            self.follow(op, command, ram, map);
            rest = after;
        }
        self.give_lines(ram, map);
        self.message.extend([DRAW, words.len() as u32]);
        self.message
            .extend(words.iter().flat_map(|v| [(v >> 32) as u32, *v as u32]));
        if self.message.len() > ENOUGH {
            self.flush();
        }
    }

    fn follow(&mut self, op: u32, c: &[u64], ram: &Ram, map: &mut Map) {
        let v = c[0];
        let w = &mut self.watch;
        let (top, bottom) = match op {
            0x08..=0x0F => (
                signed(bits(v, 0, 14) as i32, 14),
                signed(bits(v, 32, 14) as i32, 14) + 1,
            ),
            0x24 | 0x25 | 0x36 => (bits(v, 0, 12) as i32, (bits(v, 32, 12) as i32 | 3) + 1),
            0x2F => {
                w.modes = Modes(v);
                return;
            }
            0x2D | 0x3E | 0x3F => {
                self.give_lines(ram, map);
                let w = &mut self.watch;
                match op {
                    0x2D => w.scissor = [44, 32, 12, 0].map(|k| bits(v, k, 12) as i32),
                    0x3E => w.z_image = bits(v, 0, 24),
                    _ => w.image = image(v),
                }
                return;
            }
            0x3D => {
                w.source = image(v);
                return;
            }
            0x30 | 0x33 | 0x34 => {
                if let Some((from, to)) = rdp::loaded(v, w.source) {
                    self.lend(from, to, ram, map);
                }
                return;
            }
            _ => return,
        };
        let [_, first, _, last] = w.scissor;
        let (top, bottom) = (
            (top.max(first).max(0) >> 2) as u32,
            ((bottom.min(last).max(0) + 3) >> 2) as u32,
        );
        // (Fills may draw one pixel more, which is the next line's.)
        let bottom = bottom + u32::from(w.modes.cycle() >= COPY && w.scissor[2] >> 2 >= w.image[2] as i32);
        if top < bottom {
            let (from, to) = w.lines.unwrap_or((top, bottom));
            w.lines = Some((from.min(top), to.max(bottom)));
            let cycle = w.modes.cycle();
            w.deep |= cycle != COPY && cycle != FILL && (w.modes.bit(4) || w.modes.bit(5));
        }
    }

    /// The picture the registers describe is shown.
    pub fn show(&mut self, vi: &Vi, ram: &Ram, map: &mut Map) {
        let (from, to) = scan::layout(vi, self.region).map_or((0, 0), |l| l.place());
        self.lend(from, to, ram, map);
        let now: Vec<u32> = vi
            .regs
            .into_iter()
            .enumerate()
            .map(|(k, v)| if k == crate::vi::CURRENT { 0 } else { v })
            .chain([vi.odd.into()])
            .collect();
        let same = now == self.last
            && self
                .range(from, to - from)
                .all(|p| self.changed[p as usize] < self.shown);
        self.message.extend([SHOW, same.into(), region_number(self.region)]);
        self.message.extend(&now);
        self.last = now;
        self.shown += 1;
        self.pictures += 1;
        self.flush();
    }

    pub fn picture(&mut self) -> Option<Picture> {
        self.link.picture()
    }
}

pub fn put_page(ram: &mut Ram, page: u32, words: &[u32]) {
    let base = (page * PAGE) as usize;
    let Some(to) = ram.bytes.get_mut(base..base + PAGE as usize) else {
        return;
    };
    for (to, w) in to.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *to = w.to_le_bytes();
    }
}

/// The ninth bits and the RDP's state, as a message has them.
pub fn put_rest(out: &mut Vec<u32>, rdp: &Rdp) {
    out.extend(
        rdp.hidden
            .chunks(16)
            .map(|all| all.iter().rev().fold(0, |v, b| v << 2 | u32::from(b & 3))),
    );
    // (Into memory: it cannot fail.)
    let state = postcard::to_allocvec(rdp).unwrap_or_default();
    out.push(state.len() as u32);
    out.extend(
        state
            .chunks(4)
            .map(|c| c.iter().rev().fold(0, |v, b| v << 8 | u32::from(*b))),
    );
}

/// The RDP of a memory so large, and how many words it took.
fn take_rest(words: &[u32], ram: usize) -> Option<(Rdp, usize)> {
    let (hidden, rest) = words.split_at_checked(ram / 32)?;
    let (len, rest) = rest.split_first()?;
    let count = (*len as usize).div_ceil(4);
    let state: Vec<u8> = rest.get(..count)?.iter().flat_map(|w| w.to_le_bytes()).collect();
    let mut rdp: Rdp = postcard::from_bytes(state.get(..*len as usize)?).ok()?;
    rdp.hidden = hidden
        .iter()
        .flat_map(|w| (0..16).map(move |k| (w >> (2 * k) & 3) as u8))
        .collect();
    Some((rdp, hidden.len() + 1 + count))
}

/// A message's parts, for what draws.
pub enum Record<'a> {
    Page(u32, &'a [u32]),
    Words(u32, &'a [u32]),
    /// One to a word.
    Bytes(u32, &'a [u32]),
    /// Two words each.
    Draw(&'a [u32]),
    /// Whether the picture is the one before.
    Show(bool, Region, Box<Vi>),
    All(Ram, Box<Rdp>),
    Pages(&'a [u32]),
    Rest,
}

/// The first record of a message, and what follows it. None: it is not one.
pub fn record(m: &[u32]) -> Option<(Record<'_>, &[u32])> {
    let (what, m) = m.split_first()?;
    Some(match *what {
        WHOLE => {
            let (page, m) = m.split_first()?;
            let (words, m) = m.split_at_checked(WORDS_OF_PAGE)?;
            (Record::Page(*page, words), m)
        }
        WORDS | BYTES => {
            let ([at, len], m) = m.split_first_chunk()?;
            let (data, m) = m.split_at_checked(*len as usize)?;
            (
                if *what == WORDS {
                    Record::Words(*at, data)
                } else {
                    Record::Bytes(*at, data)
                },
                m,
            )
        }
        DRAW => {
            let (len, m) = m.split_first()?;
            let (words, m) = m.split_at_checked(2 * *len as usize)?;
            (Record::Draw(words), m)
        }
        SHOW => {
            let ([same, region], m) = m.split_first_chunk()?;
            let (regs, m) = m.split_first_chunk::<16>()?;
            let (odd, m) = m.split_first()?;
            let region = [Region::Pal, Region::Ntsc, Region::Mpal][*region as usize % 3];
            let mut vi = Box::new(Vi::new(region));
            (vi.regs, vi.odd) = (*regs, *odd != 0);
            (Record::Show(*same != 0, region, vi), m)
        }
        ALL => {
            let (len, m) = m.split_first()?;
            let (words, m) = m.split_at_checked(*len as usize)?;
            let ram = Ram {
                bytes: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
            };
            let (rdp, count) = take_rest(m, ram.len())?;
            (Record::All(ram, Box::new(rdp)), &m[count..])
        }
        PAGES => {
            let (count, m) = m.split_first()?;
            let (pages, m) = m.split_at_checked(*count as usize)?;
            (Record::Pages(pages), m)
        }
        REST => (Record::Rest, m),
        _ => return None,
    })
}

/// The commands of a `Record::Draw`.
pub fn commands(words: &[u32]) -> Vec<u64> {
    words
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[h, l]| u64::from(*h) << 32 | u64::from(*l))
        .collect()
}

/// A page's words.
pub fn page_words(ram: &Ram, page: u32) -> Option<impl Iterator<Item = u32>> {
    let base = (page * PAGE) as usize;
    let bytes = ram.bytes.get(base..base + PAGE as usize)?;
    Some(bytes.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)))
}

/// What draws, in software.
pub struct Drawer {
    ram: Ram,
    rdp: Rdp,
    picture: Picture,
    /// Pictures shown, and those that were another.
    pub shown: u32,
    pub changed: u32,
}

impl Default for Drawer {
    fn default() -> Self {
        Self {
            ram: Ram::new(0),
            rdp: Rdp::new(0),
            picture: Picture::default(),
            shown: 0,
            changed: 0,
        }
    }
}

impl Drawer {
    pub fn picture(&self) -> &Picture {
        &self.picture
    }

    /// Does all a message says; the answer, if it asks something. None: it
    /// is not one.
    pub fn take(&mut self, mut m: &[u32]) -> Option<Vec<u32>> {
        let mut answer = Vec::new();
        while !m.is_empty() {
            let (what, rest) = record(m)?;
            m = rest;
            match what {
                Record::Page(page, words) => put_page(&mut self.ram, page, words),
                Record::Words(at, data) => write_words(&mut self.ram, at, data),
                Record::Bytes(at, data) => write_bytes(&mut self.ram, at, data),
                Record::Draw(words) => self.rdp.run(&mut self.ram, &commands(words)),
                Record::Show(same, region, vi) => {
                    self.shown += 1;
                    if !same || self.picture.pixels.is_empty() {
                        scan::scan(&vi, region, &self.ram, &self.rdp.hidden, &mut self.picture);
                        self.changed += 1;
                    }
                }
                Record::All(ram, rdp) => (self.ram, self.rdp) = (ram, *rdp),
                Record::Pages(pages) => {
                    for page in pages {
                        answer.extend(page_words(&self.ram, *page)?);
                    }
                }
                Record::Rest => put_rest(&mut answer, &self.rdp),
            }
        }
        Some(answer)
    }
}

/// What draws, as a thread of its own runs it.
pub trait Draws {
    /// Does all a message says: the answer, if it asks something, and the
    /// picture, if there is a new one. None: it cannot.
    fn draws(&mut self, message: &[u32]) -> Option<(Vec<u32>, Option<Picture>)>;
}

impl Draws for Drawer {
    fn draws(&mut self, message: &[u32]) -> Option<(Vec<u32>, Option<Picture>)> {
        let was = self.changed;
        let answer = self.take(message)?;
        Some((answer, (self.changed != was).then(|| self.picture.clone())))
    }
}

pub fn write_words(ram: &mut Ram, at: u32, data: &[u32]) {
    data.iter()
        .enumerate()
        .for_each(|(k, v)| ram.write32(at as usize + 4 * k, *v));
}

pub fn write_bytes(ram: &mut Ram, at: u32, data: &[u32]) {
    data.iter()
        .enumerate()
        .for_each(|(k, v)| ram.write8(at as usize + k, *v as u8));
}

/// A thread that draws.
#[cfg(not(target_arch = "wasm32"))]
pub mod thread {
    use super::{Draws, Link};
    use crate::scan::Picture;
    use std::sync::mpsc::{Receiver, Sender, channel};

    /// Pictures it may have left to draw when the next is asked for.
    const BEHIND: u32 = 1;

    pub struct Thread {
        to: Option<Sender<(Vec<u32>, u32)>>,
        answers: Receiver<Vec<u32>>,
        pictures: Receiver<Option<Picture>>,
        latest: Option<Picture>,
        behind: u32,
        running: Option<std::thread::JoinHandle<()>>,
    }

    impl Thread {
        /// `make` makes what draws, on the thread.
        pub fn start<D: Draws>(make: impl FnOnce() -> D + Send + 'static) -> std::io::Result<Self> {
            let (to, messages) = channel::<(Vec<u32>, u32)>();
            let (answer, answers) = channel();
            let (show, pictures) = channel();
            let running = std::thread::Builder::new().name("n64-rdp".to_owned()).spawn(move || {
                let mut drawer = make();
                while let Ok((message, count)) = messages.recv() {
                    let Some((reply, mut picture)) = drawer.draws(&message) else {
                        return;
                    };
                    if !reply.is_empty() && answer.send(reply).is_err() {
                        return;
                    }
                    for k in 0..count {
                        let new = if k + 1 == count { picture.take() } else { None };
                        if show.send(new).is_err() {
                            return;
                        }
                    }
                }
            })?;
            Ok(Self {
                to: Some(to),
                answers,
                pictures,
                latest: None,
                behind: 0,
                running: Some(running),
            })
        }

        fn shown(&mut self, picture: Option<Picture>) {
            self.behind -= 1;
            if picture.is_some() {
                self.latest = picture;
            }
        }
    }

    impl Link for Thread {
        fn send(&mut self, message: Vec<u32>, pictures: u32) {
            if let Some(to) = &self.to {
                // (Gone: the next answer tells.)
                let _ = to.send((message, pictures));
            }
            self.behind += pictures;
            while let Ok(p) = self.pictures.try_recv() {
                self.shown(p);
            }
            while self.behind > BEHIND {
                let Ok(p) = self.pictures.recv() else { return };
                self.shown(p);
            }
        }

        fn answer(&mut self) -> Option<Vec<u32>> {
            self.answers.recv().ok()
        }

        fn picture(&mut self) -> Option<Picture> {
            self.latest.take()
        }
    }

    impl Drop for Thread {
        fn drop(&mut self) {
            self.to = None;
            if let Some(t) = self.running.take() {
                let _ = t.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rdp::random::{Random, drawing, setting, start};

    /// What draws, at once.
    struct Here {
        drawer: Drawer,
        answer: Option<Vec<u32>>,
    }

    impl Link for Here {
        fn send(&mut self, message: Vec<u32>, _pictures: u32) {
            self.answer = self.drawer.take(&message);
        }
        fn answer(&mut self) -> Option<Vec<u32>> {
            self.answer.take()
        }
    }

    /// Random drawings, with the processor reading and writing all around
    /// them: it finds the same as if they were drawn here.
    #[test]
    fn found_as_if_drawn_here() {
        const SIZE: usize = 0x8_0000;
        for case in 1..=150 {
            let mut r = Random::new(case);
            let mut ram = Ram::new(SIZE);
            (0..SIZE).step_by(4).for_each(|at| ram.write32(at, r.any() as u32));
            let mut here = Ram {
                bytes: ram.bytes.clone(),
            };
            let (mut rdp, mut map) = (Rdp::new(SIZE), Map::new(SIZE));
            let link = Here {
                drawer: Drawer::default(),
                answer: None,
            };
            let mut away = Away::new(Box::new(link), Region::Ntsc);
            away.send_all(&ram, &mut map, &rdp);
            let mut list = start();
            list.extend((0..40).map(|_| setting(&mut r)));
            for step in 0..30 {
                list.extend((0..r.below(5)).map(|_| setting(&mut r)).collect::<Vec<_>>());
                list.extend(drawing(&mut r));
                away.draw(&list, &ram, &mut map);
                rdp.run(&mut here, &list);
                list.clear();
                for _ in 0..r.below(30) {
                    let at = (0x8_0000_u64.min(0x1_0000 + r.below(0x5_0000)) & !3) as usize;
                    if r.below(3) == 0 {
                        let (v, at) = (r.any() as u8, at + r.below(4) as usize);
                        ram.write8(at, v);
                        here.write8(at, v);
                        away.after_write(at as u32, 1, &ram, &mut map);
                    } else {
                        away.before_read(at as u32, 4, &mut ram, &mut map);
                        assert_eq!(ram.read32(at), here.read32(at), "case {case}, step {step}, at {at:x}");
                    }
                }
            }
            let mut back = Rdp::new(SIZE);
            away.bring_all(&mut ram, &mut map, &mut back);
            let differs = ram.bytes.iter().zip(&here.bytes).position(|(a, b)| a != b);
            assert_eq!(differs, None, "case {case}");
            assert!(back.hidden == rdp.hidden && back.tmem == rdp.tmem && back.state == rdp.state);
        }
    }
}
