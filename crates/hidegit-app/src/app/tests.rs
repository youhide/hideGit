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

use super::asks::{ask_about_merge, ask_about_nested};
use super::keys::{Planning, bound, modal_shortcut, shortcut};
use super::reading::{page_after, reread};
use super::resolving::split_kept;
use super::*;
use crate::fixtures::*;
use crate::i18n::Catalogue;
use crate::keyboard;
use crate::message::{CommitLoad, OperationOutcome, Page, PrsLoad, Refreshed, StatusLoad};
use crate::state::{Confirmation, Prompt, PromptKind};
use futures::StreamExt as _;
use hidegit_core::conflict::Resolution;
use hidegit_core::model::{
    ChangeStatus, Commit, Diff, DiffLine, FileDiff, FileDiffContent, Head, Hunk, LineKind,
    ObjectId, RefKind, RefName, Refs, RepoState, WorktreeStatus,
};
use hidegit_core::ops::{
    CheckoutTarget, ForceMode, ProgressUpdate, RebaseAction, ResetMode, SequenceOutcome,
};
use hidegit_core::{FakeBackend, GitError};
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

/// What `do_in_repo` passes on to a file has an arm there. The compiler does not say so, as
/// each of those ends with one for all others.
#[test]
fn whatever_is_passed_on_is_answered() {
    // Not written out: `pulls.rs` would look like the key of a text.
    macro_rules! texts {
        ($($file:ident)*) => {
            [$((stringify!($file), include_str!(concat!(stringify!($file), ".rs")))),*]
        };
    }
    let files = texts!(
        committing pulls reading references remotes resolving rewriting searching staging
    );
    let named = |line: &str| {
        let name = line.split("RepoMessage::").nth(1)?;
        let end = name.find(|c: char| !c.is_alphanumeric());
        Some(name[..end.unwrap_or(name.len())].to_owned())
    };
    let mut passed = Vec::new();
    let mut found = 0;
    for line in include_str!("../app.rs").lines() {
        let line = line.trim();
        if line.starts_with("RepoMessage::") {
            passed.clear();
        }
        if line.starts_with("RepoMessage::") || line.starts_with("| RepoMessage::") {
            passed.extend(named(line));
        }
        let Some(to) = line.split("=> self.").nth(1) else {
            continue;
        };
        let to = to.split('(').next();
        let Some((file, text)) = files.iter().find(|(file, _)| Some(*file) == to) else {
            continue;
        };
        found += 1;
        for name in passed.drain(..) {
            let is_arm = |line: &str| {
                let arm = line.strip_prefix("            ").unwrap_or_default();
                !arm.starts_with([' ', '/']) && line.contains(&format!("RepoMessage::{name}"))
            };
            assert!(text.lines().any(is_arm), "{file} has no arm for {name}");
        }
    }
    assert_eq!(found, files.len());
}
