//! The strings the views show, and how much of one fits.

use std::sync::LazyLock;

pub use hidegit_app::format::*;
use hidegit_app::i18n::Catalogue;

/// A compact age, in English, as most of what the iced screens say is.
pub fn relative_time(then: OffsetDateTime) -> String {
    static ENGLISH: LazyLock<Catalogue> = LazyLock::new(Catalogue::default);
    hidegit_app::format::relative_time(then, &ENGLISH)
}

/// Rough advance width per character at a given font size.
///
/// The canvas has no cheap text measurement, and the alternative — a shaping
/// pass per row per frame — is exactly the cost virtualisation exists to avoid.
/// Deliberately generous, so truncation errs toward cutting a character early
/// rather than overflowing into the next column.
pub const CHAR_WIDTH_RATIO: f32 = 0.62;
const NOMINAL_SIZE: f32 = crate::metrics::text::BODY;

/// Shortens `text` to fit `width` logical pixels, with an ellipsis.
pub fn truncate(text: &str, width: f32) -> String {
    let budget = (width / (NOMINAL_SIZE * CHAR_WIDTH_RATIO)).floor().max(1.0) as usize;
    let count = text.chars().count();

    if count <= budget {
        return text.to_owned();
    }

    let keep = budget.saturating_sub(1).max(1);
    let mut out: String = text.chars().take(keep).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_text_is_left_alone() {
        assert_eq!(truncate("fix: graph scroll", 400.0), "fix: graph scroll");
    }

    #[test]
    fn long_text_is_cut_with_an_ellipsis_and_never_grows() {
        let long = "a".repeat(400);
        let out = truncate(&long, 100.0);

        assert!(out.ends_with('…'));
        assert!(out.chars().count() < 20);
    }

    #[test]
    fn truncation_counts_characters_rather_than_bytes() {
        // A multi-byte summary must not be cut mid-character.
        let out = truncate("corrigir açúcar não é código", 60.0);
        assert!(out.ends_with('…'));
        assert!(out.chars().count() <= 8);
    }
}
