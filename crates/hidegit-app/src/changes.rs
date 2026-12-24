//! The working directory as one list of files, each with a checkbox that is
//! Git's index: ticked when everything is staged, half when part of it is.
//!
//! Git keeps up to two entries for a file, what is staged and what is not. This
//! puts them back together, because a person changed one file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use hidegit_core::model::{ChangeStatus, FileChange, WorktreeStatus};

use crate::i18n::Catalogue;
use crate::message::RepoMessage;
use crate::state::{Draft, OpenRepo, Section, StagingRow};

/// How much of a file the next commit takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Staged {
    Nothing,
    Partly,
    Everything,
}

/// What happened to a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    Changed(ChangeStatus),
    Untracked,
    /// Both sides changed it. Nothing can be staged until that is resolved.
    Conflicted,
}

/// One file of the working directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: PathBuf,
    pub what: What,
    pub staged: Staged,
    /// Which entry to show when it is opened. What is not staged yet, when there
    /// is some: that is the part still to be decided.
    pub row: StagingRow,
    /// A repository of its own, which Git does not reach into.
    pub nested: bool,
}

impl ChangedFile {
    /// Every file, conflicts first and then by path.
    pub fn all(status: &WorktreeStatus) -> Vec<Self> {
        let mut files: Vec<Self> = status
            .conflicted
            .iter()
            .enumerate()
            .map(|(index, conflict)| Self {
                path: conflict.path.clone(),
                what: What::Conflicted,
                staged: Staged::Nothing,
                row: StagingRow {
                    section: Section::Conflicted,
                    index,
                },
                nested: false,
            })
            .collect();

        let mut rest: BTreeMap<&Path, Self> = BTreeMap::new();
        for (index, change) in status.staged.iter().enumerate() {
            rest.insert(
                &change.path,
                Self {
                    path: change.path.clone(),
                    what: What::Changed(change.status.clone()),
                    staged: Staged::Everything,
                    row: StagingRow {
                        section: Section::Staged,
                        index,
                    },
                    nested: false,
                },
            );
        }
        let unstaged = status.unstaged.iter().enumerate().map(|(index, change)| {
            (
                change.path.as_path(),
                What::Changed(change.status.clone()),
                Section::Unstaged,
                index,
            )
        });
        let untracked = status
            .untracked
            .iter()
            .enumerate()
            .map(|(index, path)| (path.as_path(), What::Untracked, Section::Untracked, index));
        for (path, what, section, index) in unstaged.chain(untracked) {
            let row = StagingRow { section, index };
            rest.entry(path)
                // What was staged says what the file is to the last commit, so
                // that stays: a new file edited again is still a new file.
                .and_modify(|file| {
                    file.staged = Staged::Partly;
                    file.row = row;
                })
                .or_insert_with(|| Self {
                    path: path.to_path_buf(),
                    what,
                    staged: Staged::Nothing,
                    row,
                    nested: false,
                });
        }
        files.extend(rest.into_values());
        for file in &mut files {
            file.nested = status.is_nested(&file.path);
        }
        files
    }

    /// What pressing the checkbox sends. A half-ticked one ticks, as a half-done
    /// thing is finished before it is undone. Nothing for a conflict.
    pub fn toggled(&self) -> Option<RepoMessage> {
        let on = self.staged != Staged::Everything;
        (!self.is_conflicted()).then(|| RepoMessage::Ticked(vec![self.path.clone()], on))
    }

    /// Whether `row` is one of this file's entries, so that the file stays
    /// highlighted when its staged half is the one open.
    pub fn holds(&self, row: StagingRow, status: &WorktreeStatus) -> bool {
        let path = match row.section {
            Section::Staged => status.staged.get(row.index).map(|c| &c.path),
            Section::Unstaged => status.unstaged.get(row.index).map(|c| &c.path),
            Section::Untracked => status.untracked.get(row.index),
            Section::Conflicted => status.conflicted.get(row.index).map(|c| &c.path),
        };
        path == Some(&self.path) && (row.section == Section::Conflicted) == self.is_conflicted()
    }

    pub fn is_conflicted(&self) -> bool {
        self.what == What::Conflicted
    }
}

/// Whether this is a new folder, which is one entry with all that is in it.
pub fn is_folder(path: &Path) -> bool {
    path.to_string_lossy().ends_with(std::path::is_separator)
}

/// The two halves of a file that is staged in part: what is not staged, and
/// what is. Nothing for a file that has only one.
pub fn halves(path: &Path, status: &WorktreeStatus) -> Option<(StagingRow, StagingRow)> {
    let find = |section, changes: &[FileChange]| {
        let index = changes.iter().position(|change| change.path == path)?;
        Some(StagingRow { section, index })
    };
    Some((
        find(Section::Unstaged, &status.unstaged)?,
        find(Section::Staged, &status.staged)?,
    ))
}

/// Which row to open once the working directory was read again.
///
/// The file that was open, wherever it is now: the same half of it when there
/// still is one, and the other when that was all staged or unstaged. A file that
/// is gone gives way to the first one, so that there is something to read. That is one in
/// conflict while there is any, which is what has to be done first.
pub fn reopen(status: &WorktreeStatus, was: Option<(Section, &Path)>) -> Option<StagingRow> {
    let files = ChangedFile::all(status);
    let file = was.and_then(|(_, path)| files.iter().find(|file| file.path == path));
    if let (Some(file), Some((section, path))) = (file, was) {
        let same = halves(path, status).and_then(|(unstaged, staged)| {
            [unstaged, staged]
                .into_iter()
                .find(|r| r.section == section)
        });
        return Some(same.unwrap_or(file.row));
    }
    files.first().map(|file| file.row)
}

/// How much of `files` is staged, for the checkbox above them all.
pub fn staged_of(files: &[ChangedFile]) -> Staged {
    let mut files = files.iter().filter(|file| !file.is_conflicted()).peekable();
    if files.peek().is_none() {
        return Staged::Nothing;
    }
    let (mut some, mut every) = (false, true);
    for file in files {
        some |= file.staged != Staged::Nothing;
        every &= file.staged == Staged::Everything;
    }
    match (some, every) {
        (_, true) => Staged::Everything,
        (true, false) => Staged::Partly,
        (false, false) => Staged::Nothing,
    }
}

/// What the Commit button does right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Commit {
    /// There is nothing to commit, or something has to be finished first.
    Nothing,
    /// Commits the files with something staged.
    Staged(usize),
    /// Nothing is staged, so it takes the files that are ticked.
    Ticked(usize),
    /// Replaces the last commit, with whatever is staged added to it.
    Amend,
}

impl Commit {
    pub fn of(repo: &OpenRepo) -> Self {
        let status = &repo.status;
        if repo.state.is_in_progress() || !status.conflicted.is_empty() {
            return Self::Nothing;
        }
        if repo.draft.amend {
            return Self::Amend;
        }
        let files = repo.changed_files();
        let taken = files.iter().filter(|file| file.staged != Staged::Nothing);
        match (taken.count(), repo.commits_index()) {
            (0, _) => Self::Nothing,
            (files, true) => Self::Staged(files),
            (files, false) => Self::Ticked(files),
        }
    }

    /// What pressing it sends. Nothing until there is a message: Git aborts a
    /// commit without one.
    pub fn message(self, draft: &Draft) -> Option<RepoMessage> {
        if !draft.is_ready() {
            return None;
        }
        match self {
            Self::Nothing => None,
            Self::Staged(_) | Self::Amend => Some(RepoMessage::CommitRequested),
            Self::Ticked(_) => Some(RepoMessage::CommitAllRequested),
        }
    }

    pub fn label(self, text: &Catalogue) -> String {
        let counted = |count: usize, one, other| {
            text.plural(count, one, other)
                .replace("{count}", &count.to_string())
        };
        match self {
            Self::Nothing => text.get("commit.button").to_owned(),
            Self::Staged(files) | Self::Ticked(files) => {
                counted(files, "commit.files.one", "commit.files.other")
            }
            Self::Amend => text.get("commit.amend").to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use hidegit_core::model::RepoState;

    use super::*;
    use crate::app::Hidegit;
    use crate::fixtures::{app_with, change, conflicted, dirty};
    use std::sync::Arc;

    fn status() -> WorktreeStatus {
        WorktreeStatus {
            nested: Vec::new(),
            staged: vec![
                change("src/new.rs", ChangeStatus::Added),
                change("src/whole.rs", ChangeStatus::Modified),
            ],
            unstaged: vec![
                change("a.rs", ChangeStatus::Modified),
                change("src/new.rs", ChangeStatus::Modified),
            ],
            untracked: vec!["notes.txt".into()],
            ..WorktreeStatus::default()
        }
    }

    fn file(name: &str) -> ChangedFile {
        ChangedFile::all(&status())
            .into_iter()
            .find(|file| file.path == Path::new(name))
            .unwrap()
    }

    /// It was put together four times for every message and every frame.
    #[test]
    fn the_list_of_files_is_only_put_together_when_it_may_be_another() {
        let mut app = app_with(1);
        let repo = &mut app.app.repos[0];
        *repo.status = dirty();
        *repo.areas = vec![PathBuf::from("src")];
        let first = repo.changed_files();
        let is_same = |repo: &OpenRepo| Arc::ptr_eq(&first, &repo.changed_files());
        let _ = (Commit::of(repo), repo.touched(), repo.narrowed());
        assert!(is_same(repo));

        let path = first[0].path.clone();
        let ticked = RepoMessage::Ticked(vec![path], false);
        let _ = app.update(crate::Message::Repo(0, ticked));
        let repo = &mut app.app.repos[0];
        assert!(!is_same(repo));
        assert_eq!(repo.changed_files()[0].staged, Staged::Nothing);
        let counts = repo.changed_in_areas();
        *repo.areas = Vec::new();
        assert_ne!(repo.changed_in_areas(), counts);
        *repo.status = WorktreeStatus::default();
        assert!(repo.changed_files().is_empty());
    }

    #[test]
    fn a_file_is_listed_once_however_many_entries_git_has_for_it() {
        let paths: Vec<_> = ChangedFile::all(&status())
            .into_iter()
            .map(|file| file.path.display().to_string())
            .collect();
        assert_eq!(paths, ["a.rs", "notes.txt", "src/new.rs", "src/whole.rs"]);
    }

    #[test]
    fn the_checkbox_is_the_index() {
        assert_eq!(file("a.rs").staged, Staged::Nothing);
        assert_eq!(file("notes.txt").staged, Staged::Nothing);
        assert_eq!(file("src/new.rs").staged, Staged::Partly);
        assert_eq!(file("src/whole.rs").staged, Staged::Everything);
    }

    #[test]
    fn a_new_file_edited_again_is_still_new_and_opens_on_what_is_left() {
        let file = file("src/new.rs");
        assert_eq!(file.what, What::Changed(ChangeStatus::Added));
        assert_eq!(
            file.row,
            StagingRow {
                section: Section::Unstaged,
                index: 1
            }
        );
        let staged = StagingRow {
            section: Section::Staged,
            index: 0,
        };
        assert!(file.holds(staged, &status()), "its other half is its own");
    }

    #[test]
    fn only_a_full_tick_is_taken_away_and_the_others_are_filled() {
        for name in ["a.rs", "notes.txt", "src/new.rs"] {
            assert!(matches!(
                file(name).toggled(),
                Some(RepoMessage::Ticked(_, true))
            ));
        }
        assert!(matches!(
            file("src/whole.rs").toggled(),
            Some(RepoMessage::Ticked(_, false))
        ));
    }

    #[test]
    fn a_conflict_comes_first_and_cannot_be_ticked() {
        let mut status = status();
        status.conflicted = conflicted().conflicted;
        let files = ChangedFile::all(&status);
        assert!(files[0].is_conflicted());
        assert!(files[0].toggled().is_none());
    }

    #[test]
    fn the_checkbox_above_them_all_sums_them_up() {
        let files = ChangedFile::all(&status());
        assert_eq!(staged_of(&files), Staged::Partly);
        assert_eq!(staged_of(&files[..2]), Staged::Nothing);
        assert_eq!(staged_of(&files[3..]), Staged::Everything);
        assert_eq!(staged_of(&[]), Staged::Nothing);
    }

    /// A repository with `status` and a message ready to commit.
    fn ready(status: WorktreeStatus) -> Hidegit {
        let mut app = app_with(2);
        *app.app.repos[0].status = status;
        app.app.repos[0].draft.subject = "fix: something".to_owned();
        app
    }

    fn sends(app: &Hidegit) -> Option<RepoMessage> {
        let repo = &app.app.repos[0];
        Commit::of(repo).message(&repo.draft)
    }

    #[test]
    fn with_something_staged_only_that_is_committed() {
        let app = ready(dirty());
        assert_eq!(Commit::of(&app.app.repos[0]), Commit::Staged(1));
        assert!(matches!(sends(&app), Some(RepoMessage::CommitRequested)));
    }

    #[test]
    fn with_nothing_staged_the_button_takes_what_is_ticked_which_is_everything() {
        let mut status = dirty();
        status.staged.clear();
        let app = ready(status);
        let commit = Commit::of(&app.app.repos[0]);
        assert_eq!(commit, Commit::Ticked(2));
        assert_eq!(commit.label(&Catalogue::default()), "Commit 2 files");
        assert!(matches!(sends(&app), Some(RepoMessage::CommitAllRequested)));
    }

    #[test]
    fn nothing_is_committed_without_a_message_or_mid_operation_or_over_a_conflict() {
        let mut app = ready(dirty());
        app.app.repos[0].draft.subject = "  ".to_owned();
        assert!(sends(&app).is_none());

        let mut app = ready(dirty());
        app.app.repos[0].state = RepoState::Rebasing;
        assert!(sends(&app).is_none());

        assert!(sends(&ready(conflicted())).is_none());
        assert!(sends(&ready(WorktreeStatus::default())).is_none());
    }

    #[test]
    fn amending_needs_nothing_staged() {
        let mut app = ready(WorktreeStatus::default());
        app.app.repos[0].draft.amend = true;
        assert_eq!(Commit::of(&app.app.repos[0]), Commit::Amend);
        assert!(matches!(sends(&app), Some(RepoMessage::CommitRequested)));
    }
}
