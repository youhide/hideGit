use std::collections::BTreeMap;

use super::*;
use crate::fixtures::app_with;
use crate::message::StatusLoad;
use hidegit_core::model::{
    ChangeStatus, DiffLine, FileChange, FileDiffContent, Hunk, LineKind, WorktreeStatus,
};

fn send(app: &mut Hidegit, message: RepoMessage) {
    let _ = app.update(Message::Repo(0, message));
}

fn file(content: FileDiffContent) -> FileDiff {
    FileDiff {
        path: "a.rs".into(),
        status: ChangeStatus::Modified,
        modes: Default::default(),
        content,
    }
}

fn hunk(text: &str) -> Hunk {
    let line = DiffLine {
        kind: LineKind::Added,
        old_lineno: None,
        new_lineno: Some(1),
        text: text.to_owned(),
        bytes: None,
        no_newline: false,
    };
    Hunk {
        old_start: 1,
        old_lines: 0,
        new_start: 1,
        new_lines: 1,
        header: "@@ -1,0 +1 @@".to_owned(),
        lines: vec![line],
    }
}

/// `a.rs` with two hunks that are not staged, the second one open and a line of it picked.
fn working() -> Hidegit {
    let mut app = app_with(1);
    let repo = &mut app.app.repos[0];
    let whole = file(FileDiffContent::Text {
        hunks: vec![hunk("  one"), hunk("two")],
    });
    *repo.status = WorktreeStatus {
        unstaged: vec![FileChange {
            path: whole.path.clone(),
            status: ChangeStatus::Modified,
        }],
        ..WorktreeStatus::default()
    };
    repo.hunk = 1;
    repo.detail = DetailPane::WorkingDirectory {
        staged: Box::default(),
        unstaged: Box::new(Diff {
            files: vec![whole],
            ..Diff::default()
        }),
        selected: Some(StagingRow {
            section: Section::Unstaged,
            index: 0,
        }),
        lines: std::collections::BTreeSet::from([(1, 0)]),
    };
    app
}

fn abridged() -> FileDiffContent {
    FileDiffContent::Abridged {
        hunks: vec![hunk("two")],
        before: BTreeMap::new(),
    }
}

fn answer(app: &mut Hidegit, asked: u64, content: FileDiffContent) {
    let diff = Diff {
        files: vec![file(content)],
        ..Diff::default()
    };
    send(app, RepoMessage::WhitespaceRead(asked, Box::new(Ok(diff))));
}

fn shown(app: &Hidegit) -> &FileDiffContent {
    &crate::diff::shown(&app.app.repos[0]).unwrap().content
}

#[test]
fn it_is_shown_without_them_and_whole_again() {
    let mut app = working();
    send(&mut app, RepoMessage::WhitespaceToggled);
    assert_eq!(shown(&app).hunks().len(), 2, "until it was read");
    answer(&mut app, 1, abridged());
    assert!(shown(&app).is_abridged());
    assert_eq!(app.app.repos[0].hunk, 0);

    send(&mut app, RepoMessage::WhitespaceToggled);
    assert_eq!(shown(&app).hunks().len(), 2);
}

/// A place in the one is another line in the other.
#[test]
fn no_part_of_it_can_be_taken_while_something_is_hidden() {
    for asked in [
        RepoMessage::HunkStageRequested(0),
        RepoMessage::HunkDiscardRequested(0),
    ] {
        let mut app = working();
        send(&mut app, RepoMessage::WhitespaceToggled);
        answer(&mut app, 1, abridged());
        send(&mut app, RepoMessage::LinesPicked(vec![(0, 0)], false));
        let repo = &app.app.repos[0];
        let DetailPane::WorkingDirectory { lines, .. } = &repo.detail else {
            panic!("it is open");
        };
        assert!(lines.is_empty() && repo.lines_left_out().is_empty());
        send(&mut app, asked);
        assert!(app.app.confirming.is_none());
        let said = &app.app.toasts[0].summary;
        assert!(said.contains("whitespace"), "{said}");
    }
}

#[test]
fn where_nothing_is_hidden_the_lines_can_still_be_taken() {
    let mut app = working();
    send(&mut app, RepoMessage::WhitespaceToggled);
    let hunks = vec![hunk("two")];
    answer(&mut app, 1, FileDiffContent::Text { hunks });
    assert_eq!(shown(&app).hunks().len(), 2, "the whole one, as it is now");
    send(&mut app, RepoMessage::HunkDiscardRequested(1));
    assert!(app.app.confirming.is_some());
}

#[test]
fn a_saved_file_is_read_again_and_an_answer_that_was_overtaken_is_not_taken() {
    let mut app = working();
    send(&mut app, RepoMessage::WhitespaceToggled);
    let repo = &app.app.repos[0];
    let DetailPane::WorkingDirectory { unstaged, .. } = &repo.detail else {
        panic!("it is open");
    };
    let load = StatusLoad {
        status: WorktreeStatus::clone(&repo.status),
        staged: Diff::default(),
        unstaged: Diff::clone(unstaged),
        submodules: Vec::new(),
        areas: Vec::new(),
    };
    app.app.repos[0].selection = Some(crate::state::Selection::WorkingDirectory);
    send(&mut app, RepoMessage::StatusLoaded(Box::new(Ok(load))));
    answer(&mut app, 1, FileDiffContent::WhitespaceOnly);
    assert!(!shown(&app).is_abridged());
    answer(&mut app, 2, abridged());
    assert!(shown(&app).is_abridged());
}

#[test]
fn of_the_working_directory_the_open_file_is_read_and_those_beside_it() {
    let mut app = working();
    let repo = &mut app.app.repos[0];
    let DetailPane::WorkingDirectory { unstaged, .. } = &mut repo.detail else {
        panic!("it is open");
    };
    unstaged.files = ["a.rs", "b.rs", "c.rs", "d.rs"]
        .map(|name| FileDiff {
            path: name.into(),
            ..file(FileDiffContent::Text { hunks: Vec::new() })
        })
        .into();
    let asked = |app: &Hidegit| {
        let without = &app.app.repos[0].without_whitespace;
        let files = without.files.iter().map(|path| path.display().to_string());
        (without.asked, files.collect::<Vec<_>>())
    };
    send(&mut app, RepoMessage::WhitespaceToggled);
    assert_eq!(asked(&app), (1, vec!["a.rs".to_owned(), "b.rs".to_owned()]));
    answer(&mut app, 1, abridged());

    let row = |index| StagingRow {
        section: Section::Unstaged,
        index,
    };
    send(&mut app, RepoMessage::StagingRowSelected(row(3)));
    assert_eq!(asked(&app).1, ["d.rs", "c.rs"]);
    send(&mut app, RepoMessage::StagingRowSelected(row(0)));
    assert!(shown(&app).is_abridged(), "it was read before");
}
