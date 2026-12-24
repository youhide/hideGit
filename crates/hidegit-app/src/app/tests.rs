//! Tests of `update`. Each file has those for the file of the same name in `app`; `windows` has
//! those for what is not about one repository, and what several need is here.

mod asks;
mod committing;
mod drive;
mod keys;
mod pulls;
mod reading;
mod references;
mod remotes;
mod resolving;
mod rewriting;
mod searching;
mod staging;
mod windows;

use super::*;
use crate::fixtures::*;
use crate::message::StatusLoad;
use hidegit_core::FakeBackend;
use hidegit_core::model::{
    ChangeStatus, Commit, Diff, DiffLine, FileDiff, Head, Hunk, LineKind, RefKind, RefName, Refs,
    RepoState, WorktreeStatus,
};
use hidegit_core::ops::RebaseAction;
use time::OffsetDateTime;

fn sheet_of(app: &Hidegit) -> &ActionSheet {
    app.app.sheet.as_ref().expect("a sheet is open")
}

/// Opens the staging view with `dirty()` loaded and a row selected.
fn staging(section: crate::state::Section, index: usize) -> Hidegit {
    let mut app = app_with(3);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Selected(Selection::WorkingDirectory),
    ));
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::StatusLoaded(Box::new(Ok(StatusLoad {
            status: dirty(),
            staged: Diff::default(),
            unstaged: Diff::default(),
            ..StatusLoad::default()
        }))),
    ));
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::StagingRowSelected(crate::state::StagingRow { section, index }),
    ));
    app
}

/// A one-hunk edit of `path`, with `lines` of `(kind, text)`.
fn edited(path: &str, lines: &[(LineKind, &str)]) -> FileDiff {
    let count = |skip| lines.iter().filter(|(kind, _)| *kind != skip).count() as u32;
    FileDiff {
        modes: Default::default(),
        path: path.into(),
        status: ChangeStatus::Modified,
        content: FileDiffContent::Text {
            hunks: vec![Hunk {
                old_start: 1,
                old_lines: count(LineKind::Added),
                new_start: 1,
                new_lines: count(LineKind::Removed),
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
            }],
        },
    }
}

/// A status in which every file is edited, `staged` or not.
fn status_of(staged: Vec<FileDiff>, unstaged: Vec<FileDiff>) -> Message {
    let changes = |files: &[FileDiff]| {
        files
            .iter()
            .map(|file| change(&file.path.to_string_lossy(), file.status.clone()))
            .collect()
    };
    let load = StatusLoad {
        status: WorktreeStatus {
            nested: Vec::new(),
            staged: changes(&staged),
            unstaged: changes(&unstaged),
            ..WorktreeStatus::default()
        },
        staged: Diff {
            files: staged,
            ..Diff::default()
        },
        unstaged: Diff {
            files: unstaged,
            ..Diff::default()
        },
        ..StatusLoad::default()
    };
    Message::Repo(0, RepoMessage::StatusLoaded(Box::new(Ok(load))))
}

// ---- network operations ----

/// Puts an operation on screen without running one.
fn pending(app: &mut Hidegit, id: u64) -> CancelToken {
    let cancel = CancelToken::new();
    app.app.repos[0].pending = Some(Operation {
        id,
        label: "Fetching".to_owned(),
        cancel: cancel.clone(),
        progress: None,
    });
    cancel
}

// ---- the stash ----

fn stash_entry(index: usize, message: &str) -> hidegit_core::model::StashEntry {
    hidegit_core::model::StashEntry {
        index,
        id: ObjectId::from_hex(&format!("{index:040x}")).unwrap(),
        message: message.to_owned(),
        time: time::OffsetDateTime::UNIX_EPOCH,
        branch: Some("main".to_owned()),
    }
}

fn full_budget() -> hidegit_forge::RateBudget {
    hidegit_forge::RateBudget {
        limit: 5_000,
        remaining: 5_000,
        reset: OffsetDateTime::UNIX_EPOCH,
    }
}

/// As if one had been sent.
fn asked(app: &mut Hidegit) -> u64 {
    app.app.forge.polls += 1;
    app.app.repos[0].prs.asked.insert(app.app.forge.polls);
    app.app.forge.polls
}

fn loaded(items: Vec<hidegit_forge::PullRequest>) -> PrsLoad {
    PrsLoad::Loaded {
        items,
        budget: full_budget(),
    }
}

fn refused() -> Message {
    let error = UiError::new("the code expired before it was approved", "");
    Message::ForgeConnected(Box::new(Err(error)))
}
