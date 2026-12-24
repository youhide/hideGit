//! Diffs of text that leave out changes of whitespace.
//!
//! The lines are compared without it, and drawn as they are in their files.

use std::collections::BTreeMap;
use std::ops::Range;

use gix::diff::blob::{
    Algorithm, Diff, IndentHeuristic, IndentLevel, InternedInput, SliderHeuristic as _, Token,
    sources::byte_lines,
};

use super::gix_read::{drawn, text_of, whole};
use crate::error::GitError;
use crate::model::{DiffLine, FileDiffContent, LineKind};

/// How wide a tab is where a change could be drawn in several places, as in Git.
const TAB: u8 = 8;

/// What changed between two texts apart from whitespace.
pub(super) fn ignored(old: &[u8], new: &[u8]) -> Result<FileDiffContent, GitError> {
    let real = InternedInput::new(byte_lines(old), byte_lines(new));
    let (old, new) = (without(old), without(new));
    let bare = InternedInput::new(byte_lines(&old), byte_lines(&new));
    let diff = compare(&bare, &real);

    let kept = (0..)
        .zip(&real.before)
        .filter(|(at, _)| !diff.is_removed(*at));
    let there = (0..).zip(&real.after).filter(|(at, _)| !diff.is_added(*at));
    let hides = kept.zip(there).any(|((_, old), (_, new))| old != new);
    if !hides {
        // Then a patch can be made of it, so it is the very diff that is made without
        // this. The other may have put a change one line up or down.
        let hunks = whole(&real)?;
        return Ok(FileDiffContent::Text { hunks });
    }
    if diff.hunks().next().is_none() {
        return Ok(FileDiffContent::WhitespaceOnly);
    }

    let mut hunks = drawn(&diff, &real)?;
    let mut before = BTreeMap::new();
    for line in hunks.iter_mut().flat_map(|hunk| &mut hunk.lines) {
        let (LineKind::Context, Some(was), Some(is)) =
            (line.kind, line.old_lineno, line.new_lineno)
        else {
            continue;
        };
        let now = real.after[is as usize - 1];
        if real.before[was as usize - 1] != now {
            let (text, bytes, no_newline) = text_of(real.interner[now]);
            let now = DiffLine {
                text,
                bytes,
                no_newline,
                ..*line
            };
            before.insert(was, std::mem::replace(line, now));
        }
    }
    Ok(FileDiffContent::Abridged { hunks, before })
}

/// `text` with as many lines and no whitespace in them, that is what Git takes for it.
fn without(text: &[u8]) -> Vec<u8> {
    let is_kept = |byte: &u8| !matches!(byte, b' ' | b'\t' | b'\r');
    let mut bare = Vec::with_capacity(text.len() + 1);
    bare.extend(text.iter().copied().filter(is_kept));
    // The newline at the end is whitespace too. And a last line of nothing but spaces
    // is still a line.
    if !text.is_empty() && !text.ends_with(b"\n") {
        bare.push(b'\n');
    }
    bare
}

/// Compares the `bare` lines, and puts each change where the indentation of the `real`
/// ones says that it reads best.
fn compare(bare: &InternedInput<&[u8]>, real: &InternedInput<&[u8]>) -> Diff {
    let mut diff = Diff::compute(Algorithm::Histogram, bare);
    let mut indented = IndentHeuristic::new(|line: Token| {
        IndentLevel::for_ascii_line(real.interner[line].iter().copied(), TAB)
    });
    let best = |lines: &[Token], change: Range<u32>, earliest: u32| {
        // It is asked about the one side and then about the other.
        let is_new = std::ptr::eq(lines.as_ptr(), bare.after.as_ptr());
        let lines = if is_new { &real.after } else { &real.before };
        indented.best_slider_end(lines, change, earliest)
    };
    diff.postprocess_with(&bare.before, &bare.after, best);
    diff
}
