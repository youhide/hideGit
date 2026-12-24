//! What talks to a remote: fetch, pull, push, submodules, and the list of remotes.

use std::sync::Arc;

use hidegit_core::GitError;
use hidegit_core::model::SubmoduleState;
use hidegit_core::ops::{
    CancelToken, FetchOpts, ForceMode, ProgressSink, PullOpts, PullOutcome, PushSpec,
    SubmoduleUpdate,
};
use hidegit_core::watch::Change;

use super::asks::{ask_how_to_pull, ask_to_overwrite};
use super::work::{streaming, write_task};
use super::{Hidegit, unanswered};
use crate::message::{ErrorKind, Message, OperationOutcome, RepoMessage};
use crate::state::{ActionSheet, Confirmation, Operation, PushTarget};
use crate::task::Task;

/// How long a repository has to be open before hideGit believes that it can be.
pub(super) const PROVEN: std::time::Duration = std::time::Duration::from_secs(3);

impl Hidegit {
    pub(super) fn remotes(&mut self, index: usize, message: RepoMessage) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        match message {
            // ---- submodules ----
            RepoMessage::SubmoduleUpdateRequested { path, init } => {
                let backend = Arc::clone(&repo.backend);
                let label = if init {
                    self.app
                        .text
                        .fill("operation.submodule.set-up", &[("path", &path.display())])
                } else {
                    self.app
                        .text
                        .fill("operation.submodule.update", &[("path", &path.display())])
                };
                let opts = SubmoduleUpdate {
                    init,
                    // Not recursive. A submodule's own submodules are its
                    // business, and pulling in a tree of them from one row is
                    // more than the row said it would do.
                    recursive: false,
                };

                // Whether it settled is decided here rather than in the message
                // handler, because only this closure knows which path was asked
                // for: `update_submodules` answers with every submodule, not
                // only the one it was pointed at.
                let wanted = path.clone();
                self.start_operation(index, label, move |progress, cancel| {
                    backend
                        .update_submodules(&[&wanted], opts, progress, cancel)
                        .map(|after| {
                            let settled = after
                                .iter()
                                .find(|s| s.path == wanted)
                                .is_some_and(|s| s.state() == SubmoduleState::Current);
                            OperationOutcome::SubmodulesUpdated {
                                path: wanted,
                                settled,
                            }
                        })
                })
            }

            // ---- remotes ----
            RepoMessage::FetchRequested => {
                let backend = Arc::clone(&repo.backend);
                // Every remote, pruning as it goes: a tracking ref for a branch
                // someone deleted is the sidebar telling a lie, and there is no
                // reason to make the user ask for the truth separately.
                let opts = FetchOpts {
                    prune: true,
                    tags: false,
                    all_remotes: true,
                };
                let asks_as = {
                    let from = repo.remote_names();
                    self.app
                        .text
                        .fill("operation.fetch-from", &[("remote", &from)])
                };
                self.start_asking_as(
                    index,
                    self.app.text.get("operation.fetch").to_owned(),
                    asks_as,
                    move |progress, cancel| {
                        backend
                            .fetch("", &opts, progress, cancel)
                            .map(OperationOutcome::Fetched)
                    },
                )
            }

            RepoMessage::PullRequested => self.pull(index, PullOpts::default()),

            RepoMessage::PullAllowed(opts) => self.pull(index, opts),

            // A plain push acts. A forced one asks first, and names the branch and
            // the remote rather than leaving them to be assumed.
            RepoMessage::PushRequested { force } => {
                let Some(target) = repo.push_target() else {
                    return Task::none();
                };
                if !target.is_doubtful {
                    return self.push_chosen(index, force, target);
                }
                let chosen =
                    |force, target| Message::Repo(index, RepoMessage::PushChosen { force, target });
                // Started from another branch, or renamed since. Only one of the two
                // is meant for the branch of everybody else.
                let own = format!("{}/{}", target.remote, target.branch);
                let other = format!("{}/{}", target.remote, target.on_remote);
                let text = &self.app.text;
                self.app.sheet = Some(
                    ActionSheet::new(text.fill(
                        "sheet.push.title",
                        &[("branch", &target.branch), ("other", &other)],
                    ))
                    // Never by force: what is there under that name is not what this
                    // branch came from.
                    .item(
                        text.fill("sheet.push.own", &[("own", &own)]),
                        chosen(ForceMode::None, target.under_its_own_name()),
                    )
                    .item(
                        text.fill("sheet.push.other", &[("other", &other)]),
                        chosen(force, target),
                    ),
                );
                Task::none()
            }

            RepoMessage::PushChosen { force, target } => self.push_chosen(index, force, target),

            RepoMessage::PushConfirmed { force, target } => {
                let backend = Arc::clone(&repo.backend);
                let spec = PushSpec {
                    refspec: target.refspec(),
                    force,
                    set_upstream: target.set_upstream,
                };
                let remote = target.remote;
                let label = self
                    .app
                    .text
                    .fill("operation.push-to", &[("remote", &remote)]);

                self.start_operation(index, label, move |progress, cancel| {
                    backend
                        .push(&remote, &spec, progress, cancel)
                        .map(OperationOutcome::Pushed)
                })
            }

            RepoMessage::OperationProgress(id, update) => {
                // Ignored unless it belongs to the operation on screen: a cancelled
                // one's last report can arrive after its replacement has started.
                if let Some(pending) = &mut repo.pending
                    && pending.id == id
                {
                    pending.progress = Some(update);
                }
                Task::none()
            }

            RepoMessage::OperationFinished(id, result) => {
                if repo.pending.as_ref().is_none_or(|p| p.id != id) {
                    // A late result from something already cancelled and replaced.
                    return Task::none();
                }
                repo.pending = None;

                match *result {
                    Ok(outcome) => {
                        // Success is otherwise silent — the refresh is the result —
                        // but a push that was partly refused must not be, because a
                        // push that appears to have worked and did not is a lie.
                        if let OperationOutcome::Pushed(push) = &outcome
                            && !push.rejected.is_empty()
                        {
                            let rejected = push.rejected.join(", ");
                            let what: [(&str, &dyn std::fmt::Display); 2] = [
                                ("updated", &push.updated.join(", ")),
                                ("refused", &rejected),
                            ];
                            let (title, body) =
                                ("toast.push-refused.title", "toast.push-refused.body");
                            self.app.complain(title, body, &what);
                        }
                        // The same principle as a partly refused push: an
                        // operation that reported success and changed nothing
                        // must not look like one that worked.
                        if let OperationOutcome::SubmodulesUpdated {
                            path,
                            settled: false,
                        } = &outcome
                        {
                            let (title, body) =
                                ("toast.submodule-stuck.title", "toast.submodule-stuck.body");
                            (self.app).complain(title, body, &[("path", &path.display())]);
                        }
                        if let OperationOutcome::Pulled(PullOutcome::StashKept(_), _) = &outcome {
                            self.app
                                .note("toast.autostash.title", "toast.autostash.body", &[]);
                        }
                        if let OperationOutcome::Pulled(PullOutcome::WouldOverwrite(files), opts) =
                            &outcome
                        {
                            let go = Message::Repo(
                                index,
                                RepoMessage::PullAllowed(PullOpts {
                                    overwrite: true,
                                    ..opts.clone()
                                }),
                            );
                            let ask = ask_to_overwrite(files, &self.app.text, go);
                            self.app.confirming = Some(ask);
                        }
                        if let OperationOutcome::Pulled(PullOutcome::Diverged, opts) = &outcome {
                            let sheet = {
                                let repo = &self.app.repos[index];
                                ask_how_to_pull(repo, index, opts, &self.app.text)
                            };
                            self.app.sheet = Some(sheet);
                        }
                        if let OperationOutcome::Pulled(PullOutcome::Conflicted(conflicts), _) =
                            &outcome
                        {
                            // Not an error, and not silent either: the repository is
                            // now in a state the user has to finish, and the banner
                            // that says so needs the refresh to appear.
                            tracing::info!(
                                paths = conflicts.len(),
                                "the pull conflicted; the repository is mid-merge"
                            );
                        }
                        Task::done(Message::Repo(
                            index,
                            RepoMessage::RepositoryChanged(Change::Repository),
                        ))
                    }
                    Err(error) => {
                        // Cancelling is what was asked for, so it is silent — unless
                        // the killed `git` left a lock behind, which the user has to
                        // know about because hideGit will not delete it.
                        if error.kind == (ErrorKind::Cancelled { left_a_lock: false }) {
                            return Task::done(Message::Repo(
                                index,
                                RepoMessage::RepositoryChanged(Change::Repository),
                            ));
                        }
                        self.app.toast(&error);
                        // Refreshed even on failure: a fetch that failed part-way
                        // may still have moved some refs.
                        Task::done(Message::Repo(
                            index,
                            RepoMessage::RepositoryChanged(Change::Repository),
                        ))
                    }
                }
            }

            RepoMessage::OperationCancelled => {
                // Only asks. The worker notices, kills the subprocess, and reports
                // back through `OperationFinished` like any other ending — so the
                // banner clears in exactly one place.
                if let Some(pending) = &repo.pending {
                    pending.cancel.cancel();
                }
                Task::none()
            }

            // ---- remotes and tags ----
            RepoMessage::RemoteAddRequested { name, url } => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.add_remote(&name, &url))
            }

            RepoMessage::RemoteUrlChangeRequested { name, url } => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.set_remote_url(&name, &url))
            }

            RepoMessage::RemoteRemoveRequested(name) => {
                self.app.confirming = Some(Confirmation {
                    title: self
                        .app
                        .text
                        .fill("dialog.remove-remote.title", &[("name", &name)]),
                    body: self
                        .app
                        .text
                        .fill("dialog.remove-remote.body", &[("name", &name)]),
                    confirm_label: self.app.text.get("dialog.remove-remote.confirm").to_owned(),
                    action: Box::new(Message::Repo(
                        index,
                        RepoMessage::RemoteRemoveConfirmed(name),
                    )),
                });
                Task::none()
            }

            RepoMessage::RemoteRemoveConfirmed(name) => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.remove_remote(&name))
            }

            RepoMessage::TagPushRequested { remote, name } => {
                let backend = Arc::clone(&repo.backend);
                // Fully qualified on both sides, so a tag and a branch of the same
                // name cannot be confused for one another on either end.
                let spec = PushSpec {
                    refspec: format!("refs/tags/{name}:refs/tags/{name}"),
                    force: ForceMode::None,
                    set_upstream: false,
                };
                let label = self
                    .app
                    .text
                    .fill("operation.push", &[("name", &name), ("remote", &remote)]);

                self.start_operation(index, label, move |progress, cancel| {
                    backend
                        .push(&remote, &spec, progress, cancel)
                        .map(OperationOutcome::Pushed)
                })
            }

            other => unanswered(&other),
        }
    }

    pub(super) fn pull(&mut self, index: usize, opts: PullOpts) -> Task<Message> {
        let Some(repo) = self.app.repos.get(index) else {
            return Task::none();
        };
        let backend = Arc::clone(&repo.backend);
        let from = repo.pulls_from();
        let text = &self.app.text;
        let asks_as = text.fill("operation.pull-from", &[("remote", &from)]);
        let label = text.get("operation.pull").to_owned();
        self.start_asking_as(index, label, asks_as, move |progress, cancel| {
            let outcome = backend.pull(&opts, progress, cancel)?;
            Ok(OperationOutcome::Pulled(outcome, opts))
        })
    }

    /// Asks before a push that replaces what is there, and starts any other.
    fn push_chosen(&mut self, index: usize, force: ForceMode, target: PushTarget) -> Task<Message> {
        let into = target.on_remote.clone();
        let what: [(&str, &dyn std::fmt::Display); 2] =
            [("branch", &into), ("remote", &target.remote.clone())];
        let push = Message::Repo(index, RepoMessage::PushConfirmed { force, target });
        if force == ForceMode::None {
            return Task::done(push);
        }

        let lease = force == ForceMode::WithLease;
        let (body, confirm) = if lease {
            (
                "dialog.force-push.with-lease",
                "dialog.force-push.confirm-with-lease",
            )
        } else {
            ("dialog.force-push.body", "dialog.force-push.confirm")
        };
        self.app.confirming = Some(Confirmation {
            title: self.app.text.fill("dialog.force-push.title", &what),
            body: self.app.text.fill(body, &what),
            confirm_label: self.app.text.get(confirm).to_owned(),
            action: Box::new(push),
        });
        Task::none()
    }

    /// Starts a network operation, if one is not already running.
    ///
    /// The one place that decides an operation is allowed and records it, so the
    /// "one at a time" rule and the banner cannot disagree. Refuses silently while
    /// something is in flight — the toolbar has already replaced its buttons with
    /// the banner, so the only way to get here is a keyboard shortcut, and a toast
    /// saying "wait" would be noise.
    fn start_operation<F>(&mut self, index: usize, label: String, work: F) -> Task<Message>
    where
        F: FnOnce(&dyn ProgressSink, &CancelToken) -> Result<OperationOutcome, GitError>
            + Send
            + 'static,
    {
        let asks_as = label.clone();
        self.start_asking_as(index, label, asks_as, work)
    }

    /// The same for one whose banner does not say which remote it is about. A question
    /// of Git's or `ssh`'s has to.
    fn start_asking_as<F>(
        &mut self,
        index: usize,
        label: String,
        asks_as: String,
        work: F,
    ) -> Task<Message>
    where
        F: FnOnce(&dyn ProgressSink, &CancelToken) -> Result<OperationOutcome, GitError>
            + Send
            + 'static,
    {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        if repo.pending.is_some() {
            return Task::none();
        }

        self.next_operation_id += 1;
        let id = self.next_operation_id;
        let cancel = CancelToken::new();

        repo.pending = Some(Operation {
            id,
            label,
            cancel: cancel.clone(),
            progress: None,
        });

        streaming(index, id, asks_as, cancel, work)
    }
}

/// The folder name a clone of `url` should land in.
///
/// The last path segment with any `.git` suffix removed, which is what `git clone`
/// itself does. Falls back to `repository` for a URL with nothing usable in it,
/// rather than cloning into a folder called `""`.
pub(crate) fn repository_name(url: &str) -> String {
    // A folder on Windows can be one too.
    let last = url
        .rsplit(['/', ':', '\\'])
        .find(|segment| !segment.is_empty())
        .unwrap_or("");
    let name = last.strip_suffix(".git").unwrap_or(last);

    if name.is_empty() {
        "repository".to_owned()
    } else {
        name.to_owned()
    }
}
