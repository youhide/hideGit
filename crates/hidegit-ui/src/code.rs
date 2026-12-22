//! Lines of code: coloured by syntax, and marked where they changed.

use std::ops::Range;
use std::path::Path;
use std::time::Duration;

use gpui::{
    AppContext as _, Context, FontStyle, FontWeight, HighlightStyle, Hsla, Rgba, SharedString,
    StyledText, Task, combine_highlights,
};
use hidegit_app::colour::Rgb;
use hidegit_app::contained::contained;
use hidegit_app::highlight::{Extent, Painter};
use hidegit_core::model::{Hunk, LineKind};

use crate::theme::Theme;

/// How far a tab moves the text. GPUI draws the character itself with no width.
const TAB: &str = "    ";

/// One line, ready to be drawn.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub text: SharedString,
    styles: Vec<(Range<usize>, HighlightStyle)>,
}

impl Line {
    pub fn draw(&self) -> StyledText {
        StyledText::new(self.text.clone()).with_highlights(self.styles.iter().cloned())
    }
}

/// How long the window waits for colours before it draws without them. Half a frame,
/// and enough for a small diff, which then never shows plain first.
const WAIT: Duration = Duration::from_millis(8);

/// Colours on another thread. A grammar can take a quarter of a second the first
/// time it is used, however little there is to read.
///
/// Gives what `colour` made if that is ready at once. If not, the caller draws the
/// lines plain and keeps the task, and `done` gets them later.
pub fn colouring<V: 'static, T: Send + 'static>(
    cx: &mut Context<V>,
    colour: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(&mut V, T) + 'static,
) -> Result<T, Task<()>> {
    let coloured = cx.background_spawn(async move { colour() });
    let later = match cx.foreground_executor().block_with_timeout(WAIT, coloured) {
        Ok(ready) => return Ok(ready),
        Err(later) => later,
    };
    Err(cx.spawn(async move |this, cx| {
        let coloured = later.await;
        // Nothing to do when the view has gone.
        let _ = this.update(cx, |this, cx| {
            done(this, coloured);
            cx.notify();
        });
    }))
}

/// Every line of a diff, by hunk.
pub fn hunks(path: &Path, hunks: &[Hunk], theme: &Theme) -> Vec<Vec<Line>> {
    coloured(path, |path| paint_hunks(path, hunks, theme))
}

/// Colours by what `path` is called, or not at all when that panics: a grammar
/// meets text here that nobody tried it on.
fn coloured<T>(path: &Path, paint: impl Fn(&Path) -> T) -> T {
    contained("the syntax highlighter", || paint(path)).unwrap_or_else(|| paint(Path::new("")))
}

fn paint_hunks(path: &Path, hunks: &[Hunk], theme: &Theme) -> Vec<Vec<Line>> {
    let lines = hunks.iter().flat_map(|hunk| &hunk.lines);
    let extent = Extent::of(lines.map(|line| line.text.as_str()));
    let palette = theme.code();
    let mut painter = Painter::new(path, extent, &palette);
    hunks
        .iter()
        .map(|hunk| {
            let mut edits = vec![None; hunk.lines.len()];
            // Without it, whole lines are what changed.
            let words = contained("the word-level diff", || hidegit_app::diff::edits(hunk));
            for (at, edit) in words.unwrap_or_default() {
                edits[at] = Some(edit);
            }
            // A carriage return is drawn only where it is part of what changed.
            // In a file that ends every line in one, it is noise.
            let ends = |line: &hidegit_core::model::DiffLine| line.text.ends_with('\r');
            let changed = || hunk.lines.iter().filter(|l| l.kind != LineKind::Context);
            let returns = changed().any(ends) && !changed().all(ends);

            hunk.lines
                .iter()
                .zip(edits)
                .map(|(line, edit)| {
                    let word = match line.kind {
                        LineKind::Added => theme.added_word,
                        _ => theme.removed_word,
                    };
                    let shown = returns && line.kind != LineKind::Context;
                    paint(
                        &mut painter,
                        palette.text,
                        line.kind,
                        &line.text,
                        edit.map(|e| (e, word)),
                        shown,
                    )
                })
                .collect()
        })
        .collect()
}

/// Every line of a file, as it is.
pub fn file<'a>(
    path: &Path,
    lines: impl Iterator<Item = &'a str> + Clone,
    theme: &Theme,
) -> Vec<Line> {
    coloured(path, |path| paint_file(path, lines.clone(), theme))
}

fn paint_file<'a>(
    path: &Path,
    lines: impl Iterator<Item = &'a str> + Clone,
    theme: &Theme,
) -> Vec<Line> {
    let palette = theme.code();
    let mut painter = Painter::new(path, Extent::of(lines.clone()), &palette);
    lines
        .map(|line| {
            paint(
                &mut painter,
                palette.text,
                LineKind::Context,
                line,
                None,
                false,
            )
        })
        .collect()
}

fn paint(
    painter: &mut Painter,
    plain: Rgb,
    kind: LineKind,
    source: &str,
    edit: Option<(Range<usize>, Hsla)>,
    returns: bool,
) -> Line {
    let pieces = painter.line(kind, source, plain);
    let syntax: Vec<_> = if let [_] = pieces.as_slice() {
        // Nothing to tell apart: it is drawn in the colour of the text.
        Vec::new()
    } else {
        let mut at = 0;
        pieces
            .into_iter()
            .map(|piece| {
                let range = at..at + piece.text.len();
                at = range.end;
                let style = HighlightStyle {
                    color: Some(
                        Rgba {
                            r: piece.color.r,
                            g: piece.color.g,
                            b: piece.color.b,
                            a: 1.,
                        }
                        .into(),
                    ),
                    font_weight: piece.bold.then_some(FontWeight::BOLD),
                    font_style: piece.italic.then_some(FontStyle::Italic),
                    ..HighlightStyle::default()
                };
                (range, style)
            })
            .collect()
    };
    let edit = edit.map(|(range, color)| {
        let style = HighlightStyle {
            background_color: Some(color),
            ..HighlightStyle::default()
        };
        (range, style)
    });

    let (text, moved) = expand(source, returns);
    let styles = combine_highlights(syntax, edit)
        .map(|(range, style)| (moved(range.start)..moved(range.end), style))
        .filter(|(range, _)| !range.is_empty())
        .collect();
    Line {
        text: text.into(),
        styles,
    }
}

/// The line as it is drawn, and where each of its bytes went.
fn expand(source: &str, returns: bool) -> (String, impl Fn(usize) -> usize + use<>) {
    let body = source.strip_suffix('\r').unwrap_or(source);
    let ending = if returns && body.len() < source.len() {
        "␍"
    } else {
        ""
    };
    let tabs: Vec<usize> = body.match_indices('\t').map(|(at, _)| at).collect();
    let mut text = body.replace('\t', TAB);
    text.push_str(ending);
    let (body, whole) = (body.len(), text.len());
    let moved = move |at: usize| {
        if at > body {
            return whole;
        }
        at + tabs.iter().take_while(|tab| **tab < at).count() * (TAB.len() - 1)
    };
    (text, moved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Palette, colour};
    use hidegit_app::contained::TRIPWIRE;
    use hidegit_core::model::DiffLine;

    fn hunk(lines: &[(LineKind, &str)]) -> Hunk {
        Hunk {
            old_start: 1,
            old_lines: 1,
            new_start: 1,
            new_lines: 1,
            header: String::new(),
            lines: lines
                .iter()
                .map(|(kind, text)| DiffLine {
                    kind: *kind,
                    old_lineno: None,
                    new_lineno: None,
                    text: (*text).to_owned(),
                    bytes: None,
                    no_newline: false,
                })
                .collect(),
        }
    }

    fn painted(name: &str, lines: &[(LineKind, &str)]) -> Vec<Line> {
        let theme = Theme::new(&Palette::DRACULA);
        hunks(Path::new(name), &[hunk(lines)], &theme).remove(0)
    }

    /// The stretches drawn on the colour of a change.
    fn marked(line: &Line) -> String {
        line.styles
            .iter()
            .filter(|(_, style)| style.background_color.is_some())
            .map(|(range, _)| &line.text[range.clone()])
            .collect()
    }

    #[test]
    fn a_tab_takes_room_and_the_mark_after_it_does_not_slip() {
        let lines = [
            (LineKind::Removed, "\tlet size\t= 12;"),
            (LineKind::Added, "\tlet size\t= 14;"),
        ];
        for name in ["a.rs", "Makefile"] {
            let lines = painted(name, &lines);
            assert_eq!(lines[0].text, "    let size    = 12;");
            assert_eq!(
                (marked(&lines[0]), marked(&lines[1])),
                ("2".into(), "4".into())
            );
        }
    }

    #[test]
    fn a_highlighter_that_panics_costs_the_colours_and_nothing_else() {
        let trip = format!("let b = \"{TRIPWIRE}\";");
        let lines = painted(
            "a.rs",
            &[(LineKind::Added, "let a = 1;"), (LineKind::Added, &trip)],
        );
        let plain = |lines: &[Line]| lines.iter().all(|line| line.styles.is_empty());
        assert!(plain(&lines), "the lines before it are plain too");
        assert_eq!(lines[1].text, trip);

        let theme = Theme::new(&Palette::DRACULA);
        let text = format!("let a = 1;\n{trip}");
        let whole: Vec<_> = text.lines().collect();
        let lines = file(Path::new("a.rs"), whole.iter().copied(), &theme);
        assert!(plain(&lines) && lines.len() == 2);
    }

    #[test]
    fn a_word_diff_that_panics_leaves_whole_lines() {
        let trip = format!("a {TRIPWIRE}");
        for (is, marked) in [("a c", true), (trip.as_str(), false)] {
            let lines = [(LineKind::Removed, "a b"), (LineKind::Added, is)];
            let lines = painted("", &lines);
            assert_eq!(lines[0].styles.is_empty(), !marked, "{is}");
            assert_eq!(lines[1].text, is);
        }
    }

    #[test]
    fn a_carriage_return_shows_only_where_it_is_the_change() {
        let changed = painted(
            "a.txt",
            &[(LineKind::Removed, "one\r"), (LineKind::Added, "one")],
        );
        assert_eq!(changed[0].text, "one␍");
        assert_eq!(marked(&changed[0]), "␍");
        assert_eq!(changed[1].text, "one");

        let everywhere = painted(
            "a.txt",
            &[(LineKind::Removed, "one\r"), (LineKind::Added, "two\r")],
        );
        assert_eq!(everywhere[0].text, "one");
    }

    #[test]
    fn code_is_readable_on_the_word_that_changed() {
        let source = "    let text = format!(\"{n} things\"); // trailing";
        for palette in [Palette::DRACULA, Palette::ALUCARD] {
            let theme = Theme::new(&palette);
            for (kind, behind) in [
                (LineKind::Added, theme.added_word),
                (LineKind::Removed, theme.removed_word),
                (LineKind::Context, theme.window),
            ] {
                let lines = hunks(Path::new("a.rs"), &[hunk(&[(kind, source)])], &theme);
                let styles = &lines[0][0].styles;
                assert!(styles.len() > 3, "not coloured");
                for (range, style) in styles {
                    let Some(ink) = style.color else { continue };
                    let ratio = colour(ink).contrast(colour(behind));
                    let text = &source[range.clone()];
                    // Rounded through another colour space on its way here.
                    assert!(ratio >= 4.45, "{text:?} on {kind:?}: {ratio:.2}");
                }
            }
        }
    }
}
