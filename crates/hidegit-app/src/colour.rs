//! A colour, and the arithmetic hideGit does with one.
//!
//! Owned here rather than borrowed from a toolkit because the theme decides
//! colours and the view only paints them: the palette, its contrast guarantees
//! and the syntax highlighter all have to work with nothing on screen.

/// A colour in sRGB, each channel from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgb {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    /// Opacity. One everywhere except the few colours meant to sit over
    /// something: a scrim, a wash, and whatever a theme file gives eight digits.
    pub a: f32,
}

impl Rgb {
    pub const BLACK: Self = Self::hex(0x000000);
    pub const WHITE: Self = Self::hex(0xffffff);
    pub const TRANSPARENT: Self = Self {
        a: 0.0,
        ..Self::BLACK
    };

    /// `0xrrggbb`, the way a design writes it.
    pub const fn hex(rgb: u32) -> Self {
        Self::from_rgba8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 1.0)
    }

    pub const fn from_rgb(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    pub const fn from_rgba8(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a,
        }
    }

    /// This colour moved toward another: 0 is this one, 1 is the other.
    ///
    /// The opacity stays this colour's own, so mixing is only ever about hue
    /// and lightness.
    #[must_use]
    pub fn mix(self, toward: Self, amount: f32) -> Self {
        Self {
            r: self.r + (toward.r - self.r) * amount,
            g: self.g + (toward.g - self.g) * amount,
            b: self.b + (toward.b - self.b) * amount,
            a: self.a,
        }
    }

    /// Relative luminance, per WCAG 2.1.
    pub fn luminance(self) -> f32 {
        let channel = |v: f32| {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(self.r) + 0.7152 * channel(self.g) + 0.0722 * channel(self.b)
    }

    /// The WCAG contrast ratio between two colours, from 1 to 21.
    pub fn contrast(self, other: Self) -> f32 {
        let (a, b) = (self.luminance(), other.luminance());
        let (light, dark) = if a > b { (a, b) } else { (b, a) };
        (light + 0.05) / (dark + 0.05)
    }

    /// This colour, moved as little as necessary to clear WCAG AA on `behind`.
    ///
    /// Towards white on a dark background and towards black on a light one, by
    /// bisection: contrast is monotonic along that path, so twenty steps land
    /// within a thousandth of the least change that works. A colour already
    /// clearing the bar is returned untouched, which is most of them.
    #[must_use]
    pub fn readable_on(self, behind: Self) -> Self {
        if self.contrast(behind) >= 4.5 {
            return self;
        }

        let toward = if behind.luminance() < 0.5 {
            Self::WHITE
        } else {
            Self::BLACK
        };

        let (mut low, mut high) = (0.0_f32, 1.0_f32);
        for _ in 0..20 {
            let middle = f32::midpoint(low, high);
            if self.mix(toward, middle).contrast(behind) >= 4.5 {
                high = middle;
            } else {
                low = middle;
            }
        }

        self.mix(toward, high)
    }

    /// What to write in on top of this colour: black or white, whichever reads
    /// better.
    #[must_use]
    pub fn ink(self) -> Self {
        if self.contrast(Self::BLACK) >= self.contrast(Self::WHITE) {
            Self::BLACK
        } else {
            Self::WHITE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_reads_the_way_a_design_writes_it() {
        assert_eq!(Rgb::hex(0x1c1f26), Rgb::from_rgba8(0x1c, 0x1f, 0x26, 1.0));
    }

    #[test]
    fn mixing_runs_from_one_colour_to_the_other_and_keeps_the_opacity() {
        let from = Rgb {
            a: 0.5,
            ..Rgb::BLACK
        };

        assert_eq!(from.mix(Rgb::WHITE, 0.0), from);
        assert_eq!(from.mix(Rgb::WHITE, 0.25).r, 0.25);
        assert_eq!(
            from.mix(Rgb::WHITE, 1.0),
            Rgb {
                a: 0.5,
                ..Rgb::WHITE
            }
        );
    }

    #[test]
    fn contrast_runs_from_one_to_twenty_one_whichever_way_it_is_asked() {
        assert!((Rgb::BLACK.contrast(Rgb::WHITE) - 21.0).abs() < 0.01);
        assert!((Rgb::WHITE.contrast(Rgb::BLACK) - 21.0).abs() < 0.01);
        assert_eq!(Rgb::WHITE.contrast(Rgb::WHITE), 1.0);
    }

    #[test]
    fn ink_is_whichever_of_black_and_white_reads_better() {
        assert_eq!(Rgb::hex(0xf1fa8c).ink(), Rgb::BLACK, "a pale yellow");
        assert_eq!(Rgb::hex(0x0550ae).ink(), Rgb::WHITE, "a deep blue");
    }
}
