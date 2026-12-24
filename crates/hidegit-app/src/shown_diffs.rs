//! The diffs of the working directory, read for the files that are looked at.
//!
//! A status names every file that changed, and there can be thousands. With it come the
//! diff of the file that is open, and those of files that go into the commit without some
//! of their lines. The ones beside the open file are read next, so that whoever goes
//! through the files sees each of them at once. All the others are
//! [`FileDiffContent::Unread`].

use std::path::PathBuf;
use std::sync::Arc;

use hidegit_core::GitError;
use hidegit_core::backend::GitBackend;
use hidegit_core::model::{
    Diff, DiffStats, DiffTarget, FileChange, FileDiff, FileDiffContent, Modes, Whitespace,
};

use crate::app::{Hidegit, blocking, selected_path};
use crate::message::{Message, RepoMessage, StatusLoad, UiError};
use crate::state::{DetailPane, OpenRepo, Section, StagingRow};
use crate::task::Task;

/// Diffs, each with the half of the working directory that it is of.
pub type Files = Vec<(Section, FileDiff)>;

/// What was asked for since the last status.
#[derive(Debug, Default)]
pub struct Asked {
    /// So that an answer that is overtaken is not taken.
    number: u64,
    files: Vec<(Section, PathBuf)>,
    /// Shown as it was before that status until it is read.
    old: Option<(Section, PathBuf)>,
}

fn target(section: Section) -> Option<DiffTarget> {
    match section {
        Section::Staged => Some(DiffTarget::Staged),
        Section::Unstaged => Some(DiffTarget::Unstaged),
        Section::Untracked | Section::Conflicted => None,
    }
}

fn half(detail: &DetailPane, section: Section) -> Option<&Diff> {
    match (detail, section) {
        (DetailPane::WorkingDirectory { staged, .. }, Section::Staged) => Some(staged),
        (DetailPane::WorkingDirectory { unstaged, .. }, Section::Unstaged) => Some(unstaged),
        _ => None,
    }
}

fn half_mut(detail: &mut DetailPane, section: Section) -> Option<&mut Diff> {
    match (detail, section) {
        (DetailPane::WorkingDirectory { staged, .. }, Section::Staged) => Some(staged),
        (DetailPane::WorkingDirectory { unstaged, .. }, Section::Unstaged) => Some(unstaged),
        _ => None,
    }
}

/// The file that is open, and those beside it.
pub(crate) fn around(detail: &DetailPane) -> Vec<FileChange> {
    let DetailPane::WorkingDirectory {
        selected: Some(open),
        ..
    } = detail
    else {
        return Vec::new();
    };
    let rows = std::iter::once(*open).chain(beside(*open));
    let files = rows.filter_map(|row| half(detail, row.section)?.files.get(row.index));
    let changes = files.map(|file| FileChange {
        path: file.path.clone(),
        status: file.status.clone(),
    });
    changes.collect()
}

/// The rows before and after the open one, in the same half.
fn beside(row: StagingRow) -> impl Iterator<Item = StagingRow> {
    let places = [row.index.checked_add(1), row.index.checked_sub(1)];
    places.into_iter().flatten().map(move |index| StagingRow {
        index,
        section: row.section,
    })
}

/// Reads the working directory, with the diffs of `parts` and of the file that will be
/// open then. `was` is the one that is open now.
fn load(
    backend: &dyn GitBackend,
    was: Option<&(Section, PathBuf)>,
    parts: &[PathBuf],
) -> Result<StatusLoad, GitError> {
    let status = backend.status()?;
    let was = was.map(|(section, path)| (*section, path.as_path()));
    let open = crate::changes::reopen(&status, was);
    let read = |section, target, changes: &[FileChange]| {
        let is_wanted = |index, change: &FileChange| {
            open == Some(StagingRow { section, index })
                || section == Section::Unstaged && parts.contains(&change.path)
        };
        let wanted = changes.iter().enumerate();
        let wanted = wanted.filter(|(index, change)| is_wanted(*index, change));
        let wanted: Vec<_> = wanted.map(|(_, change)| change.clone()).collect();
        let mut read = Vec::new();
        if !wanted.is_empty() {
            // The files are shown all the same. This is asked for once more, and said then.
            read = backend
                .diff_of(&target, &wanted, Whitespace::Shown)
                .inspect_err(|error| tracing::warn!(%error, "the status comes without a diff"))
                .unwrap_or_default();
        }
        let files = changes.iter().map(|change| {
            let at = read.iter().position(|file| file.path == change.path);
            at.map_or_else(|| unread(change), |at| read.swap_remove(at))
        });
        Diff {
            files: files.collect(),
            stats: DiffStats::default(),
        }
    };
    Ok(StatusLoad {
        staged: read(Section::Staged, DiffTarget::Staged, &status.staged),
        unstaged: read(Section::Unstaged, DiffTarget::Unstaged, &status.unstaged),
        status,
        submodules: backend.submodules()?,
        areas: backend.areas()?,
    })
}

fn unread(change: &FileChange) -> FileDiff {
    FileDiff {
        path: change.path.clone(),
        status: change.status.clone(),
        modes: Modes::default(),
        content: FileDiffContent::Unread,
    }
}

impl OpenRepo {
    pub(crate) fn read_status(&self, index: usize) -> Task<Message> {
        let backend = Arc::clone(&self.backend);
        let was = selected_path(self);
        let parts: Vec<_> = self.ticks.parts().cloned().collect();
        blocking(move || load(backend.as_ref(), was.as_ref(), &parts))
            .map(move |result| Message::Repo(index, RepoMessage::StatusLoaded(Box::new(result))))
    }

    /// A new status is about to be shown as `detail`. When another file was opened while it
    /// was read, that one stays on screen as it was.
    pub(crate) fn begin_reading(&mut self, detail: &mut DetailPane) {
        self.asked.number += 1;
        self.asked.files.clear();
        self.asked.old = None;
        let (
            DetailPane::WorkingDirectory {
                selected: Some(now),
                ..
            },
            DetailPane::WorkingDirectory {
                selected: Some(was),
                ..
            },
        ) = (&*detail, &self.detail)
        else {
            return;
        };
        let (now, was) = (*now, *was);
        let old = half(&self.detail, was.section).and_then(|diff| diff.files.get(was.index));
        let new = half_mut(detail, now.section).and_then(|diff| diff.files.get_mut(now.index));
        if let (Some(old), Some(new)) = (old, new)
            && new.content == FileDiffContent::Unread
            && (now.section, &new.path) == (was.section, &old.path)
        {
            new.content = old.content.clone();
            new.modes = old.modes;
            self.asked.old = Some((now.section, new.path.clone()));
        }
    }

    /// What has to be read for what is on screen. When all of that is there, what is
    /// likely to be on screen next.
    fn unread(&self) -> Files {
        let DetailPane::WorkingDirectory {
            unstaged,
            selected: Some(open),
            ..
        } = &self.detail
        else {
            return Vec::new();
        };
        let missing = |row: StagingRow| {
            let file = half(&self.detail, row.section)?.files.get(row.index)?;
            let old = self.asked.old.as_ref();
            let is_old = old.is_some_and(|(half, path)| (*half, path) == (row.section, &file.path));
            let is_missing = is_old || file.content == FileDiffContent::Unread;
            is_missing.then(|| {
                let (path, status) = (file.path.clone(), file.status.clone());
                (row.section, unread(&FileChange { path, status }))
            })
        };
        let parts = self.ticks.parts().filter_map(|path| {
            let index = unstaged.files.iter().position(|file| file.path == *path)?;
            let section = Section::Unstaged;
            Some(StagingRow { section, index })
        });
        let parts = parts.filter(|row| row != open);
        let now: Vec<_> = std::iter::once(*open)
            .chain(parts)
            .filter_map(missing)
            .collect();
        if now.is_empty() {
            return beside(*open).filter_map(missing).collect();
        }
        now
    }

    fn take_files(&mut self, files: Files) {
        let open = selected_path(self);
        for (section, file) in files {
            let name = (section, file.path.clone());
            let Some(diff) = half_mut(&mut self.detail, section) else {
                continue;
            };
            let is_it = |one: &&mut FileDiff| one.path == file.path && one.status == file.status;
            let Some(place) = diff.files.iter_mut().find(is_it) else {
                continue;
            };
            let is_same = place.content == file.content;
            if section == Section::Unstaged {
                self.ticks.move_part(&file);
            }
            let hunks = file.content.hunks().len();
            *place = file;
            if open.as_ref() == Some(&name) {
                self.hunk = self.hunk.min(hunks.saturating_sub(1));
                if let (false, DetailPane::WorkingDirectory { lines, .. }) =
                    (is_same, &mut self.detail)
                {
                    lines.clear();
                }
            }
            if self.asked.old.as_ref() == Some(&name) {
                self.asked.old = None;
            }
        }
    }
}

impl Hidegit {
    /// Reads the diffs that are missing, unless that is under way.
    pub(crate) fn diffs_task(&mut self, index: usize) -> Option<Task<Message>> {
        let repo = self.app.repos.get_mut(index)?;
        let wanted = repo.unread();
        let names = wanted.iter().map(|(half, file)| (*half, file.path.clone()));
        let names: Vec<_> = names.collect();
        // Also when it could not be read: nothing else would come of asking again.
        if names.is_empty() || names == repo.asked.files {
            return None;
        }
        repo.asked.files = names;
        repo.asked.number += 1;
        let number = repo.asked.number;
        let backend = Arc::clone(&repo.backend);
        let read = move || {
            let mut files = Vec::new();
            for section in [Section::Staged, Section::Unstaged] {
                let of = wanted.iter().filter(|(half, _)| *half == section);
                let changes = of.map(|(_, file)| FileChange {
                    path: file.path.clone(),
                    status: file.status.clone(),
                });
                let changes: Vec<_> = changes.collect();
                if let (Some(target), false) = (target(section), changes.is_empty()) {
                    let read = backend.diff_of(&target, &changes, Whitespace::Shown)?;
                    files.extend(read.into_iter().map(|file| (section, file)));
                }
            }
            Ok(files)
        };
        Some(blocking(read).map(move |result| {
            Message::Repo(index, RepoMessage::DiffsRead(number, Box::new(result)))
        }))
    }

    pub(crate) fn diffs_read(
        &mut self,
        index: usize,
        number: u64,
        result: Result<Files, UiError>,
    ) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        if repo.asked.number != number {
            return Task::none();
        }
        match result {
            Ok(files) => repo.take_files(files),
            Err(error) => {
                let open = selected_path(repo);
                let is_seen = open.is_some_and(|open| repo.asked.files.contains(&open));
                tracing::warn!(error = error.summary, "a diff could not be read");
                if is_seen {
                    self.app.toast(&error);
                }
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests;
