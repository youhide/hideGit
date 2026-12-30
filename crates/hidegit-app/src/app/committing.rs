//! The message, the commit, and taking it back.

use std::sync::Arc;

use hidegit_core::GitError;
use hidegit_core::model::Head;
use hidegit_core::ops::{CommitOpts, ForceMode};
use hidegit_core::watch::Change;

use super::asks::ask_about_nested;
use super::work::{blocking, started};
use super::{Hidegit, borrowed, unanswered};
use crate::message::{Message, RepoMessage};
use crate::state::{Draft, LastCommit};
use crate::task::Task;

impl Hidegit {
    pub(super) fn committing(&mut self, index: usize, message: RepoMessage) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        match message {
            RepoMessage::SubjectChanged(text) => {
                repo.draft.editing = true;
                // Newlines are how a subject stops being a subject. Pasting a
                // whole message into the field folds the rest into the body
                // rather than silently producing a one-line commit.
                match text.split_once('\n') {
                    Some((subject, rest)) => {
                        repo.draft.subject = subject.to_owned();
                        if !rest.trim().is_empty() {
                            if !repo.draft.body.is_empty() {
                                repo.draft.body.push('\n');
                            }
                            repo.draft.body.push_str(rest.trim_start_matches('\n'));
                        }
                    }
                    None => repo.draft.subject = text,
                }
                Task::none()
            }

            RepoMessage::BodyChanged(text) => {
                repo.draft.editing = true;
                repo.draft.body = text;
                Task::none()
            }

            RepoMessage::AmendToggled(on) => {
                repo.draft.amend = on;
                // Amending starts from the message being replaced, the way
                // `git commit --amend` opens an editor already holding it. Read
                // from `HEAD`: the graph is of every branch, and may begin with
                // the commit of another.
                if !on || !repo.draft.subject.trim().is_empty() {
                    return Task::none();
                }
                let backend = Arc::clone(&repo.backend);
                let read = move || match backend.head()?.target() {
                    Some(id) => backend.commit(id).map(Some),
                    None => Ok(None),
                };
                blocking(read).map(move |result| {
                    Message::Repo(index, RepoMessage::AmendedRead(Box::new(result)))
                })
            }

            RepoMessage::AmendedRead(result) => match *result {
                Ok(Some(head)) => {
                    // Something may have been typed since, or the box cleared.
                    if repo.draft.amend && repo.draft.subject.trim().is_empty() {
                        repo.draft.subject = head.summary;
                        repo.draft.body = head.body.unwrap_or_default();
                    }
                    Task::none()
                }
                Ok(None) => Task::none(),
                Err(error) => {
                    self.app.toast(&error);
                    Task::none()
                }
            },

            RepoMessage::SignOffToggled(on) => {
                repo.draft.sign_off = on;
                Task::none()
            }

            RepoMessage::EditingChanged(editing) => {
                repo.draft.editing = editing;
                Task::none()
            }

            // With a push it is two operations, not one: a commit that succeeds is kept
            // even when the push fails, which is the common case since the push is the
            // half that needs a network and a credential.
            request @ (RepoMessage::CommitRequested | RepoMessage::CommitAndPushRequested) => {
                // A repository mid-rebase does not offer to commit, and an
                // empty subject is not a message Git will accept.
                if repo.state.is_in_progress() || !repo.draft.is_ready() {
                    return Task::none();
                }
                if repo.ticks.is_busy() {
                    repo.ticks.wait_with(request);
                    return Task::none();
                }
                // Of this commit alone. One that did not start leaves nothing to push later.
                repo.draft.push_after_commit =
                    matches!(request, RepoMessage::CommitAndPushRequested);
                if !repo.commits_index() {
                    return self.commit_ticked(index, false);
                }
                repo.ticks.by_hand();

                let message = repo.draft.message();
                let opts = CommitOpts {
                    amend: repo.draft.amend,
                    sign_off: repo.draft.sign_off,
                    allow_empty: false,
                    ..CommitOpts::default()
                };
                let backend = Arc::clone(&repo.backend);

                let operation = self.app.text.get("operation.commit").to_owned();
                started(
                    operation,
                    move || backend.create_commit(&message, opts),
                    |index, result| Message::Repo(index, RepoMessage::Committed(Box::new(result))),
                    index,
                )
            }

            RepoMessage::CommitAllRequested => {
                repo.draft.push_after_commit = false;
                self.commit_ticked(index, false)
            }

            RepoMessage::CommitAllConfirmed => self.commit_ticked(index, true),

            RepoMessage::Committed(result) => {
                repo.ticks.commit_ends();
                // Begun before the commit was made, they would show its files once more.
                repo.reading_status.outdate();
                repo.rereading.outdate();
                match *result {
                    Ok(id) => {
                        let then_push = repo.draft.push_after_commit;
                        // The draft is only cleared once the commit actually
                        // landed. A failed hook must not cost the user the message
                        // they wrote.
                        let draft = std::mem::take(&mut repo.draft);
                        // Undoing an amend would have to bring the replaced commit
                        // back, and the first commit has nothing to go back to.
                        let first = matches!(repo.head, Head::Unborn { .. });
                        repo.last_commit = (!draft.amend && !then_push && !first)
                            .then_some(LastCommit { id, draft });
                        let mut tasks = vec![Task::done(Message::Repo(
                            index,
                            RepoMessage::RepositoryChanged(Change::Repository),
                        ))];
                        if then_push {
                            tasks.push(Task::done(Message::Repo(
                                index,
                                RepoMessage::PushRequested {
                                    force: ForceMode::None,
                                },
                            )));
                        }
                        Task::batch(tasks)
                    }
                    Err(error) => {
                        // The push is abandoned with it: pushing a commit that was
                        // never made is not what was asked for.
                        repo.draft.push_after_commit = false;
                        self.app.toast(&error);
                        // It may have got part of the way.
                        Task::done(Message::Repo(
                            index,
                            RepoMessage::RepositoryChanged(Change::Repository),
                        ))
                    }
                }
            }

            RepoMessage::UndoCommitRequested => {
                let Some(last) = repo.undoable() else {
                    self.app.toast(&GitError::NotUndoable.into());
                    return Task::none();
                };
                let id = last.id;
                let backend = Arc::clone(&repo.backend);
                blocking(move || backend.undo_commit(id)).map(move |result| {
                    Message::Repo(index, RepoMessage::CommitUndone(Box::new(result)))
                })
            }

            RepoMessage::CommitUndone(result) => match *result {
                Ok(()) => {
                    // A message begun since the commit is the newer one, and
                    // stays. The old one is still in the reflog.
                    if let Some(last) = repo.last_commit.take()
                        && repo.draft.subject.trim().is_empty()
                        && repo.draft.body.trim().is_empty()
                    {
                        repo.draft = Draft {
                            editing: repo.draft.editing,
                            ..last.draft
                        };
                    }
                    Task::done(Message::Repo(
                        index,
                        RepoMessage::RepositoryChanged(Change::Repository),
                    ))
                }
                Err(error) => {
                    self.app.toast(&error);
                    Task::none()
                }
            },

            other => unanswered(&other),
        }
    }

    /// Commits what is ticked, with nothing staged. Repositories among them
    /// that Git does not know yet are asked about, unless that is `confirmed`.
    fn commit_ticked(&mut self, index: usize, confirmed: bool) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        // With something staged, or a conflict to settle, the index is what is committed.
        if repo.state.is_in_progress()
            || !repo.draft.is_ready()
            || repo.ticks.is_committing()
            || repo.commits_index()
            || !repo.status.conflicted.is_empty()
        {
            return Task::none();
        }
        let (paths, parts) = repo.to_stage();
        if paths.is_empty() && parts.is_empty() {
            return Task::none();
        }
        let nested = repo.status.new_repositories(&paths);
        if !confirmed && !nested.is_empty() {
            let go = Message::Repo(index, RepoMessage::CommitAllConfirmed);
            self.app.confirming = Some(ask_about_nested(&nested, &self.app.text, go));
            return Task::none();
        }

        let message = repo.draft.message();
        let opts = CommitOpts {
            amend: false,
            sign_off: repo.draft.sign_off,
            allow_empty: false,
            ..CommitOpts::default()
        };
        let backend = Arc::clone(&repo.backend);
        repo.ticks.commit_begins();

        // One task, so nothing is committed when staging fails. And nothing was staged
        // before, so nothing is after a commit that was refused.
        let work = move || {
            let whole = borrowed(&paths);
            let made = backend
                .stage(&whole)
                .and_then(|()| parts.iter().try_for_each(|part| backend.stage_patch(part)))
                .and_then(|()| backend.create_commit(&message, opts));
            let parts = parts.iter().map(|part| part.file.as_path());
            let all: Vec<_> = whole.iter().copied().chain(parts).collect();
            if made.is_err()
                && let Err(error) = backend.unstage(&all)
            {
                tracing::warn!(%error, "what was staged for the commit stays so");
            }
            made
        };
        let operation = self.app.text.get("operation.commit").to_owned();
        started(
            operation,
            work,
            |index, result| Message::Repo(index, RepoMessage::Committed(Box::new(result))),
            index,
        )
    }
}
