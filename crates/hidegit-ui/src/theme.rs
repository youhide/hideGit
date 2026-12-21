//! The theme's colours, as iced paints them.
//!
//! Which colours they are, and that they can be read, is decided and tested in
//! [`hidegit_app::theme`]. Nothing is chosen here.

use std::sync::{Mutex, PoisonError};

use hidegit_app::colour::Rgb;
use hidegit_app::theme as source;
use iced::Color;

pub use source::{Custom, DISABLED, HOVERED, Problem, SCRIM, Theme, ThemeError};

/// [`source::Palette`], field for field.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    /// The palette this was made from, for what works out colours of its own.
    pub source: source::Palette,
    pub background: Color,
    pub surface: Color,
    pub border: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    pub success: Color,
    pub warning: Color,
    pub danger: Color,
    pub lanes: [Color; 6],
    pub added: Color,
    pub removed: Color,
    pub selection: Color,
    pub selection_idle: Color,
}

impl Palette {
    pub fn lane(&self, index: usize) -> Color {
        colour(self.source.lane(index))
    }
}

impl From<source::Palette> for Palette {
    fn from(source: source::Palette) -> Self {
        Self {
            source,
            background: colour(source.background),
            surface: colour(source.surface),
            border: colour(source.border),
            text: colour(source.text),
            muted: colour(source.muted),
            accent: colour(source.accent),
            success: colour(source.success),
            warning: colour(source.warning),
            danger: colour(source.danger),
            lanes: source.lanes.map(colour),
            added: colour(source.added),
            removed: colour(source.removed),
            selection: colour(source.selection),
            selection_idle: colour(source.selection_idle),
        }
    }
}

/// A palette in iced's colours, for as long as anybody wants it.
///
/// Views borrow their palette for as long as the widgets they return, so it has
/// to live somewhere other than in the view. Each distinct palette is converted
/// once and never freed, which is one small value for every theme somebody
/// actually switches to.
pub fn painted(palette: &source::Palette) -> &'static Palette {
    static PAINTED: Mutex<Vec<&'static Palette>> = Mutex::new(Vec::new());

    let mut painted = PAINTED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = painted.iter().find(|known| known.source == *palette) {
        return known;
    }
    let new: &'static Palette = Box::leak(Box::new((*palette).into()));
    painted.push(new);
    new
}

pub fn colour(Rgb { r, g, b, a }: Rgb) -> Color {
    Color { r, g, b, a }
}

/// See [`source::scrim`].
pub fn scrim(palette: &Palette) -> Color {
    colour(source::scrim(&palette.source))
}

/// See [`source::focus_ring`].
pub fn focus_ring(focused: bool, palette: &Palette) -> iced::Border {
    let ring = source::focus_ring(focused, &palette.source);
    iced::Border {
        color: colour(ring.color),
        width: ring.width,
        radius: 0.0.into(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Both shipped palettes.
    pub(crate) fn palettes() -> [(&'static str, Palette); 2] {
        [
            ("dark", source::Palette::DARK.into()),
            ("light", source::Palette::LIGHT.into()),
        ]
    }

    pub(crate) fn contrast(a: Color, b: Color) -> f32 {
        let rgb = |c: Color| Rgb {
            r: c.r,
            g: c.g,
            b: c.b,
            a: c.a,
        };
        rgb(a).contrast(rgb(b))
    }

    #[test]
    fn a_palette_is_converted_once_and_kept_apart_from_the_others() {
        let dark = painted(&source::Palette::DARK);

        assert!(std::ptr::eq(dark, painted(&source::Palette::DARK)));
        assert_ne!(dark, painted(&source::Palette::LIGHT));
    }
}
