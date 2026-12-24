//! A file's diff as the rows a view draws.
//!
//! What a row is does not depend on the toolkit, and neither does which part of
//! a changed line really changed, so both are worked out here.

use std::ops::Range;

use hidegit_core::model::{
    ChangeStatus, DiffLine, FileDiff, FileDiffContent, Hunk, LfsPointer, LineKind,
};

use crate::format;
use crate::i18n::Catalogue;
use crate::preview::Content;
use crate::state::{DetailPane, DiffMode, OpenRepo, Section};

/// A line, as the hunk it is in and its place there.
pub type Place = (usize, usize);

/// One row of a diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    /// The heading of a hunk.
    Hunk(usize),
    /// One line, in a unified diff.
    Line(Place),
    /// The old side and the new side, in a side-by-side diff. A context line is
    /// on both, and a line with no counterpart faces nothing.
    Pair(Option<Place>, Option<Place>),
}

/// Every row of a diff, from the top.
pub fn rows(hunks: &[Hunk], mode: DiffMode) -> Vec<Row> {
    let mut rows = Vec::new();
    for (h, hunk) in hunks.iter().enumerate() {
        rows.push(Row::Hunk(h));
        match mode {
            DiffMode::Unified => rows.extend((0..hunk.lines.len()).map(|l| Row::Line((h, l)))),
            DiffMode::SideBySide => {
                for block in blocks(&hunk.lines) {
                    match block {
                        Block::Context(l) => {
                            rows.push(Row::Pair(Some((h, l)), Some((h, l))));
                        }
                        Block::Change { removed, added } => {
                            let count = removed.len().max(added.len());
                            rows.extend((0..count).map(|i| {
                                Row::Pair(
                                    removed.get(i).map(|l| (h, *l)),
                                    added.get(i).map(|l| (h, *l)),
                                )
                            }));
                        }
                    }
                }
            }
        }
    }
    rows
}

enum Block {
    Context(usize),
    /// The lines taken out, and the ones put in their place.
    Change {
        removed: Vec<usize>,
        added: Vec<usize>,
    },
}

fn blocks(lines: &[DiffLine]) -> Vec<Block> {
    let mut blocks = Vec::new();
    let (mut removed, mut added) = (Vec::new(), Vec::new());
    for (at, line) in lines.iter().enumerate() {
        match line.kind {
            LineKind::Removed => removed.push(at),
            LineKind::Added => added.push(at),
            LineKind::Context => {
                if !(removed.is_empty() && added.is_empty()) {
                    blocks.push(Block::Change {
                        removed: std::mem::take(&mut removed),
                        added: std::mem::take(&mut added),
                    });
                }
                blocks.push(Block::Context(at));
            }
        }
    }
    if !(removed.is_empty() && added.is_empty()) {
        blocks.push(Block::Change { removed, added });
    }
    blocks
}

/// The part of each line that really changed, by its place in the hunk.
///
/// Only where as many lines went as came, so that each has a counterpart. A line
/// that has little in common with its counterpart was replaced, not edited, and
/// gets nothing: marking nearly all of it says less than marking none.
pub fn edits(hunk: &Hunk) -> Vec<(usize, Range<usize>)> {
    #[cfg(any(test, feature = "fixtures"))]
    assert!(
        !hunk
            .lines
            .iter()
            .any(|line| line.text.contains(crate::contained::TRIPWIRE)),
        "on purpose"
    );

    let mut edits = Vec::new();
    for block in blocks(&hunk.lines) {
        let Block::Change { removed, added } = block else {
            continue;
        };
        if removed.len() != added.len() {
            continue;
        }
        for (old, new) in removed.into_iter().zip(added) {
            let (before, after) = (&hunk.lines[old].text, &hunk.lines[new].text);
            if let Some((was, is)) = edit(before, after) {
                edits.extend(
                    [(old, was), (new, is)]
                        .into_iter()
                        .filter(|e| !e.1.is_empty()),
                );
            }
        }
    }
    edits
}

/// What differs between two versions of a line, once what they start and end
/// with in common is set aside.
fn edit(old: &str, new: &str) -> Option<(Range<usize>, Range<usize>)> {
    let same = |a: &(char, char)| a.0 == a.1;
    let start: usize = old
        .chars()
        .zip(new.chars())
        .take_while(same)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let end: usize = old[start..]
        .chars()
        .rev()
        .zip(new[start..].chars().rev())
        .take_while(same)
        .map(|(c, _)| c.len_utf8())
        .sum();

    // Indentation is in common with almost anything.
    let shared = old[..start].trim_start().len() + old[old.len() - end..].trim().len();
    let longest = old.trim().len().max(new.trim().len());
    (shared * 3 >= longest).then(|| (start..old.len() - end, start..new.len() - end))
}

/// How many lines a diff adds and removes.
pub fn counts(file: &FileDiff) -> (usize, usize) {
    let mut counts = (0, 0);
    for line in file.content.hunks().iter().flat_map(|hunk| &hunk.lines) {
        match line.kind {
            LineKind::Added => counts.0 += 1,
            LineKind::Removed => counts.1 += 1,
            LineKind::Context => {}
        }
    }
    counts
}

/// The diff to draw: the one that is open, or what adding a file that is not
/// tracked yet would make. Without changes of whitespace, where that is wanted.
pub fn shown(repo: &OpenRepo) -> Option<&FileDiff> {
    let open = open(&repo.detail);
    let open = open.map(|file| repo.without_whitespace.instead_of(file).unwrap_or(file));
    open.or_else(|| match repo.preview.as_ref()?.content.as_ref()? {
        Content::Added(file) => Some(file),
        Content::Picture { .. } => None,
    })
}

/// The diff that is open: a commit's file, or a row of the working directory.
pub fn open(detail: &DetailPane) -> Option<&FileDiff> {
    match detail {
        DetailPane::Commit { diff, file, .. } => diff.files.get(*file),
        DetailPane::WorkingDirectory {
            staged,
            unstaged,
            selected: Some(row),
            ..
        } => match row.section {
            Section::Staged => staged.files.get(row.index),
            Section::Unstaged => unstaged.files.get(row.index),
            Section::Untracked | Section::Conflicted => None,
        },
        _ => None,
    }
}

/// What to say in place of a diff that has no lines to show.
pub fn instead(file: &FileDiff, text: &Catalogue) -> Option<String> {
    match &file.content {
        FileDiffContent::Text { hunks } if hunks.is_empty() => {
            let what = match file.status {
                ChangeStatus::Renamed { .. } => "diff.name-only",
                ChangeStatus::Copied { .. } => "diff.copy-only",
                ChangeStatus::Added | ChangeStatus::Deleted => "diff.empty-file",
                ChangeStatus::Modified | ChangeStatus::TypeChange => "diff.mode-only",
            };
            Some(text.get(what).to_owned())
        }
        FileDiffContent::Text { .. }
        | FileDiffContent::Abridged { .. }
        | FileDiffContent::Unread => None,
        FileDiffContent::WhitespaceOnly => Some(text.get("diff.whitespace-only").to_owned()),
        FileDiffContent::Binary => Some(text.get("diff.binary").to_owned()),
        FileDiffContent::TooLarge { bytes } => {
            Some(text.fill("diff.too-large", &[("size", &format::bytes(*bytes))]))
        }
        FileDiffContent::Lfs { old, new, fetched } => {
            let mut said = lfs(old.as_ref(), new.as_ref(), text);
            // Said only when the content is missing: the file on disk is then
            // the pointer, which reads as corruption rather than as an absence.
            if *fetched == Some(false) {
                said.push(' ');
                said.push_str(text.get("diff.lfs.not-fetched"));
            }
            Some(said)
        }
    }
}

/// What changed about a file kept in LFS: its size, because its content is not
/// here to compare.
fn lfs(old: Option<&LfsPointer>, new: Option<&LfsPointer>, text: &Catalogue) -> String {
    let size = |pointer: &LfsPointer| format::bytes(pointer.size);
    match (old, new) {
        (Some(old), Some(new)) if old.oid == new.oid => {
            text.fill("diff.lfs.unchanged", &[("size", &size(new))])
        }
        // Two files of one length. "4.0 KiB → 4.0 KiB" would read as no change.
        (Some(old), Some(new)) if old.size == new.size => {
            text.fill("diff.lfs.changed", &[("size", &size(new))])
        }
        (Some(old), Some(new)) => text.fill(
            "diff.lfs.resized",
            &[("old", &size(old)), ("new", &size(new))],
        ),
        (None, Some(new)) => text.fill("diff.lfs.added", &[("size", &size(new))]),
        (Some(old), None) => text.fill("diff.lfs.removed", &[("size", &size(old))]),
        (None, None) => text.get("diff.binary").to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file that was only renamed said that its permissions had changed.
    #[test]
    fn a_diff_without_lines_says_what_did_change() {
        let text = Catalogue::for_locale("en");
        let said = |status| {
            let file = FileDiff {
                path: "b".into(),
                status,
                modes: Default::default(),
                content: FileDiffContent::Text { hunks: Vec::new() },
            };
            instead(&file, &text).unwrap()
        };
        let from = "a".into();
        let renamed = said(ChangeStatus::Renamed { from });
        assert_eq!(renamed, "Only the file's name changed.");
        assert_eq!(said(ChangeStatus::Added), "This file is empty.");
        let changed = said(ChangeStatus::Modified);
        assert_eq!(changed, "Only the file's permissions changed.");

        let file = FileDiff {
            path: "b".into(),
            status: ChangeStatus::Modified,
            modes: Default::default(),
            content: FileDiffContent::WhitespaceOnly,
        };
        let spaces = instead(&file, &text).unwrap();
        assert_eq!(spaces, "Only whitespace changed in this file.");
    }

    fn hunk(lines: &[(LineKind, &str)]) -> Hunk {
        Hunk {
            old_start: 1,
            old_lines: 0,
            new_start: 1,
            new_lines: 0,
            header: "@@ -1 +1 @@".to_owned(),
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

    use LineKind::{Added, Context, Removed};

    #[test]
    fn the_two_sides_stay_level() {
        let hunks = [hunk(&[
            (Context, "a"),
            (Removed, "b"),
            (Removed, "c"),
            (Added, "d"),
            (Context, "e"),
            (Added, "f"),
        ])];
        assert_eq!(
            rows(&hunks, DiffMode::SideBySide),
            [
                Row::Hunk(0),
                Row::Pair(Some((0, 0)), Some((0, 0))),
                Row::Pair(Some((0, 1)), Some((0, 3))),
                Row::Pair(Some((0, 2)), None),
                Row::Pair(Some((0, 4)), Some((0, 4))),
                Row::Pair(None, Some((0, 5))),
            ]
        );
        assert_eq!(rows(&hunks, DiffMode::Unified).len(), 7);
    }

    #[test]
    fn only_what_changed_in_a_line_is_marked() {
        let hunk = hunk(&[
            (Removed, "    let size = 12;"),
            (Added, "    let size = 14;"),
        ]);
        assert_eq!(edits(&hunk), [(0, 16..17), (1, 16..17)]);
    }

    #[test]
    fn a_character_of_several_bytes_is_never_cut() {
        // Both start with the same byte.
        let (old, new) = ("título: é", "título: è");
        let (was, is) = edit(old, new).unwrap();
        assert_eq!((&old[was], &new[is]), ("é", "è"));
    }

    #[test]
    fn a_line_that_was_replaced_is_not_marked_at_all() {
        assert_eq!(edit("        return None;", "        self.go();"), None);
        let uneven = hunk(&[(Removed, "one two"), (Added, "one"), (Added, "two")]);
        assert!(edits(&uneven).is_empty());
    }

    #[test]
    fn repeated_text_does_not_overlap_itself() {
        // The shared start and the shared end would meet in the middle.
        let (was, is) = edit("aaa", "aaaa").unwrap();
        assert_eq!((was, is), (3..3, 3..4));
    }

    fn pointer(oid: &str, size: u64) -> LfsPointer {
        LfsPointer {
            oid: format!("sha256:{}", oid.repeat(64)),
            size,
        }
    }

    #[test]
    fn a_file_in_lfs_is_told_by_its_object_and_then_its_size() {
        let text = Catalogue::default();
        let said = |old: Option<LfsPointer>, new: Option<LfsPointer>| {
            lfs(old.as_ref(), new.as_ref(), &text)
        };
        let (a, b) = (|| Some(pointer("a", 4096)), || Some(pointer("b", 4096)));
        assert!(said(a(), a()).contains("not changed"));
        assert!(said(a(), b()).contains("changed") && !said(a(), b()).contains("not"));
        assert!(said(a(), Some(pointer("c", 1024))).contains("4.0 KiB → 1.0 KiB"));
        assert_ne!(said(None, a()), said(a(), None));
    }
}
