//! Diffs without changes of whitespace.
//!
//! What is read here is only looked at. The lines that go into a commit, and the parts
//! that are staged or discarded, are places in the whole diff, which stays where it is.

use std::path::PathBuf;

use hidegit_core::model::{Diff, DiffTarget, FileChange, FileDiff, Whitespace};

use crate::app::{Hidegit, blocking};
use crate::message::{Message, RepoMessage, UiError};
use crate::shown_diffs;
use crate::state::{DetailPane, OpenRepo, Section, StagingRow};
use crate::task::Task;

/// Whether they are left out, and the diffs of what is open read that way.
#[derive(Debug, Default)]
pub struct Without {
    is_on: bool,
    read: Option<Read>,
    /// The files of the working directory that were asked for last.
    files: Vec<PathBuf>,
    /// Counts what was asked for, so that an answer that is overtaken is not taken.
    asked: u64,
}

#[derive(Debug)]
struct Read {
    of: DiffTarget,
    diff: Diff,
}

impl Without {
    pub fn is_on(&self) -> bool {
        self.is_on
    }

    /// What to draw instead of `file`. `None` where nothing is hidden: then the whole diff
    /// is the same, and its lines can be taken.
    pub(crate) fn instead_of(&self, file: &FileDiff) -> Option<&FileDiff> {
        let read = self.read.as_ref().filter(|_| self.is_on)?;
        let mut files = read.diff.files.iter();
        let found = files.find(|one| one.path == file.path && one.status == file.status);
        found.filter(|one| one.content.is_abridged())
    }
}

/// The two sides that the open diff is between.
pub(crate) fn target(detail: &DetailPane) -> Option<DiffTarget> {
    match detail {
        DetailPane::Commit { detail, .. } => Some(DiffTarget::Commit(detail.commit.id)),
        DetailPane::WorkingDirectory {
            selected: Some(StagingRow { section, .. }),
            ..
        } => match section {
            Section::Staged => Some(DiffTarget::Staged),
            Section::Unstaged => Some(DiffTarget::Unstaged),
            Section::Untracked | Section::Conflicted => None,
        },
        _ => None,
    }
}

/// Whether the diff on screen leaves something out, so that no part of it can be taken.
pub(crate) fn is_abridged(repo: &OpenRepo) -> bool {
    crate::diff::shown(repo).is_some_and(|file| file.content.is_abridged())
}

impl Hidegit {
    pub(crate) fn toggle_whitespace(&mut self, index: usize) -> Task<Message> {
        if let Some(repo) = self.app.repos.get_mut(index) {
            repo.without_whitespace.is_on ^= true;
            repo.without_whitespace.read = None;
            repo.without_whitespace.files.clear();
            repo.hunk = 0;
            // They are places in what is not on screen any more.
            if let DetailPane::WorkingDirectory { lines, .. } = &mut repo.detail {
                lines.clear();
            }
        }
        Task::none()
    }

    /// Reads what is open without changes of whitespace, when that is wanted and is not
    /// there already. Files that were saved are read `again`.
    pub(crate) fn whitespace_task(&mut self, index: usize, again: bool) -> Option<Task<Message>> {
        let repo = self.app.repos.get_mut(index)?;
        let wanted = target(&repo.detail).filter(|_| repo.without_whitespace.is_on);
        let without = &mut repo.without_whitespace;
        let is_known = without.read.as_ref().map(|read| &read.of) == wanted.as_ref();
        let of = wanted?;
        if !is_known {
            without.read = None;
        }
        // Of the working directory, only what is looked at and what is beside that.
        let changes = match &of {
            DiffTarget::Staged | DiffTarget::Unstaged => Some(shown_diffs::around(&repo.detail)),
            DiffTarget::Commit(_) | DiffTarget::Range { .. } => None,
        };
        let read = without
            .read
            .as_ref()
            .map_or(&[][..], |read| &read.diff.files);
        let is_there = |change: &FileChange| read.iter().any(|one| one.path == change.path);
        let changes = changes.map(|changes| {
            let missing = changes.into_iter().filter(|one| again || !is_there(one));
            missing.collect::<Vec<_>>()
        });
        let files = changes.iter().flatten().map(|one| one.path.clone());
        let files: Vec<_> = files.collect();
        if is_known && !again && (files.is_empty() || files == without.files) {
            return None;
        }
        if let (true, Some(read)) = (again && changes.is_some(), &mut without.read) {
            // They stay until the answer is there. The others may have been saved too.
            read.diff.files.retain(|one| files.contains(&one.path));
        }
        without.files = files;
        if without.read.is_none() {
            // Something to compare with, or every message until the answer would ask again.
            let diff = Diff::default();
            let of = of.clone();
            without.read = Some(Read { of, diff });
        }
        without.asked += 1;
        let asked = without.asked;
        let backend = repo.backend.clone();
        Some(
            blocking(move || match changes {
                None => backend.diff_with(&of, Whitespace::Ignored),
                Some(changes) => Ok(Diff {
                    files: backend.diff_of(&of, &changes, Whitespace::Ignored)?,
                    ..Diff::default()
                }),
            })
            .map(move |result| {
                Message::Repo(index, RepoMessage::WhitespaceRead(asked, Box::new(result)))
            }),
        )
    }

    pub(crate) fn whitespace_read(
        &mut self,
        index: usize,
        asked: u64,
        result: Result<Diff, UiError>,
    ) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        let without = &mut repo.without_whitespace;
        let Some(read) = without.read.as_mut().filter(|_| without.asked == asked) else {
            return Task::none();
        };
        match result {
            Ok(diff) => {
                let is_other = |one: &FileDiff| diff.files.iter().all(|new| new.path != one.path);
                read.diff.files.retain(is_other);
                read.diff.files.extend(diff.files);
            }
            Err(error) => {
                // The whole diff is there, and is shown.
                read.diff = Diff::default();
                self.app.toast(&error);
                return Task::none();
            }
        }
        let hunks = crate::diff::shown(repo).map_or(0, |file| file.content.hunks().len());
        repo.hunk = repo.hunk.min(hunks.saturating_sub(1));
        Task::none()
    }
}

#[cfg(test)]
mod tests;
