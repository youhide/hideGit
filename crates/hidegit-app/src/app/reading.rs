//! What a repository looks like: opened, read again, and what is selected in it.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use hidegit_core::graph::Checkpoints;
use hidegit_core::model::{FileDiffContent, LogPage, ObjectId, RevSpec};
use hidegit_core::watch::Change;
use hidegit_core::{GitBackend, GitError, HybridBackend};

use super::work::{blocking, elsewhere};
use super::{Hidegit, selected_path, unanswered};
use crate::areas::Below;
use crate::message::{CommitLoad, Message, OpenedRepository, Page, Refreshed, RepoMessage};
use crate::preview::{self, Preview};
use crate::reflog::ReflogMessage;
use crate::state::{DetailPane, GraphView, PAGE_SIZE, Section, Selection};
use crate::task::Task;
use crate::{forge, tools};

impl Hidegit {
    pub(super) fn reading(&mut self, index: usize, message: RepoMessage) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        match message {
            RepoMessage::Selected(selection) => {
                repo.selection = Some(selection.clone());
                // A filter written against the last commit's files would hide
                // most of this one's, with nothing on screen saying why.
                repo.file_filter.clear();

                match selection {
                    // Everything in it is read already.
                    Selection::Overview => Task::none(),
                    Selection::Commit(id) => {
                        // One that is in no reflog was chosen elsewhere.
                        repo.reflog = repo.reflog.take().filter(|reflog| reflog.has(id));
                        // One that is not among those of the area is still to be seen.
                        let is_in = |below: &Below| below.view.commits.iter().any(|c| c.id == id);
                        repo.below = repo.below.take().filter(is_in);
                        let below = below_of(&mut repo.below);
                        for view in [Some(&mut repo.graph), below].into_iter().flatten() {
                            if let Some(row) = view.commits.iter().position(|c| c.id == id) {
                                view.selected = row;
                                view.scroll_to_selection();
                            }
                        }
                        repo.detail = DetailPane::Loading;
                        repo.hunk = 0;

                        let backend = Arc::clone(&repo.backend);
                        blocking(move || load_commit(backend.as_ref(), id)).map(move |result| {
                            Message::Repo(index, RepoMessage::DetailLoaded(Box::new(result)))
                        })
                    }
                    Selection::WorkingDirectory => {
                        // Selected again to be read again, after every write.
                        // What is on screen stays until the new one arrives:
                        // blanking it would close the file being worked through.
                        if !matches!(repo.detail, DetailPane::WorkingDirectory { .. }) {
                            repo.detail = DetailPane::Loading;
                            repo.hunk = 0;
                        }
                        if !repo.reading_status.begin() {
                            return Task::none();
                        }

                        repo.read_status(index)
                    }
                    // A stash is a commit, so it needs no diff code of its own —
                    // `git stash show` is exactly a commit against its first
                    // parent. The index is resolved to an id here, because the
                    // index is what the list is keyed by and the id is what reads.
                    Selection::Stash(at) => {
                        let Some(id) = repo.stashes.get(at).map(|entry| entry.id) else {
                            return Task::none();
                        };
                        repo.detail = DetailPane::Loading;
                        repo.hunk = 0;

                        let backend = Arc::clone(&repo.backend);
                        blocking(move || load_commit(backend.as_ref(), id)).map(move |result| {
                            Message::Repo(index, RepoMessage::DetailLoaded(Box::new(result)))
                        })
                    }
                    // The one selection whose contents are not in the
                    // repository, so it is loaded from the forge rather than
                    // through the backend.
                    Selection::PullRequest(number) => {
                        let (Some(client), Some(forge_repo)) =
                            (self.app.forge.client.clone(), repo.prs.repo.clone())
                        else {
                            return Task::none();
                        };
                        repo.detail = DetailPane::Loading;
                        repo.hunk = 0;

                        forge::detail(client, index, forge_repo, number)
                    }
                }
            }

            RepoMessage::HistoryNarrowed(area) => self.narrow_history(index, area),

            RepoMessage::AreaRead(id, read) => self.area_read(index, id, *read),

            RepoMessage::ChangesNarrowed(area) => {
                repo.changes_in = area;
                Task::none()
            }

            RepoMessage::GraphScrolled(rows) => {
                let view = repo.listed_mut();
                view.scroll += rows;
                view.clamp_scroll();
                Task::none()
            }

            RepoMessage::GraphScrolledTo(fraction) => {
                // The scrollable range is the history minus one screenful: the
                // last row belongs at the bottom of the window, not at the top
                // of an empty one.
                let view = repo.listed_mut();
                let total = view.total.max(view.commits.len());
                let last = total.saturating_sub(view.viewport_rows.max(1));

                view.scroll = fraction.clamp(0.0, 1.0) * last as f32;
                view.clamp_scroll();

                // Dragging to somewhere history has not been loaded yet is the
                // whole point of a scrollbar on a hundred thousand commits.
                self.load_more_task(index)
            }

            RepoMessage::Reflog(message) => self.update_reflog(index, message),

            RepoMessage::SelectionMoved(delta) => {
                if let Some(reflog) = &repo.reflog {
                    return reflog.beside(delta).map_or_else(Task::none, |to| {
                        self.update_reflog(index, ReflogMessage::Chosen(to))
                    });
                }
                let view = repo.listed_mut();
                if view.is_empty() {
                    return Task::none();
                }
                let last = view.commits.len() - 1;
                let next = (view.selected as i64 + delta as i64).clamp(0, last as i64) as usize;

                view.selected = next;
                view.scroll_to_selection();

                let id = view.commits[next].id;
                Task::done(Message::Repo(
                    index,
                    RepoMessage::Selected(Selection::Commit(id)),
                ))
            }

            RepoMessage::DiffModeToggled => {
                // Nobody would see it change where only one column fits.
                if !self.app.diff_is_narrow {
                    repo.diff_mode = repo.diff_mode.toggled();
                }
                Task::none()
            }

            RepoMessage::HunkStepped(delta) => {
                if let Some(file) = crate::diff::shown(repo) {
                    let last = file.content.hunks().len().saturating_sub(1);
                    repo.hunk = (repo.hunk as i64 + delta as i64).clamp(0, last as i64) as usize;
                }
                Task::none()
            }

            RepoMessage::FileSelected(file) => {
                if let DetailPane::Commit { file: current, .. } = &mut repo.detail {
                    *current = file;
                    repo.hunk = 0;
                }
                // Clicking a row means the next keystroke is a shortcut again,
                // the way clicking the staging lists does. Without this, using
                // the filter box leaves `J` and `K` typing into nothing for the
                // rest of the session.
                repo.draft.editing = false;
                Task::none()
            }

            RepoMessage::FileFilterChanged(query) => {
                repo.file_filter = query;
                // Typing is the only sign of focus that arrives here, which is
                // the same compromise the commit composer makes: the first
                // keystroke also reaches the bindings, and every one after it
                // belongs to the box. See `composer` in `widget/staging.rs`.
                repo.draft.editing = true;
                Task::none()
            }

            RepoMessage::ViewportChanged(rows) => {
                let below = below_of(&mut repo.below);
                for view in [Some(&mut repo.graph), below].into_iter().flatten() {
                    view.viewport_rows = rows;
                    view.clamp_scroll();
                }
                Task::none()
            }

            RepoMessage::CommitsLoaded(result) => match *result {
                Ok(mut page) => {
                    let is_other = page.is_other;
                    // It may have been read before a branch moved.
                    repo.refs.name(&mut page.commits);
                    let Some(old) = repo.graph.arrived(page) else {
                        return Task::none();
                    };
                    if is_other {
                        let changed = RepoMessage::RepositoryChanged(Change::Repository);
                        return Task::done(Message::Repo(index, changed));
                    }
                    if !old.is_empty() {
                        elsewhere(old);
                    }

                    // Checkpoints are rebuilt when paging *stops*, not after
                    // every page. Each page invalidates what the page before it
                    // produced — `layout_row` filters parents through the set of
                    // loaded commits, and that set grows with every append — so
                    // the intermediate builds are thrown away by the next one.
                    //
                    // Rebuilding per page also copies the whole accumulated
                    // history each time, on the UI thread before the work is
                    // handed off: fifty pages of a hundred thousand commits is
                    // 2,000 + 4,000 + … + 100,000 clones for forty-nine results
                    // nobody ever reads.
                    //
                    // Nothing is broken in between. `layout_visible` treats
                    // checkpoints as a hint and replays from `HEAD` without them,
                    // which the benchmark puts at 23.9 ms for the worst window —
                    // a frame and a half, and only while a load is still running.
                    if repo.graph.read_now().loading_more {
                        self.load_more_task(index)
                    } else {
                        let gone = self.leave_what_is_gone(index);
                        let checkpoints = self.checkpoint_task(index);
                        Task::batch([checkpoints].into_iter().chain(gone))
                    }
                }
                Err(error) => {
                    repo.graph.give_up();
                    self.app.toast(&error);
                    Task::none()
                }
            },

            RepoMessage::CheckpointsBuilt(reading, checkpoints) => {
                if repo.graph.reading == reading {
                    repo.graph.checkpoints = Some(checkpoints);
                }
                Task::none()
            }

            RepoMessage::DetailLoaded(result) => {
                match *result {
                    Ok(load) => {
                        // A stale result from a commit the user has already
                        // scrolled past must not replace what they selected
                        // since. A stash loads through this path too — it *is* a
                        // commit — so the check has to resolve its entry, or the
                        // pane it asked for sits on "Loading…" for ever.
                        let still_selected = match &repo.selection {
                            Some(Selection::Commit(id)) => *id == load.id,
                            Some(Selection::Stash(at)) => {
                                repo.stashes.get(*at).is_some_and(|e| e.id == load.id)
                            }
                            _ => false,
                        };
                        if still_selected {
                            repo.detail = DetailPane::Commit {
                                file: repo.first_file_of(&load.detail),
                                detail: Box::new(load.detail),
                                diff: Box::new(load.diff),
                            };
                        }
                    }
                    Err(error) => repo.detail = DetailPane::Failed(error),
                }
                Task::none()
            }

            RepoMessage::StatusLoaded(result) => {
                let is_old = repo.reading_status.end();
                let (mut conflict, mut is_other) = (None, false);
                match *result {
                    Ok(load) => {
                        // By path, and read before the status it is an index
                        // into is replaced: the lists move under it.
                        let was = selected_path(repo);
                        repo.move_ticks(&load.unstaged);
                        repo.take_status(load.status, !is_old);
                        repo.submodules = load.submodules;
                        is_other = *repo.areas != load.areas;
                        *repo.areas = load.areas;
                        // The same guard the commit detail uses: a status that
                        // finished after the user moved on to a commit must not
                        // replace what they are looking at now.
                        if matches!(repo.selection, Some(Selection::WorkingDirectory)) {
                            // The open file stays open, so staging one hunk
                            // does not close what the user is working through.
                            // The lines picked survive only where the diff they
                            // are indices into did.
                            let row = crate::changes::reopen(
                                &repo.status,
                                was.as_ref()
                                    .map(|(section, path)| (*section, path.as_path())),
                            );
                            let mut detail = DetailPane::WorkingDirectory {
                                staged: Box::new(load.staged),
                                unstaged: Box::new(load.unstaged),
                                selected: row,
                                lines: BTreeSet::new(),
                            };
                            repo.begin_reading(&mut detail);
                            let now = crate::diff::open(&detail);
                            let same = now.is_some() && now == crate::diff::open(&repo.detail);
                            let hunks = match now.map(|file| &file.content) {
                                Some(FileDiffContent::Text { hunks }) => hunks.len(),
                                _ => 0,
                            };
                            repo.hunk = repo.hunk.min(hunks.saturating_sub(1));
                            if let (
                                true,
                                DetailPane::WorkingDirectory { lines, .. },
                                DetailPane::WorkingDirectory { lines: picked, .. },
                            ) = (same, &mut detail, &mut repo.detail)
                            {
                                *lines = std::mem::take(picked);
                            }
                            elsewhere(std::mem::replace(&mut repo.detail, detail));
                            // The resolver of a conflict is read when its row is selected.
                            conflict = row.filter(|row| {
                                let now = selected_path(repo).map(|(_, path)| path);
                                row.section == Section::Conflicted
                                    && now != was.map(|(_, path)| path)
                            });
                        }
                    }
                    Err(error) => repo.detail = DetailPane::Failed(error),
                }
                let mut next = Vec::new();
                if let Some(row) = conflict {
                    next.push(RepoMessage::StagingRowSelected(row));
                }
                if is_old {
                    next.push(RepoMessage::RepositoryChanged(Change::Worktree));
                }
                let next = next.into_iter();
                let next = next.map(|message| Task::done(Message::Repo(index, message)));
                let mut next: Vec<_> = next.collect();
                if is_other {
                    next.push(self.read_area_again(index));
                }
                next.push(self.refresh_index(index));
                Task::batch(next)
            }

            RepoMessage::DivergenceLoaded(result) => {
                match *result {
                    Ok(divergence) => repo.divergence = divergence,
                    // A failure here costs an indicator, not a feature. Saying so
                    // in a toast would be a dialog about an arrow.
                    Err(error) => {
                        tracing::warn!(
                            summary = %error.summary,
                            "could not compute ahead/behind"
                        );
                    }
                }
                Task::none()
            }

            RepoMessage::WhitespaceToggled => self.toggle_whitespace(index),

            RepoMessage::DiffsRead(number, result) => self.diffs_read(index, number, *result),

            RepoMessage::WhitespaceRead(asked, result) => {
                self.whitespace_read(index, asked, *result)
            }

            RepoMessage::PreviewLoaded(of, result) => {
                // Another file may have been opened since.
                if let Some(preview) = &mut repo.preview
                    && preview.of == *of
                {
                    match *result {
                        Ok(content) => preview.content = content,
                        // The pane says there is nothing to show, which is so.
                        Err(error) => {
                            tracing::warn!(error = %error.summary, "no preview of the open file");
                            preview.content = None;
                        }
                    }
                }
                Task::none()
            }

            RepoMessage::OpenIn(kind, file) => {
                let folder = repo.path.clone();
                let file = file.map(|file| folder.join(file));
                let tool = self.app.tool(kind);
                tools::open(kind, tool, folder, file)
            }

            // Reread and apply in place. Reopening would push a *second* entry
            // for the same repository and reset the user's scroll and
            // selection — every write, and eventually every file save once the
            // watcher exists.
            // A file save cannot move a ref, so it must not cost a walk of the
            // whole history. `invalidate` drops the memoised topological order,
            // and rebuilding it is benchmarked at about a second against
            // 100,000 commits — which is what every editor save used to pay,
            // continuously, on a large repository.
            RepoMessage::RepositoryChanged(Change::Worktree) => {
                if !repo.reading_status.begin() {
                    return Task::none();
                }
                repo.read_status(index)
            }

            RepoMessage::RepositoryChanged(Change::Repository) => {
                repo.backend.invalidate();
                if !repo.rereading.begin() {
                    return Task::none();
                }
                let backend = Arc::clone(&repo.backend);
                // The working directory is read next then, with its diffs.
                let with_status = !matches!(repo.selection, Some(Selection::WorkingDirectory));
                blocking(move || reread(backend.as_ref(), with_status)).map(move |result| {
                    Message::Repo(index, RepoMessage::Refreshed(Box::new(result)))
                })
            }

            RepoMessage::Refreshed(result) => {
                // Shown even if it is out of date already, or a repository that never
                // rests would not be shown at all.
                let once_more = repo.rereading.end().then(|| {
                    let changed = RepoMessage::RepositoryChanged(Change::Repository);
                    Task::done(Message::Repo(index, changed))
                });
                let refreshed = match *result {
                    Ok(refreshed) => refreshed,
                    Err(error) => {
                        return once_more.unwrap_or_else(|| {
                            self.app.toast(&error);
                            Task::none()
                        });
                    }
                };

                // History is only another one once a reference is at a commit that it has
                // not. A checkout and a new branch leave it as it is.
                let targets = refreshed.refs.targets(&refreshed.head);
                let is_moved =
                    repo.refs.targets(&repo.head) != targets && !repo.graph.has_all(&targets);
                let is_renamed = repo.refs != refreshed.refs;
                let is_other = *repo.areas != refreshed.areas;
                *repo.areas = refreshed.areas;
                repo.head = refreshed.head;
                repo.refs = refreshed.refs;
                repo.state = refreshed.state;
                // The view of the working directory is about to be read again,
                // status and diffs together. Until then its open row is an index
                // into the status it came with.
                let mut left_out = None;
                if !matches!(repo.detail, DetailPane::WorkingDirectory { .. }) {
                    match refreshed.status {
                        Some(status) => repo.take_status(status, once_more.is_none()),
                        // They went on to something else meanwhile.
                        None => {
                            let changed = RepoMessage::RepositoryChanged(Change::Worktree);
                            left_out = Some(Task::done(Message::Repo(index, changed)));
                        }
                    }
                }
                repo.stashes = refreshed.stashes;
                // A remote may have been added, removed or repointed, so which
                // forge repository this is can change without the app
                // restarting.
                let origin = forge::Origin::of(&refreshed.remotes);
                let known = &repo.prs.origin;
                let is_repointed = (&origin.own, &origin.upstream) != (&known.own, &known.upstream);
                let mut is_elsewhere = false;
                if is_repointed {
                    repo.prs.origin = origin;
                    let login = self.app.forge.login();
                    is_elsewhere = repo.prs.settle(&self.app.forks, login);
                }
                repo.remotes = refreshed.remotes;
                repo.submodules = refreshed.submodules;
                repo.worktrees = refreshed.worktrees;

                // It stays as it is while no reference moved, however long it is. The number
                // tells of a clone that got more of its history.
                let is_new = is_moved
                    || repo
                        .graph
                        .needs_reading(refreshed.total, &refreshed.first_page);
                if is_new {
                    let old = repo.graph.read_again(refreshed.first_page, refreshed.total);
                    elsewhere(old);
                }
                if is_renamed {
                    repo.graph.name_after(&repo.refs);
                    if let Some(below) = &mut repo.below {
                        below.view.name_after(&repo.refs);
                    }
                }

                let gone = self.leave_what_is_gone(index);
                let repo = &self.app.repos[index];
                // What was done has an entry, and may have lost or found a commit.
                let reflog = repo.reflog.as_ref().map(|_| repo.read_reflog(index));
                let is_read = !self.app.repos[index].graph.read_now().loading_more;
                let history = match (is_new, is_read) {
                    (false, _) => Task::none(),
                    (true, true) => self.checkpoint_task(index),
                    (true, false) => self.load_more_task(index),
                };
                let mut tasks = vec![
                    history,
                    // Refs may have moved, so ahead/behind may have changed. It
                    // rides along here rather than inside `reread` so a slow
                    // count never delays the branch list and the graph.
                    self.divergence_task(index),
                ];
                tasks.extend(gone);
                // The staging view holds diffs, which the write just changed.
                // Reselecting reloads them through the one path that knows how.
                if matches!(
                    self.app.repos[index].selection,
                    Some(Selection::WorkingDirectory)
                ) {
                    tasks.push(Task::done(Message::Repo(
                        index,
                        RepoMessage::Selected(Selection::WorkingDirectory),
                    )));
                }
                tasks.extend(reflog);
                tasks.extend(once_more);
                tasks.extend(left_out);
                if is_elsewhere {
                    tasks.push(self.poll_other(index));
                }
                if is_moved || is_other {
                    tasks.push(self.read_area_again(index));
                }
                tasks.push(self.refresh_index(index));
                Task::batch(tasks)
            }

            other => unanswered(&other),
        }
    }

    /// Loads ahead/behind for every tracking branch.
    ///
    /// Its own task rather than part of `reread`, because it costs a commit walk
    /// per tracking branch and `reread` runs on every file save through the
    /// watcher. Ahead/behind only changes when a ref moves, and the sidebar can
    /// render perfectly well for the moment before it arrives.
    pub(super) fn divergence_task(&self, index: usize) -> Task<Message> {
        let Some(repo) = self.app.repos.get(index) else {
            return Task::none();
        };
        let backend = Arc::clone(&repo.backend);

        blocking(move || backend.divergence()).map(move |result| {
            Message::Repo(index, RepoMessage::DivergenceLoaded(Box::new(result)))
        })
    }

    /// Rebuilds the lane-state checkpoints for everything loaded so far.
    ///
    /// O(n) and therefore off the UI thread. Without it, laying out a screenful
    /// deep in a large history means replaying the layout from `HEAD` on every
    /// frame.
    pub(super) fn checkpoint_task(&self, index: usize) -> Task<Message> {
        let Some(repo) = self.app.repos.get(index) else {
            return Task::none();
        };

        let (commits, reading) = (repo.graph.commits.clone(), repo.graph.reading);
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    Checkpoints::build(&commits, hidegit_core::graph::CHECKPOINT_INTERVAL)
                })
                .await
                .ok()
            },
            move |built| match built {
                Some(checkpoints) => {
                    Message::Repo(index, RepoMessage::CheckpointsBuilt(reading, checkpoints))
                }
                None => Message::ToastDismissed(u64::MAX),
            },
        )
    }

    /// Goes to the newest commit if the one that is open is no more.
    ///
    /// A rewrite can delete it: a step that was dropped from a rebase, one that was squashed,
    /// anything before a hard reset. Left alone the pane would go on showing the copy that it
    /// holds, which reads as "still there".
    ///
    /// Only when all of the history was read. Before that it has probably just not been come
    /// to. One that is open in the reflog is not in the history, and is there.
    fn leave_what_is_gone(&mut self, index: usize) -> Option<Task<Message>> {
        let repo = self.app.repos.get_mut(index)?;
        let Some(Selection::Commit(id)) = repo.selection else {
            return None;
        };
        if !repo.graph.lacks(id) || repo.reflog.as_ref().is_some_and(|reflog| reflog.has(id)) {
            return None;
        }
        let newest = repo.graph.commits.first().map(|c| Selection::Commit(c.id));
        repo.selection = newest.clone();
        repo.detail = DetailPane::Empty;
        // It has to be loaded, or the pane stays empty with a selection pointing at it.
        let newest = RepoMessage::Selected(newest?);
        Some(Task::done(Message::Repo(index, newest)))
    }

    /// Requests the next page of history, if there is one.
    pub(super) fn load_more_task(&mut self, index: usize) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        let view = repo.graph.read_now();
        // One at a time, or the same page would come twice.
        if !view.loading_more || view.is_asked {
            return Task::none();
        }
        view.is_asked = true;

        let backend = Arc::clone(&repo.backend);
        let (total, reading) = (view.total, view.reading);
        let (there, last) = (view.commits.len(), view.commits.last().map(|one| one.id));

        blocking(move || page_after(backend.as_ref(), there, last, total, reading))
            .map(move |result| Message::Repo(index, RepoMessage::CommitsLoaded(Box::new(result))))
    }

    /// Reads what the open file's diff has no lines for, if that is not what is
    /// there already.
    pub(super) fn preview_task(&mut self, index: usize, again: bool) -> Option<Task<Message>> {
        let repo = self.app.repos.get_mut(index)?;
        let wanted = preview::wanted(repo);
        let known = repo.preview.as_ref().map(|preview| &preview.of);
        if known == wanted.as_ref() && !(again && wanted.is_some()) {
            return None;
        }
        if known != wanted.as_ref() {
            repo.preview = wanted.clone().map(|of| Preview { of, content: None });
        }
        let of = wanted?;
        let backend = Arc::clone(&repo.backend);
        let read = of.clone();
        Some(
            blocking(move || preview::read(backend.as_ref(), &read)).map(move |result| {
                let loaded = RepoMessage::PreviewLoaded(Box::new(of.clone()), Box::new(result));
                Message::Repo(index, loaded)
            }),
        )
    }
}

/// Opens a repository and reads enough to render its first screen.
///
/// One blocking unit of work rather than five chained messages: the screen is
/// not useful until all of it has arrived, and five round trips would show four
/// intermediate states nobody wants to see.
pub(super) fn open_repository(
    path: &std::path::Path,
    known: &[PathBuf],
    say: &dyn Fn(crate::state::OpenPhase),
) -> Result<OpenedRepository, GitError> {
    use crate::state::OpenPhase;

    say(OpenPhase::Opening);
    let backend = HybridBackend::open(path)?;

    say(OpenPhase::Refs);
    let head = backend.head()?;
    let refs = backend.refs()?;

    say(OpenPhase::Worktree);
    let state = backend.repo_state()?;
    let status = backend.status()?;
    let stashes = backend.stashes()?;
    let remotes = backend.remotes()?;
    let submodules = backend.submodules()?;
    let worktrees = backend.worktrees()?;
    // Both halves at open and never again. Installing `git-lfs` while a
    // repository is on screen is not a thing that happens, and a toast that
    // came back on every file save would be worse than what it reports.
    let needs_lfs = backend.uses_lfs()? && !hidegit_core::process::lfs_available();

    say(OpenPhase::Counting);
    let total = backend.commit_count(&RevSpec::All)?;

    say(OpenPhase::History);
    let first_page = backend.log(&RevSpec::All, LogPage::first(PAGE_SIZE))?;

    let areas = backend.areas()?;
    let path = backend.workdir().to_path_buf();
    // It opens without it too.
    let workspace = hidegit_core::workspace_of(&path, known).unwrap_or_else(|error| {
        tracing::warn!(?path, ?error, "the folders could not be looked at");
        None
    });

    Ok(OpenedRepository {
        path,
        backend: Arc::new(backend),
        head,
        refs,
        state,
        status,
        stashes,
        remotes,
        submodules,
        worktrees,
        needs_lfs,
        workspace,
        areas,
        total,
        first_page,
    })
}

/// Rereads everything a change to the repository can affect.
///
/// The counterpart to `open_repository`, and deliberately separate from it:
/// opening creates an entry, refreshing updates one.
pub(super) fn reread(backend: &dyn GitBackend, with_status: bool) -> Result<Refreshed, GitError> {
    Ok(Refreshed {
        head: backend.head()?,
        refs: backend.refs()?,
        state: backend.repo_state()?,
        status: with_status.then(|| backend.status()).transpose()?,
        // One ref and one reflog, which is cheap enough for the watcher path —
        // unlike ahead/behind, which is a walk per branch and has its own task.
        stashes: backend.stashes()?,
        // Read here rather than in its own task: it is a config read, not a walk,
        // and a remote that was just added has to appear at once.
        remotes: backend.remotes()?,
        // Free for the overwhelming majority of repositories, which have no
        // `.gitmodules` at all and stop at that one lookup. Where there are
        // submodules it costs a repository open each, which is the price of
        // knowing where the nested checkouts actually are — and a submodule
        // that moved has to stop looking current the moment it does.
        submodules: backend.submodules()?,
        // One directory listing when there are none, which is every repository
        // nobody has run `git worktree add` in. It is on this path rather than
        // its own because a worktree added from another terminal holds a branch
        // this one can no longer check out, and a stale list makes that
        // refusal look like a bug.
        worktrees: backend.worktrees()?,
        // The index and the manifests at the root: a millisecond for forty packages.
        areas: backend.areas()?,
        total: backend.commit_count(&RevSpec::All)?,
        first_page: backend.log(&RevSpec::All, LogPage::first(PAGE_SIZE))?,
    })
}

/// The page of history after the first `there` commits, the `last` of which it begins with
/// to see that it is still the same history. A commit that was made between two pages would
/// have one of the others there twice, and be missing itself.
pub(super) fn page_after(
    backend: &dyn GitBackend,
    there: usize,
    last: Option<ObjectId>,
    total: usize,
    reading: u64,
) -> Result<Page, GitError> {
    let again = usize::from(last.is_some());
    let page = LogPage {
        skip: there - again,
        limit: PAGE_SIZE + again,
    };
    let mut commits = backend.log(&RevSpec::All, page)?;
    let is_other = last.is_some() && commits.first().map(|one| one.id) != last;
    match is_other {
        true => commits.clear(),
        false => _ = commits.drain(..again),
    }
    let more = there + commits.len() < total && !commits.is_empty();
    Ok(Page {
        reading,
        commits,
        more,
        is_other,
    })
}

fn below_of(below: &mut Option<Below>) -> Option<&mut GraphView> {
    below.as_mut().map(|below| &mut below.view)
}

fn load_commit(backend: &dyn GitBackend, id: ObjectId) -> Result<CommitLoad, GitError> {
    let (detail, diff) = backend.commit_with_diff(id)?;
    Ok(CommitLoad { id, detail, diff })
}
