use std::collections::BTreeSet;

use super::*;
use crate::fixtures::app_with;
use crate::state::Selection;
use hidegit_core::model::{ChangeStatus, DiffLine, Hunk, LineKind, WorktreeStatus};

const NAMES: [&str; 3] = ["a", "b", "c"];

fn send(app: &mut Hidegit, message: RepoMessage) {
    let _ = app.update(Message::Repo(0, message));
}

fn change(name: &str) -> FileChange {
    FileChange {
        path: name.into(),
        status: ChangeStatus::Modified,
    }
}

/// With one line added, of this text.
fn read(name: &str, text: &str) -> FileDiff {
    let line = DiffLine {
        kind: LineKind::Added,
        old_lineno: None,
        new_lineno: Some(1),
        text: text.to_owned(),
        bytes: None,
        no_newline: false,
    };
    let hunk = Hunk {
        old_start: 1,
        old_lines: 0,
        new_start: 1,
        new_lines: 1,
        header: "@@ -1,0 +1 @@".to_owned(),
        lines: vec![line],
    };
    FileDiff {
        content: FileDiffContent::Text { hunks: vec![hunk] },
        ..unread(&change(name))
    }
}

/// A status with three changed files, and the diff of `file`.
fn load(file: Option<FileDiff>) -> RepoMessage {
    let mut files: Vec<_> = NAMES.iter().map(|name| unread(&change(name))).collect();
    if let Some(file) = file {
        let at = files.iter().position(|one| one.path == file.path).unwrap();
        files[at] = file;
    }
    RepoMessage::StatusLoaded(Box::new(Ok(StatusLoad {
        status: WorktreeStatus {
            unstaged: NAMES.iter().map(|name| change(name)).collect(),
            ..WorktreeStatus::default()
        },
        unstaged: Diff {
            files,
            ..Diff::default()
        },
        ..StatusLoad::default()
    })))
}

fn row(index: usize) -> RepoMessage {
    let section = Section::Unstaged;
    RepoMessage::StagingRowSelected(StagingRow { section, index })
}

/// `a` is open, and nothing else was read.
fn working() -> Hidegit {
    let mut app = app_with(1);
    app.app.repos[0].selection = Some(Selection::WorkingDirectory);
    app.app.repos[0].detail = DetailPane::Loading;
    send(&mut app, load(Some(read("a", "one"))));
    app
}

fn answer(app: &mut Hidegit, number: u64, file: FileDiff) {
    let files = vec![(Section::Unstaged, file)];
    send(app, RepoMessage::DiffsRead(number, Box::new(Ok(files))));
}

/// The line of the open file, if it was read.
fn shown(app: &Hidegit) -> Option<&str> {
    let hunks = crate::diff::shown(&app.app.repos[0])?.content.hunks();
    Some(&hunks.first()?.lines[0].text)
}

#[test]
fn only_the_open_file_and_its_neighbours_are_asked_for() {
    let mut app = working();
    let asked = |app: &Hidegit| -> Vec<_> {
        let files = app.app.repos[0].asked.files.iter();
        files.map(|(_, path)| path.display().to_string()).collect()
    };
    assert_eq!(shown(&app), Some("one"));
    assert_eq!(asked(&app), ["b"], "it is next, and `a` is there");

    send(&mut app, row(2));
    assert_eq!((shown(&app), asked(&app)), (None, vec!["c".to_owned()]));
    let number = app.app.repos[0].asked.number;
    answer(&mut app, number, read("c", "three"));
    assert_eq!(shown(&app), Some("three"));
    assert_eq!(asked(&app), ["b"]);
}

/// The status was asked for while another file was open, and comes without this one.
#[test]
fn a_file_that_is_on_screen_stays_there_until_it_was_read_again() {
    let mut app = working();
    send(&mut app, row(1));
    let old = app.app.repos[0].asked.number;
    answer(&mut app, old, read("b", "before"));
    send(&mut app, RepoMessage::LinesPicked(vec![(0, 0)], false));

    send(&mut app, load(Some(read("a", "one"))));
    assert_eq!(shown(&app), Some("before"));
    answer(&mut app, old, read("b", "overtaken"));
    assert_eq!(shown(&app), Some("before"));

    let number = app.app.repos[0].asked.number;
    assert!(number > old);
    answer(&mut app, number, read("b", "after"));
    assert_eq!(shown(&app), Some("after"));
    let repo = &app.app.repos[0];
    assert!(repo.asked.old.is_none());
    // Its line was left out, and is another one now.
    assert_eq!(repo.lines_left_out(), BTreeSet::new());
}

#[test]
fn one_that_cannot_be_read_is_said_once_and_not_asked_for_for_ever() {
    let mut app = working();
    send(&mut app, row(2));
    let number = app.app.repos[0].asked.number;
    let error = UiError::from(GitError::NotARepository("c".into()));
    send(
        &mut app,
        RepoMessage::DiffsRead(number, Box::new(Err(error))),
    );
    assert_eq!(app.app.toasts.len(), 1);
    assert_eq!(app.app.repos[0].asked.number, number);
}
