//! The reflog in the history column: what `HEAD` was, one entry for every time it
//! moved, and which of those commits nothing leads to any more.
//!
//! A commit chosen here is shown like any other, so it can be read before anything is
//! done about it. What brings it back is what a commit offers anywhere: a branch
//! there, or a reset to it.

use std::sync::Arc;

use hidegit_core::model::{ObjectId, ReflogEntry};

use crate::app::{Hidegit, blocking};
use crate::message::{Message, RepoMessage, UiError};
use crate::state::{OpenRepo, Selection};
use crate::task::Task;

/// How far back it goes. Git itself forgets an entry after 90 days.
const MOST: usize = 1_000;

#[derive(Debug, Clone)]
pub enum ReflogMessage {
    Requested,
    Loaded(Box<Result<Vec<ReflogEntry>, UiError>>),
    /// An entry, by its place in [`ReflogEntry::index`].
    Chosen(usize),
    /// Only what nothing leads to, or everything.
    LostOnly(bool),
    Dismissed,
}

impl From<ReflogMessage> for RepoMessage {
    fn from(message: ReflogMessage) -> Self {
        Self::Reflog(message)
    }
}

/// The reflog of `HEAD`, while the column shows it.
#[derive(Debug, Default)]
pub struct Reflog {
    /// `None` until it was read once.
    pub entries: Option<Vec<ReflogEntry>>,
    /// Which one is open, by its `index`.
    pub chosen: Option<usize>,
    pub lost_only: bool,
}

impl Reflog {
    fn all(&self) -> &[ReflogEntry] {
        self.entries.as_deref().unwrap_or_default()
    }

    /// Those in the list, newest first.
    pub fn shown(&self) -> Vec<&ReflogEntry> {
        let all = self.all().iter();
        all.filter(|entry| entry.is_lost || !self.lost_only)
            .collect()
    }

    /// How many commits nothing leads to. One can be in the log more than once.
    pub fn lost(&self) -> usize {
        let lost = self.all().iter().filter(|entry| entry.is_lost);
        let lost: std::collections::HashSet<_> = lost.map(|entry| entry.new_id).collect();
        lost.len()
    }

    pub fn has(&self, id: ObjectId) -> bool {
        self.all().iter().any(|entry| entry.new_id == id)
    }

    pub fn open(&self) -> Option<&ReflogEntry> {
        let chosen = self.chosen?;
        self.all().iter().find(|entry| entry.index == chosen)
    }

    /// The entry `delta` rows away from the one that is open. Those whose commit is
    /// gone are passed over: there is nothing to show.
    pub fn beside(&self, delta: i32) -> Option<usize> {
        let shown = self.shown();
        let there: Vec<_> = shown.iter().filter(|e| e.summary.is_some()).collect();
        let last = there.len().checked_sub(1)?;
        let at = there.iter().position(|e| Some(e.index) == self.chosen);
        let to = at.map_or(0, |at| {
            (at as i64 + i64::from(delta)).clamp(0, last as i64) as usize
        });
        Some(there[to].index)
    }
}

impl OpenRepo {
    /// Reads it, now or again.
    pub(crate) fn read_reflog(&self, index: usize) -> Task<Message> {
        let backend = Arc::clone(&self.backend);
        blocking(move || backend.reflog("HEAD", MOST)).map(move |read| {
            let read = ReflogMessage::Loaded(Box::new(read));
            Message::Repo(index, read.into())
        })
    }
}

impl Hidegit {
    pub(crate) fn update_reflog(&mut self, index: usize, message: ReflogMessage) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        if matches!(message, ReflogMessage::Requested) {
            // One thing at a time in the column.
            repo.below = None;
            let reflog = repo.reflog.get_or_insert_with(Reflog::default);
            let open = reflog.chosen.map(ReflogMessage::Chosen);
            let open = open.map(|open| Task::done(Message::Repo(index, open.into())));
            let read = repo.read_reflog(index);
            return Task::batch(open.into_iter().chain([read]));
        }
        let Some(reflog) = &mut repo.reflog else {
            return Task::none();
        };
        match message {
            ReflogMessage::Requested => Task::none(),
            ReflogMessage::Loaded(read) => {
                let is_first = reflog.entries.is_none();
                let read = match *read {
                    Ok(read) if read.is_empty() && is_first => {
                        repo.reflog = None;
                        self.app
                            .note("toast.no-reflog.title", "toast.no-reflog.body", &[]);
                        return Task::none();
                    }
                    Ok(read) => read,
                    Err(error) => {
                        // What was read before is still on screen.
                        repo.reflog = repo.reflog.take().filter(|_| !is_first);
                        self.app.toast(&error);
                        return Task::none();
                    }
                };
                // It moved on by itself: a new entry pushes the others down.
                let open = reflog.open().map(|entry| (entry.new_id, entry.who.time));
                reflog.entries = Some(read);
                let same = open.and_then(|open| {
                    let mut all = reflog.all().iter();
                    all.find(|entry| (entry.new_id, entry.who.time) == open)
                });
                reflog.chosen = same.map(|entry| entry.index);
                match reflog.beside(0).filter(|_| is_first) {
                    Some(first) => self.update_reflog(index, ReflogMessage::Chosen(first)),
                    None => Task::none(),
                }
            }
            ReflogMessage::Chosen(chosen) => {
                let entry = reflog.all().iter().find(|entry| entry.index == chosen);
                let Some(entry) = entry.filter(|entry| entry.summary.is_some()) else {
                    return Task::none();
                };
                let show = Selection::Commit(entry.new_id);
                reflog.chosen = Some(chosen);
                Task::done(Message::Repo(index, RepoMessage::Selected(show)))
            }
            ReflogMessage::LostOnly(lost_only) => {
                reflog.lost_only = lost_only;
                let is_shown = |entry: &&ReflogEntry| Some(entry.index) == reflog.chosen;
                match reflog.shown().into_iter().find(is_shown) {
                    Some(_) => Task::none(),
                    None => match reflog.beside(0) {
                        Some(first) => self.update_reflog(index, ReflogMessage::Chosen(first)),
                        None => Task::none(),
                    },
                }
            }
            ReflogMessage::Dismissed => {
                repo.reflog = None;
                let list = &repo.graph;
                // A lost commit is in no list that is on screen now.
                let is_listed = |id| list.commits.iter().any(|commit| commit.id == id);
                let is_lost =
                    matches!(repo.selection, Some(Selection::Commit(id)) if !is_listed(id));
                let back = list.commits.get(list.selected).filter(|_| is_lost);
                back.map_or_else(Task::none, |commit| {
                    let show = Selection::Commit(commit.id);
                    Task::done(Message::Repo(index, RepoMessage::Selected(show)))
                })
            }
        }
    }
}

#[cfg(test)]
mod tests;
