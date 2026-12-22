//! Syntax highlighting for diffs.
//!
//! Deferred at M1 — correct diffing first — and this is the other end of that.
//! syntect, driven a line at a time rather than a document at a time, because a
//! diff is not a document: it is two documents interleaved.
//!
//! **Two parsers, one per side.** syntect is stateful across lines — an open
//! string or block comment changes how the next line reads — so feeding it a
//! removed line and then the added line that replaced it corrupts both. The old
//! side sees context and removed lines; the new side sees context and added
//! ones. Each line is then coloured by the parser that belongs to its version
//! of the file.
//!
//! **It is still approximate, and deliberately so.** A hunk starts wherever the
//! diff starts, not at the top of the file, so a line inside a block comment
//! that opened fifty lines earlier is highlighted as code. Reading the whole
//! file to fix that means reading every blob of every commit anyone clicks on.
//! The colours are a reading aid; the text is the truth.
//!
//! **Every colour is lifted to WCAG AA.** Syntax themes dim comments on
//! purpose; measured against hideGit's row backgrounds, the worst colour in
//! every syntect theme that ships lands between 2.33:1 and 2.62:1 — below the
//! 4.5:1 `UI_SPEC` guarantees for text. Rather than drop the guarantee for the
//! one pane where people read for the longest, each colour that falls short is
//! moved along lightness, minimally, until it clears. Comments come out dimmer
//! than the code and still readable, which is the distinction they were carrying
//! anyway.
//!
//! **Context lines lose their muting.** They were dimmed to keep added and
//! removed lines forward; with highlighting on, every line carries its own
//! colours. What separates them is the marker glyph and the row background —
//! which is what `UI_SPEC` says has to carry that reading anyway, because colour
//! alone never does.

use std::ops::Range;
use std::path::Path;
use std::sync::LazyLock;

use hidegit_core::model::LineKind;
use two_face::re_exports::syntect::highlighting::{self, FontStyle, StyleModifier, ThemeSet};
use two_face::re_exports::syntect::parsing::{ParseState, ScopeStack, ScopeStackOp, SyntaxSet};
use two_face::theme::{EmbeddedLazyThemeSet, EmbeddedThemeName};

use crate::colour::Rgb;
use crate::theme::Palette;

/// Every grammar there is: syntect's own, and the ones `two-face` adds — TOML
/// and TypeScript among them, which syntect alone does not know.
static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_no_newlines);

/// Grammars that never finish some lines: the parser goes round without moving on,
/// and takes memory each time. Nothing can stop it in the middle of a line, so
/// their files are drawn plain. An empty first line does it to `Command Help`, and
/// `{ a: b@->` to `Scala`.
///
/// syntect has the cure in its repository and not yet in a release: after 5.3.0,
/// run the search in `endless.rs` and see whether this can go.
const ENDLESS: [&str; 2] = ["Command Help", "Scala"];

static THEMES: LazyLock<ThemeSet> = LazyLock::new(ThemeSet::load_defaults);

/// The themes `two-face` adds. Dracula is one, so code is coloured by the same
/// palette as everything around it.
static EXTRA_THEMES: LazyLock<EmbeddedLazyThemeSet> = LazyLock::new(two_face::theme::extra);

/// Reads the grammars and the themes, which takes tens of milliseconds the first
/// time. Called off the UI thread, before the first diff needs them.
pub fn warm_up() {
    LazyLock::force(&SYNTAXES);
    LazyLock::force(&THEMES);
    LazyLock::force(&EXTRA_THEMES);
}

/// Above this many lines in one file's diff, the file is rendered plain.
///
/// syntect is not free. The
/// number is deliberately generous — a diff this size is already a wall of text
/// nobody reads line by line — and the cost of being wrong is colour, not
/// correctness.
pub const MAX_LINES: usize = 4_000;

/// And above this many bytes. The slowest grammar takes 18 ms for each thousand,
/// which makes this some seconds of one processor, for nothing if the reader has
/// moved on: it cannot be stopped half way.
pub const MAX_BYTES: usize = 200_000;

/// And with a line longer than this, as minified code has. Colours are drawn again
/// on every frame, and those of a line of 50,000 bytes take half of one.
pub const MAX_LINE_BYTES: usize = 20_000;

/// How much there is to colour.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Extent {
    lines: usize,
    bytes: usize,
    longest: usize,
}

impl Extent {
    pub fn of<'a>(lines: impl Iterator<Item = &'a str>) -> Self {
        lines.fold(Self::default(), |sum, line| Self {
            lines: sum.lines + 1,
            bytes: sum.bytes + line.len(),
            longest: sum.longest.max(line.len()),
        })
    }

    fn is_coloured(self) -> bool {
        self.lines <= MAX_LINES && self.bytes <= MAX_BYTES && self.longest <= MAX_LINE_BYTES
    }
}

/// A run of one line that is drawn one way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Piece<'a> {
    pub text: &'a str,
    pub color: Rgb,
    pub bold: bool,
    pub italic: bool,
}

/// The two parsers a diff needs, or nothing at all.
#[derive(Debug)]
pub struct Painter {
    sides: Option<Box<Sides>>,
    palette: Palette,
}

#[derive(Debug)]
struct Sides {
    old: Side,
    new: Side,
}

/// One version of the file, as far as it has been read.
#[derive(Debug)]
struct Side {
    parser: ParseState,
    scopes: ScopeStack,
    theme: highlighting::Highlighter<'static>,
}

impl Side {
    /// `token` is a file extension. One syntect has never heard of is plain text.
    fn new(token: &str, theme: SyntaxTheme) -> Self {
        let syntax = SYNTAXES
            .find_syntax_by_token(token)
            .filter(|syntax| !ENDLESS.contains(&syntax.name.as_str()))
            .unwrap_or_else(|| SYNTAXES.find_syntax_plain_text());

        Self {
            parser: ParseState::new(syntax),
            scopes: ScopeStack::new(),
            theme: highlighting::Highlighter::new(theme.theme()),
        }
    }

    /// Reads one line, and says how each stretch of it is drawn.
    ///
    /// A line the grammar chokes on comes back in one piece rather than as an
    /// error: there is nothing to be done about it, and the text is unharmed.
    fn read(&mut self, line: &str) -> Vec<(Range<usize>, StyleModifier)> {
        #[cfg(any(test, feature = "fixtures"))]
        assert!(!line.contains(crate::contained::TRIPWIRE), "on purpose");

        let changes = self.parser.parse_line(line, &SYNTAXES).unwrap_or_default();

        // syntect says where the scope changes, so each change closes the
        // stretch before it, and the end of the line closes the last one.
        let mut runs = Vec::new();
        let mut from = 0;
        let end = (line.len(), ScopeStackOp::Noop);
        for (at, change) in changes.into_iter().chain([end]) {
            if from < at {
                runs.push((
                    from..at,
                    self.theme.style_mod_for_stack(&self.scopes.scopes),
                ));
            }
            // An operation that does not apply leaves the stack as it was,
            // which costs a colour and nothing else.
            let _ = self.scopes.apply(&change);
            from = at;
        }
        runs
    }
}

impl Painter {
    /// A painter for one file's diff.
    ///
    /// Plain — highlighting nothing — for a file with no extension to go on, or
    /// one big enough that colouring it would cost more than it is worth. An
    /// extension syntect does not know is not a failure: it resolves to plain
    /// text and every line comes back in one piece.
    pub fn new(path: &Path, extent: Extent, palette: &Palette) -> Self {
        let token = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_lowercase();

        if token.is_empty() || !extent.is_coloured() {
            return Self {
                sides: None,
                palette: *palette,
            };
        }

        let theme = theme_for(palette);

        Self {
            sides: Some(Box::new(Sides {
                old: Side::new(&token, theme),
                new: Side::new(&token, theme),
            })),
            palette: *palette,
        }
    }

    /// A painter that colours nothing, for the callers that never had a file.
    pub fn plain() -> Self {
        Self {
            sides: None,
            palette: Palette::DARK,
        }
    }

    /// The coloured pieces of one line, in order and covering all of it.
    ///
    /// Every line has to be fed, in the diff's own order, even when its spans
    /// are thrown away: the parser's state after a line depends on having seen
    /// it. That is why a removed line is still pushed through the old side even
    /// though only the new side draws below it.
    pub fn line<'a>(&mut self, kind: LineKind, source: &'a str, fallback: Rgb) -> Vec<Piece<'a>> {
        let behind = self.behind(kind);
        let whole = || {
            vec![Piece {
                text: source,
                color: fallback,
                bold: false,
                italic: false,
            }]
        };

        let Some(sides) = &mut self.sides else {
            return whole();
        };

        // Both sides see a context line, and the one that does not own this
        // line has its answer dropped.
        let runs = match kind {
            LineKind::Context => {
                let _ = sides.old.read(source);
                sides.new.read(source)
            }
            LineKind::Removed => sides.old.read(source),
            LineKind::Added => sides.new.read(source),
        };

        if runs.is_empty() {
            return whole();
        }

        // syntect reports byte ranges into the line it was given, and they are
        // character-aligned for the valid UTF-8 a `String` always holds — so
        // this should never fire. It is here because the alternative to a check
        // is a panic in the middle of a diff, and lines come out of
        // repositories rather than out of this codebase.
        if runs
            .iter()
            .any(|(range, _)| source.get(range.clone()).is_none())
        {
            return whole();
        }

        runs.into_iter()
            .filter_map(|(range, style)| {
                let font = style.font_style.unwrap_or_default();
                Some(Piece {
                    text: source.get(range)?,
                    color: style.foreground.map_or(fallback, |c| {
                        Rgb::from_rgba8(c.r, c.g, c.b, f32::from(c.a) / 255.0).readable_on(behind)
                    }),
                    bold: font.contains(FontStyle::BOLD),
                    italic: font.contains(FontStyle::ITALIC),
                })
            })
            .collect()
    }
}

impl Painter {
    /// What a line of this kind is drawn on, which is what its colour has to be
    /// readable against.
    fn behind(&self, kind: LineKind) -> Rgb {
        match kind {
            LineKind::Added => self.palette.added,
            LineKind::Removed => self.palette.removed,
            LineKind::Context => self.palette.surface,
        }
    }
}

/// Which syntect theme to colour with, decided from the palette rather than
/// from the theme's name.
///
/// A custom theme is a file somebody wrote; asking whether its background is
/// dark answers for every theme, including the ones that do not exist yet.
fn theme_for(palette: &Palette) -> SyntaxTheme {
    if palette.background.luminance() < 0.5 {
        SyntaxTheme::Dracula
    } else {
        SyntaxTheme::InspiredGitHub
    }
}

/// The syntect themes hideGit colours with, one for each kind of background.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyntaxTheme {
    Dracula,
    InspiredGitHub,
}

impl SyntaxTheme {
    fn theme(self) -> &'static highlighting::Theme {
        match self {
            Self::Dracula => EXTRA_THEMES.get(EmbeddedThemeName::Dracula),
            Self::InspiredGitHub => &THEMES.themes["InspiredGitHub"],
        }
    }
}

#[cfg(test)]
mod endless;

#[cfg(test)]
mod tests {
    use super::*;

    const RUST: &str = "let answer = 42; // and a comment";

    fn painter(name: &str) -> Painter {
        Painter::new(Path::new(name), Extent::default(), &Palette::DARK)
    }

    fn text_of(spans: &[Piece<'_>]) -> String {
        spans.iter().map(|span| span.text).collect()
    }

    #[test]
    fn a_known_extension_breaks_a_line_into_pieces() {
        let spans = painter("src/main.rs").line(LineKind::Added, RUST, Rgb::WHITE);

        assert!(spans.len() > 1, "the line was not highlighted at all");
        assert_eq!(text_of(&spans), RUST, "and every byte survived");
    }

    /// Each of these kept an earlier set of grammars, or keeps the one that is
    /// refused, going round until the memory was gone. A regression does not fail
    /// here: it never ends.
    #[test]
    fn ordinary_lines_that_once_never_ended_do() {
        for (name, source) in [
            ("a.js", "a = b /* c */"),
            ("a.js", "return a /* b\n c */"),
            ("a.html", "<script>\na = 1 /* b */\n</script>"),
            ("a.vue", "<script>\na = 1 /* b */\n</script>"),
            ("a.php", "<script>\na = 1 /* b */\n</script>"),
            ("a.help", "\nUsage: a"),
            ("a.command help", "\n"),
            ("a.scala", "{ a: b@->"),
        ] {
            let mut painter = painter(name);
            for line in source.lines() {
                let pieces = painter.line(LineKind::Added, line, Rgb::WHITE);
                assert_eq!(text_of(&pieces), line, "{name}");
            }
        }
    }

    #[test]
    fn an_unknown_extension_falls_back_to_one_plain_piece() {
        // syntect resolves an unknown token to plain text rather than failing,
        // and a file with no extension never asks it anything.
        for name in ["notes.wibble", "Makefile", "src/main.rs.bak"] {
            let spans = painter(name).line(LineKind::Added, RUST, Rgb::WHITE);
            assert_eq!(text_of(&spans), RUST, "{name} lost text");
        }

        let spans = painter("Makefile").line(LineKind::Added, RUST, Rgb::WHITE);
        assert_eq!(spans.len(), 1, "nothing to go on, so nothing is coloured");
        assert_eq!(spans[0].color, Rgb::WHITE, "the caller's colour");
    }

    #[test]
    fn a_file_past_any_of_the_budgets_is_not_coloured() {
        // The cost of being wrong here is colour, not correctness.
        let pieces = |lines: usize, bytes: usize| {
            let line = "x".repeat(bytes);
            let extent = Extent::of(std::iter::repeat_n(line.as_str(), lines));
            let mut painter = Painter::new(Path::new("src/main.rs"), extent, &Palette::DARK);
            painter.line(LineKind::Added, RUST, Rgb::WHITE).len()
        };
        assert!(pieces(MAX_LINES, 40) > 1);
        assert_eq!(pieces(MAX_LINES + 1, 1), 1, "too many lines");
        assert!(pieces(1, MAX_LINE_BYTES) > 1);
        assert_eq!(pieces(1, MAX_LINE_BYTES + 1), 1, "a line too long");
        assert_eq!(pieces(100, MAX_BYTES / 100 + 1), 1, "too much of it");
    }

    #[test]
    fn the_two_sides_do_not_corrupt_each_other() {
        // The reason there are two parsers. A removed line that opens a string
        // must not leave the added line below it inside one.
        let mut split = painter("src/main.rs");
        let _ = split.line(LineKind::Removed, "let s = \"unterminated", Rgb::WHITE);
        let after = split.line(LineKind::Added, RUST, Rgb::WHITE);

        let mut clean = painter("src/main.rs");
        let expected = clean.line(LineKind::Added, RUST, Rgb::WHITE);

        assert_eq!(
            after.len(),
            expected.len(),
            "the added line was read through the removed line's open string"
        );
    }

    #[test]
    fn a_line_with_multi_byte_characters_keeps_every_one() {
        // Byte ranges over a line that is not all ASCII. syntect aligns them to
        // characters, so this passes — and would stop passing the day it did
        // not, which is the only thing a test can honestly claim here.
        let line = "let emoji = \"🙂🙃\"; // ação, não reação";
        let spans = painter("src/main.rs").line(LineKind::Context, line, Rgb::WHITE);

        assert_eq!(text_of(&spans), line);
    }

    #[test]
    fn every_colour_the_diff_paints_clears_wcag_aa() {
        // Syntax themes dim comments on purpose: measured raw against these
        // backgrounds, the worst colour in every syntect theme that ships lands
        // between 2.33:1 and 2.62:1. `UI_SPEC` guarantees 4.5:1 for text, and
        // the diff is the pane people read for the longest, so the colours are
        // lifted rather than the guarantee dropped.
        let sample = [
            "use std::collections::BTreeMap;",
            "/// A doc comment.",
            "pub fn answer(n: u32) -> String {",
            "    let text = format!(\"{n} things\"); // trailing",
            "    if n > 0 { text } else { String::new() }",
            "}",
        ];

        for palette in [Palette::DARK, Palette::LIGHT] {
            for kind in [LineKind::Added, LineKind::Removed, LineKind::Context] {
                let mut painter =
                    Painter::new(Path::new("src/main.rs"), Extent::default(), &palette);
                let behind = painter.behind(kind);

                for line in sample {
                    for span in painter.line(kind, line, palette.text) {
                        let colour = span.color;
                        assert!(
                            colour.contrast(behind) >= 4.5,
                            "{:?} on {kind:?} is {:.2}:1",
                            span.text,
                            colour.contrast(behind)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn lifting_a_colour_moves_it_as_little_as_it_can() {
        // A colour that already clears the bar is left exactly as the theme
        // drew it, which is most of them.
        let fine = Rgb::from_rgb(1.0, 1.0, 1.0);
        assert_eq!(fine.readable_on(Palette::DARK.surface), fine);

        // And one that does not is moved just past it, not to white.
        let dim = Rgb::from_rgb(0.25, 0.27, 0.3);
        let lifted = dim.readable_on(Palette::DARK.surface);
        assert!(lifted.contrast(Palette::DARK.surface) >= 4.5);
        assert!(
            lifted.contrast(Palette::DARK.surface) < 5.0,
            "moved further than it had to: {:.2}:1",
            lifted.contrast(Palette::DARK.surface)
        );
        assert_ne!(lifted, Rgb::WHITE);
    }

    #[test]
    fn the_syntax_theme_follows_the_palette_rather_than_its_name() {
        let is_dark = |palette| {
            let theme = theme_for(palette).theme();
            let page = theme.settings.background.expect("both themes have a page");
            Rgb::from_rgba8(page.r, page.g, page.b, 1.0).luminance() < 0.5
        };

        assert!(is_dark(&Palette::DARK));
        assert!(!is_dark(&Palette::LIGHT));
    }
}
