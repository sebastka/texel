//! A light gun, aimed at the picture with the mouse.

use texel_cartridge::Gun;

/// Where it points in the window, from its corner (0 to 1); None: away from
/// it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Aim {
    pub at: Option<(f32, f32)>,
    pub trigger: bool,
    /// The window's size, in pixels.
    pub window: (u32, u32),
}

impl Aim {
    /// On a picture of `size`, shown in the middle of the window, as large as
    /// fits in the shape `ratio` (None: the window's).
    pub(crate) fn on(self, size: (usize, usize), ratio: Option<f32>) -> Gun {
        let (w, h) = (self.window.0 as f32, self.window.1 as f32);
        let (pw, ph) = ratio.map_or((w, h), |r| ((h * r).min(w), (w / r).min(h)));
        let place = |v: f32, all: f32, shown: f32, dots: usize| {
            let dot = ((v * all - (all - shown) / 2.0) / shown * dots as f32).floor();
            (dot >= 0.0 && dot < dots as f32).then_some(dot as u8)
        };
        let at = self
            .at
            .and_then(|(x, y)| place(x, w, pw, size.0).zip(place(y, h, ph, size.1)));
        Gun {
            at,
            trigger: self.trigger,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gun_points_at_the_picture() {
        let aim = |x, y| Aim {
            at: Some((x, y)),
            trigger: true,
            window: (1600, 900),
        };
        let size = (256, 240);
        // (1200 pixels of 1600.)
        let four = Some(4.0 / 3.0);
        assert_eq!(aim(0.5, 0.5).on(size, four).at, Some((128, 120)));
        assert_eq!(aim(0.126, 0.0).on(size, four).at, Some((0, 0)));
        assert_eq!(aim(0.874, 0.999).on(size, four).at, Some((255, 239)));
        for away in [aim(0.1, 0.5), aim(0.9, 0.5), aim(0.5, -0.1)] {
            assert_eq!(
                away.on(size, four),
                Gun {
                    at: None,
                    trigger: true
                }
            );
        }
        assert_eq!(aim(0.1, 0.5).on(size, None).at, Some((25, 120)));
        // Before the window has a size.
        let none = Aim {
            window: (0, 0),
            ..aim(0.5, 0.5)
        };
        assert_eq!(none.on(size, four).at, None);
    }
}
