//! Which files go into the next commit.
//!
//! With nothing staged that is every file but those that somebody has taken out, whole or
//! by the line, and nothing is written until the commit is made: a tick is a note in here.
//! Once something is staged, in a terminal or by a merge, the index is what is committed,
//! and a tick stages. That takes `git` a moment, so the tick is shown first, and one `git`
//! runs after the other however fast they are pressed.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use hidegit_core::model::{Diff, FileDiff, FileDiffContent, LineKind, WorktreeStatus, both_names};
use hidegit_core::ops::{Patch, ToCommit};
use hidegit_core::patch::{self, Selection};
use hidegit_core::watch::Change;

use crate::app::{Hidegit, blocking, borrowed};
use crate::areas::area_of;
use crate::changes::{ChangedFile, Staged};
use crate::diff::Place;
use crate::message::{Message, RepoMessage, UiError};
use crate::state::{DetailPane, OpenRepo, Section};
use crate::task::Task;

/// The files of a status with their ticks and areas, and which numbers they were put
/// together of.
#[derive(Debug, Default)]
pub struct Kept(RefCell<Option<(Of, Files)>>);

type Of = ([u64; 3], bool);

/// The files, and for each the area that it is in, by its place among the areas.
type Files = (Arc<[ChangedFile]>, Arc<[Option<usize>]>);

/// What is known of the ticks beside the index.
#[derive(Debug, Default)]
pub struct Ticks {
    /// Not to go into a commit that takes all the others.
    out: BTreeSet<PathBuf>,
    /// Of these, some lines are not to go into it.
    parts: BTreeMap<PathBuf, Part>,
    /// Pressed, and not in the status yet.
    shown: BTreeMap<PathBuf, bool>,
    /// Those of them that no `git` has been started for.
    waiting: BTreeMap<PathBuf, bool>,
    writing: bool,
    /// Asked for while the index was being written, and done once it is.
    then: Option<RepoMessage>,
    /// Something here was staged or unstaged by hand since the index was last empty.
    by_hand: bool,
    committing: Committing,
}

/// A file that goes in without some of its lines.
#[derive(Debug, Clone)]
struct Part {
    /// The diff that the lines are places in.
    file: FileDiff,
    out: BTreeSet<Place>,
}

impl Part {
    /// The same lines of the file as it is now. A line is known by its words, and by which
    /// of those with the same words it is.
    fn moved_to(&self, file: &FileDiff) -> Self {
        if self.file == *file {
            return self.clone();
        }
        let out: BTreeSet<_> = named(&self.file)
            .into_iter()
            .filter(|(_, place)| self.out.contains(place))
            .map(|(name, _)| name)
            .collect();
        let places = named(file).into_iter();
        Self {
            out: places
                .filter(|(name, _)| out.contains(name))
                .map(|(_, place)| place)
                .collect(),
            file: file.clone(),
        }
    }

    fn patch(&self) -> Option<Patch> {
        let places = changed(&self.file).into_iter();
        let taken = places.filter(|place| !self.out.contains(place));
        // `ticked_by_line` lets no file in here that hides something.
        let text = patch::serialize(&self.file, &selection(taken))
            .inspect_err(|error| tracing::error!(%error, "a part of a file is not committed"))
            .ok()??;
        Some(Patch {
            file: self.file.path.clone(),
            text,
            reverse: false,
        })
    }
}

/// The lines of a diff that can be ticked.
fn changed(file: &FileDiff) -> Vec<Place> {
    named(file).into_iter().map(|(_, place)| place).collect()
}

/// The same, each with what tells it from the others.
fn named(file: &FileDiff) -> Vec<((bool, &str, usize), Place)> {
    let FileDiffContent::Text { hunks } = &file.content else {
        return Vec::new();
    };
    let mut seen: BTreeMap<(bool, &str), usize> = BTreeMap::new();
    let mut all = Vec::new();
    for (at, hunk) in hunks.iter().enumerate() {
        for (line_at, line) in hunk.lines.iter().enumerate() {
            if line.kind == LineKind::Context {
                continue;
            }
            let name = (line.kind == LineKind::Added, line.text.as_str());
            let nth = seen.entry(name).or_default();
            all.push(((name.0, name.1, *nth), (at, line_at)));
            *nth += 1;
        }
    }
    all
}

pub(crate) fn selection(places: impl IntoIterator<Item = Place>) -> Selection {
    let places = places.into_iter();
    places.fold(Selection::default(), |all, (hunk, line)| {
        all.with_lines(hunk, [line])
    })
}

/// Where a commit of the ticked files is. Those files are in the index for a moment, which
/// is not what somebody has staged.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Committing {
    #[default]
    No,
    UnderWay,
    /// Over, and the status is still the one from before.
    Over,
}

impl Ticks {
    /// Whether the index is being written, or is about to be.
    pub fn is_busy(&self) -> bool {
        self.writing || !self.waiting.is_empty()
    }

    pub fn is_committing(&self) -> bool {
        self.committing != Committing::No
    }

    /// Does `message` once the index is written.
    pub(crate) fn wait_with(&mut self, message: RepoMessage) {
        self.then = Some(message);
    }

    pub(crate) fn commit_begins(&mut self) {
        self.committing = Committing::UnderWay;
    }

    pub(crate) fn commit_ends(&mut self) {
        if self.committing == Committing::UnderWay {
            self.committing = Committing::Over;
        }
    }

    fn keep(&mut self, path: PathBuf, part: Part) {
        self.parts.remove(&path);
        self.out.remove(&path);
        if part.out.is_empty() {
            return;
        }
        if part.out.len() == changed(&part.file).len() {
            self.out.insert(path);
        } else {
            self.parts.insert(path, part);
        }
    }

    /// The files that go in without some of their lines.
    pub(crate) fn parts(&self) -> impl Iterator<Item = &PathBuf> {
        self.parts.keys()
    }

    /// The same for one of them, once its diff is there.
    pub(crate) fn move_part(&mut self, file: &FileDiff) {
        if file.content == FileDiffContent::Unread {
            return;
        }
        if let Some(part) = self.parts.remove(&file.path)
            && file.is_divisible()
        {
            self.keep(file.path.clone(), part.moved_to(file));
        }
    }

    /// A part of a file is about to be staged or unstaged, or what is staged committed.
    pub(crate) fn by_hand(&mut self) {
        self.by_hand = true;
    }
}

impl OpenRepo {
    /// Whether the next commit is what is in the index, and not what is ticked. Amending
    /// is that too, so that a message can be changed and nothing else, and so is what a
    /// merge or a rebase goes on with.
    pub fn commits_index(&self) -> bool {
        let is_so = self.draft.amend || self.state.is_in_progress() || self.has_staged();
        is_so && !self.ticks.is_committing()
    }

    /// The open file, where its lines are ticked for the next commit and not picked for a
    /// button.
    fn ticked_by_line(&self) -> Option<&FileDiff> {
        let DetailPane::WorkingDirectory {
            unstaged,
            selected: Some(row),
            ..
        } = &self.detail
        else {
            return None;
        };
        if self.commits_index() || row.section != Section::Unstaged {
            return None;
        }
        let file = unstaged.files.get(row.index)?;
        file.is_divisible().then_some(file)
    }

    pub fn ticks_lines(&self) -> bool {
        self.ticked_by_line().is_some()
    }

    /// The boxes of the open file's changed lines that have a tick: those that go into the
    /// next commit, or that are picked for a button while the index is what is committed.
    pub fn is_line_ticked(&self, place: Place) -> bool {
        match (self.ticked_by_line(), &self.detail) {
            (Some(file), _) if self.ticks.out.contains(&file.path) => false,
            (Some(file), _) => {
                let part = self.ticks.parts.get(&file.path);
                part.is_none_or(|part| !part.out.contains(&place))
            }
            (None, DetailPane::WorkingDirectory { lines, .. }) => lines.contains(&place),
            _ => false,
        }
    }

    /// The lines of the open file that do not go into the commit with the others.
    pub fn lines_left_out(&self) -> BTreeSet<Place> {
        let file = self.ticked_by_line();
        let part = file.and_then(|file| self.ticks.parts.get(&file.path));
        part.map(|part| part.out.clone()).unwrap_or_default()
    }

    /// Ticks or unticks lines of the open file.
    pub(crate) fn tick_lines(&mut self, places: Vec<Place>, on: bool) {
        let Some(file) = self.ticked_by_line().cloned() else {
            return;
        };
        let path = file.path.clone();
        let all: BTreeSet<_> = changed(&file).into_iter().collect();
        let mut out = match self.ticks.parts.remove(&path) {
            Some(part) => part.out,
            None if self.ticks.out.contains(&path) => all.clone(),
            None => BTreeSet::new(),
        };
        for place in places.into_iter().filter(|place| all.contains(place)) {
            if on {
                out.remove(&place);
            } else {
                out.insert(place);
            }
        }
        self.ticks.keep(path, Part { file, out });
    }

    fn has_staged(&self) -> bool {
        !self.status.staged.is_empty() || !self.ticks.shown.is_empty()
    }

    /// The files that are not committed, with their ticks: whether they go into the next
    /// commit. They are asked for several times for every message and every frame, and only
    /// put together when they may be others.
    pub fn changed_files(&self) -> Arc<[ChangedFile]> {
        self.files_and_areas().0
    }

    pub(crate) fn files_and_areas(&self) -> Files {
        let now = (
            [
                self.status.number(),
                self.ticks.number(),
                self.areas.number(),
            ],
            self.commits_index(),
        );
        let mut kept = self.files.0.borrow_mut();
        if let Some((of, files)) = &*kept
            && *of == now
        {
            return files.clone();
        }
        let files: Arc<[_]> = self.put_together().into();
        let areas = files.iter().map(|file| {
            let area = area_of(&self.areas, &file.path)?;
            self.areas.iter().position(|one| one == area)
        });
        let areas: Arc<[_]> = areas.collect();
        let files = (files, areas);
        *kept = Some((now, files.clone()));
        files
    }

    fn put_together(&self) -> Vec<ChangedFile> {
        let mut files = ChangedFile::all(&self.status);
        let by_index = self.commits_index();
        for file in files.iter_mut().filter(|file| !file.is_conflicted()) {
            let path = &file.path;
            file.staged = match by_index {
                true => match self.ticks.shown.get(path) {
                    Some(true) => Staged::Everything,
                    Some(false) => Staged::Nothing,
                    None => file.staged,
                },
                false if self.ticks.out.contains(path) => Staged::Nothing,
                false if self.ticks.parts.contains_key(path) => Staged::Partly,
                false => Staged::Everything,
            };
        }
        files
    }

    /// The files that a commit takes.
    pub(crate) fn ticked(&self) -> Vec<PathBuf> {
        let files = self.changed_files();
        let taken = files.iter().filter(|file| file.staged != Staged::Nothing);
        taken.map(|file| file.path.clone()).collect()
    }

    /// Replaces the status. It `is_last` when nothing has changed since it was read.
    pub(crate) fn take_status(&mut self, status: WorktreeStatus, is_last: bool) {
        let had_staged = self.has_staged();
        let before = self.changed_files();
        self.status = status.into();
        if !is_last {
            return;
        }
        if !self.ticks.is_busy() {
            self.ticks.shown.clear();
        }
        // What is left when nothing is staged any more was left out, or taken out. Ticking
        // it now would put it in the next commit.
        if !self.has_staged() && !self.ticks.is_committing() {
            let by_hand = std::mem::take(&mut self.ticks.by_hand);
            if had_staged && by_hand {
                self.ticks.out = before.iter().map(|file| file.path.clone()).collect();
                self.ticks.parts.clear();
            }
        }
        if self.ticks.committing == Committing::Over {
            self.ticks.committing = Committing::No;
        }
        if self.ticks.out.is_empty() && self.ticks.parts.is_empty() {
            return;
        }
        let files = self.changed_files();
        let there: BTreeSet<_> = files.iter().map(|file| &file.path).collect();
        self.ticks.out.retain(|path| there.contains(path));
        self.ticks.parts.retain(|path, _| there.contains(path));
    }

    /// Finds the lines that are left out again in the files as they are now.
    pub(crate) fn move_ticks(&mut self, unstaged: &Diff) {
        for path in self.ticks.parts().cloned().collect::<Vec<_>>() {
            match unstaged.files.iter().find(|file| file.path == path) {
                Some(file) => self.ticks.move_part(file),
                None => _ = self.ticks.parts.remove(&path),
            }
        }
    }

    /// What of `what` is ticked, for a commit in several repositories at once.
    pub(crate) fn only_ticked(&self, what: ToCommit) -> Option<ToCommit> {
        let ticked: BTreeSet<_> = self.ticked().into_iter().collect();
        what.only(|path| ticked.contains(path), self.to_stage().1)
    }

    /// What to stage for a commit of what is ticked: whole files, and parts of others.
    pub(crate) fn to_stage(&self) -> (Vec<PathBuf>, Vec<Patch>) {
        let (parts, whole): (Vec<_>, Vec<_>) = self
            .ticked()
            .into_iter()
            .partition(|path| self.ticks.parts.contains_key(path));
        let parts = parts.iter().filter_map(|path| self.ticks.parts.get(path));
        let patches = parts.filter_map(Part::patch).collect();
        (both_names(&whole, &self.status.unstaged), patches)
    }
}

impl Hidegit {
    /// Ticks or unticks `paths`.
    pub(crate) fn tick(&mut self, index: usize, paths: Vec<PathBuf>, on: bool) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        if repo.commits_index() {
            let message = match on {
                true => RepoMessage::StageRequested(paths),
                false => RepoMessage::UnstageRequested(paths),
            };
            return self.update_repo(index, message);
        }
        for path in paths {
            repo.ticks.parts.remove(&path);
            if on {
                repo.ticks.out.remove(&path);
            } else {
                repo.ticks.out.insert(path);
            }
        }
        Task::none()
    }

    /// Stages or unstages `paths`: on screen at once, and in the index as soon as no other
    /// `git` writes it.
    pub(crate) fn stage(&mut self, index: usize, paths: &[PathBuf], on: bool) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        let changes = match on {
            true => &repo.status.unstaged,
            false => &repo.status.staged,
        };
        repo.ticks.by_hand = true;
        for path in both_names(paths, changes) {
            repo.ticks.shown.insert(path.clone(), on);
            repo.ticks.waiting.insert(path, on);
        }
        self.write_ticks(index)
    }

    fn write_ticks(&mut self, index: usize) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        if repo.ticks.writing || repo.ticks.waiting.is_empty() {
            return Task::none();
        }
        repo.ticks.writing = true;
        let (mut on, mut off) = (Vec::new(), Vec::new());
        for (path, is_on) in std::mem::take(&mut repo.ticks.waiting) {
            if is_on { &mut on } else { &mut off }.push(path);
        }
        let backend = Arc::clone(&repo.backend);
        blocking(move || {
            if !off.is_empty() {
                backend.unstage(&borrowed(&off))?;
            }
            if !on.is_empty() {
                backend.stage(&borrowed(&on))?;
            }
            Ok(())
        })
        .map(move |result| Message::Repo(index, RepoMessage::TicksWritten(Box::new(result))))
    }

    pub(crate) fn ticks_written(
        &mut self,
        index: usize,
        result: Result<(), UiError>,
    ) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        repo.ticks.writing = false;
        let changed = RepoMessage::RepositoryChanged(Change::Worktree);
        if let Err(error) = result {
            // It may have got part of the way. What is so is read again.
            repo.ticks.waiting.clear();
            repo.ticks.then = None;
            self.app.toast(&error);
            return self.update_repo(index, changed);
        }
        if repo.ticks.is_busy() {
            return self.write_ticks(index);
        }
        let then = repo.ticks.then.take();
        let read = self.update_repo(index, changed);
        match then {
            Some(then) => Task::batch([read, self.update_repo(index, then)]),
            None => read,
        }
    }
}
