//! The mouse as the right stick. A stick says how fast to turn, a mouse how
//! far: what the mouse moved is kept, and played back as the stick pushed
//! for as long as it takes. (The website does the same: mouse.ts.)

use std::time::{Duration, Instant};

/// The mouse's way, in pixels, that a stick pushed fully plays in 1 ms.
const FULL: f32 = 0.7;
/// The way left is played back over about this long (ms): longer is
/// smoother, and later.
const SMOOTH_MS: f32 = 35.0;
/// No more than this is kept (ms, the stick pushed fully): the camera must
/// not turn on long after the hand stopped.
const LATE_MS: f32 = 120.0;
/// Games take a stick pushed less than about this for one at rest.
const REST: f32 = 0.25;
/// Less than this is nothing: the stick comes to rest.
const LEAST: f32 = 0.03;

#[derive(Default)]
pub(crate) struct Mouse {
    x: f32,
    y: f32,
    taken: Option<Instant>,
    /// The console has a mouse of its own: what this one moved (pixels),
    /// and its left and right buttons, for it instead.
    plain: bool,
    way: [f32; 2],
    buttons: [bool; 2],
    /// The window it moves in, in pixels.
    pub(crate) window: (u32, u32),
}

impl Mouse {
    pub(crate) fn moved(&mut self, dx: f32, dy: f32) {
        if self.plain && dx.is_finite() && dy.is_finite() {
            self.way = [self.way[0] + dx, self.way[1] + dy];
            return;
        }
        let (x, y) = (self.x + dx, self.y + dy);
        if !(x.is_finite() && y.is_finite()) {
            return;
        }
        let keep = (LATE_MS * FULL / x.hypot(y)).min(1.0);
        (self.x, self.y) = (x * keep, y * keep);
    }

    pub(crate) fn rest(&mut self) {
        (self.x, self.y) = (0.0, 0.0);
        self.buttons = [false; 2];
    }

    /// For a console with a mouse of its own, or as the stick.
    pub(crate) fn set_plain(&mut self, on: bool) {
        self.plain = on;
        self.way = [0.0; 2];
        self.rest();
    }

    /// Whether it took a button (0: the left one).
    pub(crate) fn button(&mut self, k: usize, pressed: bool) -> bool {
        if self.plain && k < 2 {
            self.buttons[k] = pressed;
        }
        self.plain
    }

    /// What it moved since last asked, in dots of a picture of `size` shown
    /// in the shape `ratio` (None: the window's), and its buttons. Less than
    /// a dot is kept for later.
    pub(crate) fn take_way(&mut self, size: (usize, usize), ratio: Option<f32>) -> ([i16; 2], [bool; 2]) {
        let (w, h) = (self.window.0 as f32, self.window.1 as f32);
        let (pw, ph) = ratio.map_or((w, h), |r| ((h * r).min(w), (w / r).min(h)));
        let dots = [size.0 as f32 / pw.max(1.0), size.1 as f32 / ph.max(1.0)];
        let mut out = [0; 2];
        for ((out, way), dots) in out.iter_mut().zip(&mut self.way).zip(dots) {
            let whole = (*way * dots).trunc();
            *way -= whole / dots;
            *out = whole as i16;
        }
        (out, self.buttons)
    }

    /// The stick (as `Pad::axes` has it) from now on, until asked again.
    pub(crate) fn take(&mut self, now: Instant) -> [u8; 2] {
        // (After a pause, or a slow frame: not a long push.)
        let since = self.taken.replace(now).map_or(Duration::ZERO, |t| now - t);
        self.stick(since.as_secs_f32().min(0.05) * 1000.0)
    }

    fn stick(&mut self, ms: f32) -> [u8; 2] {
        let way = self.x.hypot(self.y);
        let pushed = (way / (SMOOTH_MS * FULL)).min(1.0);
        if pushed < LEAST {
            return [128; 2];
        }
        let left = (1.0 - pushed * ms * FULL / way).max(0.0);
        let out = (REST + (1.0 - REST) * pushed) / way;
        let stick = [self.x, self.y].map(|v| ((v * out + 1.0) * 127.5).round() as u8);
        self.x *= left;
        self.y *= left;
        stick
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a camera turning by the stick's push, past where games start,
    /// makes of it.
    fn played(mouse: &mut Mouse, frames: u32) -> f32 {
        (0..frames)
            .map(|_| {
                let x = f32::from(mouse.stick(16.7)[0]) / 127.5 - 1.0;
                ((x.abs() - REST) / (1.0 - REST)).max(0.0) * x.signum() * 16.7 * FULL
            })
            .sum()
    }

    #[test]
    fn a_console_with_a_mouse() {
        let mut mouse = Mouse::default();
        assert!(!mouse.button(0, true));
        mouse.set_plain(true);
        mouse.window = (1024, 896);
        mouse.moved(-9.0, 4.0);
        assert!(mouse.button(1, true));
        let four = Some(256.0 / 224.0);
        assert_eq!(mouse.take_way((256, 224), four), ([-2, 1], [false, true]));
        mouse.moved(-3.0, 0.0);
        assert_eq!(mouse.take_way((256, 224), four), ([-1, 0], [false, true]));
        mouse.rest();
        assert_eq!(mouse.take_way((256, 224), None), ([0, 0], [false; 2]));
        assert_eq!(mouse.stick(16.7), [128; 2]);
    }

    #[test]
    fn the_camera_goes_as_far_as_the_mouse() {
        for way in [10.0, -50.0, 80.0] {
            let mut mouse = Mouse::default();
            mouse.moved(way, 0.0);
            let turned = played(&mut mouse, 40);
            assert!((turned - way).abs() < 3.0, "{way}: {turned}");
            // At rest then.
            assert_eq!(mouse.stick(16.7), [128, 128]);
        }
    }

    #[test]
    fn a_flick_does_not_turn_on_for_long() {
        let mut mouse = Mouse::default();
        mouse.moved(5000.0, -5000.0);
        let first = mouse.stick(16.7);
        assert!(first[0] > 210 && first[1] < 45, "{first:?}");
        played(&mut mouse, 18);
        assert_eq!(mouse.stick(16.7), [128, 128]);
        mouse.moved(50.0, 0.0);
        mouse.rest();
        assert_eq!(mouse.stick(16.7), [128, 128]);
    }
}
