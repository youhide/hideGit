//! Merge, rebase and its plan, cherry-pick, revert and reset.

use std::sync::Arc;

use hidegit_core::ops::{Incoming, MergeOpts, MergeOutcome, RebasePlan, ResetMode, StartPoint};
use hidegit_core::reword;
use hidegit_core::watch::Change;

use super::asks::{ask_about_merge, commit_sheet, with_overwritten};
use super::work::{blocking, started, written};
use super::{Hidegit, looked, unanswered};
use crate::message::{Message, RepoMessage};
use crate::state::{ActionSheet, Confirmation, RebaseEditor};
use crate::task::Task;

impl Hidegit {
    pub(super) fn rewriting(&mut self, index: usize, message: RepoMessage) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        match message {
            // ---- history operations ----
            RepoMessage::CommitActionsRequested(id) => {
                // Every one of these moves or rewrites history, and none of them
                // is legal while an operation already owns HEAD.
                let why = "commit.blocked.in-progress";
                let why = repo.state.is_in_progress().then(|| self.app.text.get(why));
                self.app.sheet = Some(commit_sheet(index, id, &self.app.text).off(why));
                Task::none()
            }

            RepoMessage::BranchDropped { source, target } => {
                // Before the rest: a rebase has no branch checked out either, and that
                // is not what somebody has to do something about.
                if repo.state.is_in_progress() {
                    self.app
                        .note("toast.drop-busy.title", "commit.blocked.in-progress", &[]);
                    return Task::none();
                }

                // Both operations act on the branch that is checked out, so a
                // drop between two branches you are not on has no meaning
                // without a checkout first — and doing that silently is exactly
                // the unintended thing the gesture has to avoid.
                let head = match &repo.head {
                    hidegit_core::model::Head::Branch { name, .. } => name.short.clone(),
                    _ => {
                        self.app
                            .note("toast.detached.title", "toast.detached.body", &[]);
                        return Task::none();
                    }
                };

                let other = if target == head {
                    source.clone()
                } else if source == head {
                    target.clone()
                } else {
                    self.app.note(
                        "toast.neither-branch.title",
                        "toast.neither-branch.body",
                        &[("source", &source), ("target", &target)],
                    );
                    return Task::none();
                };

                // Both operations act on the branch that is checked out, so the
                // *direction* of the drag does not change what is on offer —
                // only which two branches were named. The title shows the drag
                // as it happened; every entry names both branches in full,
                // because a gesture is exactly the thing whose direction people
                // misread.
                self.app.sheet = Some(
                    ActionSheet::new(self.app.text.fill(
                        "sheet.branches.title",
                        &[("source", &source), ("target", &target)],
                    ))
                    .item(
                        self.app.text.fill(
                            "sheet.branches.merge",
                            &[("other", &other), ("head", &head)],
                        ),
                        Message::Repo(index, RepoMessage::MergeRequested(other.clone())),
                    )
                    .item(
                        self.app.text.fill(
                            "sheet.branches.rebase",
                            &[("head", &head), ("other", &other)],
                        ),
                        Message::Repo(
                            index,
                            RepoMessage::RebaseRequested {
                                onto: other.clone(),
                                autosquash: false,
                            },
                        ),
                    )
                    .item(
                        self.app.text.fill(
                            "sheet.branches.rebase-interactively",
                            &[("head", &head), ("other", &other)],
                        ),
                        Message::Repo(index, RepoMessage::RebasePlanRequested(other)),
                    ),
                );
                Task::none()
            }

            RepoMessage::MergeRequested(from) => {
                let backend = Arc::clone(&repo.backend);
                let operation = self.app.text.fill("operation.merge", &[("branch", &from)]);
                started(
                    operation,
                    move || backend.merge(&from, &MergeOpts::default()),
                    |index, result| {
                        Message::Repo(index, RepoMessage::MergeFinished(Box::new(result)))
                    },
                    index,
                )
            }

            RepoMessage::MergeFinished(result) => match *result {
                Ok(outcome) => {
                    if let MergeOutcome::StashKept(_) = outcome {
                        self.app
                            .note("toast.autostash.title", "toast.autostash.body", &[]);
                    }
                    // A conflict is reported by the refreshed state — the banner
                    // and the conflicted list — rather than by a toast, because
                    // the next thing to do is on screen, not in a message.
                    Task::done(Message::Repo(
                        index,
                        RepoMessage::RepositoryChanged(Change::Repository),
                    ))
                }
                Err(error) => {
                    self.app.toast(&error);
                    // It may have got part of the way.
                    Task::done(Message::Repo(
                        index,
                        RepoMessage::RepositoryChanged(Change::Repository),
                    ))
                }
            },

            RepoMessage::RebaseRequested { onto, autosquash } => {
                let by = Incoming::Rebase {
                    onto: onto.clone(),
                    ordinary: !autosquash,
                };
                let files = looked(Arc::clone(&repo.backend), by);
                let backend = Arc::clone(&repo.backend);
                let to = onto.clone();
                let found = async move {
                    let merges = tokio::task::spawn_blocking(move || backend.flattens(&to));
                    // Not known is not said. A branch that is not there is refused
                    // by the rebase, in Git's words.
                    let merges = merges.await.ok().and_then(Result::ok).unwrap_or_default();
                    (files.await, merges)
                };
                Task::perform(found, move |(files, merges)| {
                    let found = RepoMessage::RebaseFound {
                        onto,
                        autosquash,
                        files,
                        merges,
                    };
                    Message::Repo(index, found)
                })
            }

            RepoMessage::RebaseFound {
                onto,
                autosquash,
                files,
                merges,
            } => {
                let mut rewritten = self.app.text.fill("dialog.rebase.body", &[("onto", &onto)]);
                if merges > 0 {
                    let say = &self.app.text;
                    let flat = say.plural(merges, "plan.merges.one", "plan.merges.other");
                    let flat = flat.replace("{count}", &merges.to_string());
                    rewritten = format!("{rewritten} {flat}");
                }
                self.app.confirming = Some(Confirmation {
                    title: if autosquash {
                        self.app
                            .text
                            .fill("dialog.rebase.title-autosquash", &[("onto", &onto)])
                    } else {
                        self.app
                            .text
                            .fill("dialog.rebase.title", &[("onto", &onto)])
                    },
                    // The extra sentence, not a different one: squashing is a
                    // rebase plus a reordering, and the warning about rewritten
                    // ids applies just as much.
                    body: with_overwritten(
                        if autosquash {
                            self.app.text.fill(
                                "dialog.rebase.body-autosquash",
                                &[("rewritten", &rewritten)],
                            )
                        } else {
                            rewritten
                        },
                        &files,
                        &self.app.text,
                    ),
                    confirm_label: self.app.text.get("dialog.rebase.confirm").to_owned(),
                    action: Box::new(Message::Repo(
                        index,
                        RepoMessage::RebaseConfirmed { onto, autosquash },
                    )),
                });
                Task::none()
            }

            RepoMessage::RebaseConfirmed { onto, autosquash } => {
                let backend = Arc::clone(&repo.backend);
                // Never `Steps` from here: that plan comes from the editor,
                // which starts its rebase itself.
                let plan = if autosquash {
                    RebasePlan::Autosquash
                } else {
                    RebasePlan::Ordinary
                };
                let operation = self.app.text.fill("operation.rebase", &[("onto", &onto)]);
                started(
                    operation,
                    move || backend.rebase(&onto, &plan),
                    |index, result| {
                        Message::Repo(index, RepoMessage::SequenceFinished(Box::new(result)))
                    },
                    index,
                )
            }

            RepoMessage::RebasePlanRequested(onto) => {
                let backend = Arc::clone(&repo.backend);
                let named = onto.clone();
                blocking(move || backend.rebase_preview(&onto).map(|c| (named, c))).map(
                    move |result| {
                        Message::Repo(index, RepoMessage::RebasePlanLoaded(Box::new(result)))
                    },
                )
            }

            RepoMessage::RebasePlanLoaded(result) => {
                match *result {
                    Ok((onto, preview)) => repo.plan = Some(RebaseEditor::new(onto, preview)),
                    Err(error) => {
                        repo.plan = None;
                        self.app.toast(&error);
                    }
                }
                Task::none()
            }

            RepoMessage::PlanRowSelected(at) => {
                if let Some(plan) = &mut repo.plan {
                    plan.select(at);
                }
                Task::none()
            }

            RepoMessage::PlanActionChosen(at, action) => {
                if let Some(plan) = &mut repo.plan {
                    plan.set_action(at, action);
                    // Choosing an action also moves the selection there, so the
                    // move buttons act on the row just touched rather than on
                    // whatever was selected before.
                    plan.select(at);
                }
                Task::none()
            }

            RepoMessage::PlanMessageChanged(at, message) => {
                if let Some(plan) = &mut repo.plan {
                    plan.set_message(at, message);
                }
                Task::none()
            }

            RepoMessage::PlanRowDragStarted(at) => {
                if let Some(plan) = &mut repo.plan {
                    // Armed, not moved. A press that never leaves its row is a
                    // click, and it has already selected the row it landed on.
                    plan.dragging = Some(at);
                }
                Task::none()
            }

            RepoMessage::PlanRowDraggedOver(at) => {
                if let Some(plan) = &mut repo.plan
                    && let Some(from) = plan.dragging
                {
                    // Reordered as the pointer crosses each row rather than on
                    // release: the list under the cursor is the preview, and a
                    // drag that only rearranged at the end would give no sign
                    // of where the row is about to land. The drag follows the
                    // step, so the next row it crosses moves it again.
                    plan.move_step(from, at);
                    plan.dragging = Some(at);
                }
                Task::none()
            }

            RepoMessage::PlanRowDropped => {
                if let Some(plan) = &mut repo.plan {
                    plan.dragging = None;
                }
                Task::none()
            }

            RepoMessage::PlanRowMoved(delta) => {
                if let Some(plan) = &mut repo.plan {
                    plan.move_selected(delta);
                }
                Task::none()
            }

            RepoMessage::PlanDismissed => {
                // Nothing has run, so closing costs nothing and needs no
                // confirmation. That is the point of planning before acting.
                repo.plan = None;
                Task::none()
            }

            RepoMessage::PlanStarted => {
                let Some(editor) = &repo.plan else {
                    return Task::none();
                };
                if editor.blocked().is_some() {
                    return Task::none();
                }

                let onto = editor.onto.clone();
                let plan = editor.plan();
                let messages = editor.messages();
                repo.plan = None;
                // Kept for when it is continued after a conflict.
                repo.rewords.clone_from(&messages);
                let backend = Arc::clone(&repo.backend);
                let operation = self.app.text.fill("operation.rebase", &[("onto", &onto)]);
                started(
                    operation,
                    move || reword::rebase(&*backend, &onto, &plan, &messages),
                    |index, result| {
                        Message::Repo(index, RepoMessage::SequenceFinished(Box::new(result)))
                    },
                    index,
                )
            }

            RepoMessage::CherryPickRequested(id) if repo.graph.is_merge(id) => {
                let go = RepoMessage::MergePickConfirmed(id);
                let ask = ask_about_merge(repo, id, true, &self.app.text, index, go);
                self.app.confirming = Some(ask);
                Task::none()
            }

            RepoMessage::RevertRequested(id) if repo.graph.is_merge(id) => {
                let go = RepoMessage::MergeRevertConfirmed(id);
                let ask = ask_about_merge(repo, id, false, &self.app.text, index, go);
                self.app.confirming = Some(ask);
                Task::none()
            }

            RepoMessage::CherryPickRequested(id) | RepoMessage::MergePickConfirmed(id) => {
                let backend = Arc::clone(&repo.backend);
                let operation = self
                    .app
                    .text
                    .fill("operation.cherry-pick", &[("commit", &id.short(7))]);
                started(
                    operation,
                    move || backend.cherry_pick(&[id]),
                    |index, result| {
                        Message::Repo(index, RepoMessage::SequenceFinished(Box::new(result)))
                    },
                    index,
                )
            }

            RepoMessage::RevertRequested(id) | RepoMessage::MergeRevertConfirmed(id) => {
                let backend = Arc::clone(&repo.backend);
                let operation = self
                    .app
                    .text
                    .fill("operation.revert", &[("commit", &id.short(7))]);
                started(
                    operation,
                    move || backend.revert(&[id]),
                    |index, result| {
                        Message::Repo(index, RepoMessage::SequenceFinished(Box::new(result)))
                    },
                    index,
                )
            }

            RepoMessage::ResetRequested { to, mode } => {
                // Only a hard reset destroys anything. Confirming the other two
                // would teach people to click through the warning that matters.
                if !mode.is_destructive() {
                    return Task::done(Message::Repo(
                        index,
                        RepoMessage::ResetConfirmed { to, mode },
                    ));
                }

                let backend = Arc::clone(&repo.backend);
                Task::perform(looked(backend, Incoming::HardReset(to)), move |files| {
                    Message::Repo(index, RepoMessage::HardResetFound { to, files })
                })
            }

            RepoMessage::HardResetFound { to, files } => {
                // Untracked files are left alone, but for those that are named.
                let status = &repo.status;
                let changes = status.staged.len() + status.unstaged.len() + status.conflicted.len();
                self.app.confirming = Some(Confirmation {
                    title: self
                        .app
                        .text
                        .fill("dialog.hard-reset.title", &[("commit", &to.short(7))]),
                    body: with_overwritten(
                        if changes == 0 {
                            self.app.text.get("dialog.hard-reset.clean").to_owned()
                        } else {
                            // Naming the count is the difference between a warning
                            // and a warning someone reads.
                            self.app.text.fill(
                                if changes == 1 {
                                    "dialog.hard-reset.one"
                                } else {
                                    "dialog.hard-reset.many"
                                },
                                &[("count", &changes)],
                            )
                        },
                        &files,
                        &self.app.text,
                    ),
                    confirm_label: self.app.text.get("dialog.hard-reset.confirm").to_owned(),
                    action: Box::new(Message::Repo(
                        index,
                        RepoMessage::ResetConfirmed {
                            to,
                            mode: ResetMode::Hard,
                        },
                    )),
                });
                Task::none()
            }

            RepoMessage::ResetConfirmed { to, mode } => {
                let backend = Arc::clone(&repo.backend);
                let commit = to.short(7);
                let label = self
                    .app
                    .text
                    .fill("operation.reset", &[("commit", &commit)]);
                let work = move || backend.reset(&StartPoint::Commit(to), mode);
                started(label, work, written, index)
            }

            other => unanswered(&other),
        }
    }
}
