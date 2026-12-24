//! Branches, tags, worktrees and stashes.

use std::sync::Arc;

use hidegit_core::model::Head;
use hidegit_core::ops::{StartPoint, StashOp, StashOutcome, TagSpec, WorktreeSpec};

use super::work::{blocking, pick_folder, started, write_task, written};
use super::{Hidegit, unanswered};
use crate::message::{Message, RepoMessage};
use crate::state::{Confirmation, DetailPane, Selection};
use crate::task::Task;

impl Hidegit {
    pub(super) fn references(&mut self, index: usize, message: RepoMessage) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        match message {
            RepoMessage::CheckoutRequested(target) => {
                // A repository mid-rebase must not be asked to switch branches:
                // the operation owns HEAD until it is finished or aborted.
                if !repo.can_switch_branches() {
                    return Task::none();
                }
                let backend = Arc::clone(&repo.backend);
                let to = crate::working::name_of(&target);
                let label = self.app.text.fill("operation.checkout", &[("name", &to)]);
                started(label, move || backend.checkout(&target), written, index)
            }

            RepoMessage::BranchCreateRequested { name, from } => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.create_branch(&name, &from))
            }

            RepoMessage::BranchRenameRequested { from, to } => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.rename_branch(&from, &to))
            }

            // Deleting does not act. It asks, and it says what is at stake —
            // which for an unmerged branch is commits nothing else points at.
            RepoMessage::BranchDeleteRequested { name } => {
                let unmerged = repo
                    .divergence_of(&format!("refs/heads/{name}"))
                    .is_none_or(|drift| drift.ahead > 0);

                self.app.confirming = Some(Confirmation {
                    title: self
                        .app
                        .text
                        .fill("dialog.delete-branch.title", &[("name", &name)]),
                    body: if unmerged {
                        self.app
                            .text
                            .fill("dialog.delete-branch.unmerged", &[("name", &name)])
                    } else {
                        self.app
                            .text
                            .fill("dialog.delete-branch.level", &[("name", &name)])
                    },
                    confirm_label: self.app.text.get("dialog.delete-branch.confirm").to_owned(),
                    action: Box::new(Message::Repo(
                        index,
                        // Never forced from here: the safe form runs first, and
                        // Git's own refusal is what offers the choice.
                        RepoMessage::BranchDeleteConfirmed { name, force: false },
                    )),
                });
                Task::none()
            }

            RepoMessage::BranchDeleteConfirmed { name, force } => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.delete_branch(&name, force))
            }

            // ---- worktrees ----
            RepoMessage::WorktreeRemoveRequested { path } => {
                let name = path.display().to_string();
                let held = repo
                    .worktrees
                    .iter()
                    .find(|w| w.path == path)
                    .and_then(|w| match &w.head {
                        Some(Head::Branch { name, .. }) => Some(name.short.clone()),
                        _ => None,
                    });

                self.app.confirming = Some(Confirmation {
                    title: self
                        .app
                        .text
                        .fill("dialog.remove-worktree.title", &[("name", &name)]),
                    // Says what comes back as well as what goes: the branch is
                    // the thing the user is likely to want, and "it stays" is
                    // the reassurance that makes this safe to accept.
                    body: match held {
                        Some(branch) => self.app.text.fill(
                            "dialog.remove-worktree.branch-stays",
                            &[("branch", &branch)],
                        ),
                        None => self.app.text.get("dialog.remove-worktree.body").to_owned(),
                    },
                    confirm_label: self
                        .app
                        .text
                        .get("dialog.remove-worktree.confirm")
                        .to_owned(),
                    action: Box::new(Message::Repo(
                        index,
                        // Never forced from here: the safe form runs first, and
                        // Git's own refusal is what reaches the user.
                        RepoMessage::WorktreeRemoveConfirmed { path, force: false },
                    )),
                });
                Task::none()
            }

            RepoMessage::WorktreeRemoveConfirmed { path, force } => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.remove_worktree(&path, force))
            }

            // The platform's own picker rather than a second text field, for the
            // reason cloning uses one: pointing at a directory beats typing a
            // path, and the picker is the part of this the OS does better.
            RepoMessage::WorktreeDestinationRequested(branch) => {
                pick_folder(self.app.text.get("picker.worktree").to_owned()).map(move |picked| {
                    Message::Repo(
                        index,
                        RepoMessage::WorktreeDestinationPicked(branch.clone(), picked),
                    )
                })
            }

            RepoMessage::WorktreeDestinationPicked(branch, Some(parent)) => {
                // Into a folder named after the branch, inside the one that was
                // picked — checking out straight into a directory chosen for
                // other reasons is how a home folder acquires a `.git`. The
                // last segment, because `feat/graph` is not a directory name.
                let leaf = branch.rsplit('/').next().unwrap_or(&branch);
                let into = parent.join(leaf);
                let spec = WorktreeSpec {
                    // The branch already exists — that is where this was
                    // offered from — so nothing is being created here.
                    new_branch: None,
                    start: StartPoint::Ref(branch),
                };

                let backend = Arc::clone(&repo.backend);
                let label = self.app.text.get("operation.worktree").to_owned();
                let work = move || backend.add_worktree(&into, &spec);
                started(label, work, written, index)
            }

            // A cancelled picker is not an event worth reporting.
            RepoMessage::WorktreeDestinationPicked(_, None) => Task::none(),

            RepoMessage::WorktreePruneRequested => {
                let backend = Arc::clone(&repo.backend);
                // No confirmation. Pruning removes registrations whose directory
                // is already gone — there is nothing left to lose — and a
                // locked one is left alone whatever this asks for.
                write_task(index, move || backend.prune_worktrees())
            }

            // ---- the stash ----
            RepoMessage::StashRequested(op) => {
                let backend = Arc::clone(&repo.backend);
                let asked = op.clone();
                blocking(move || backend.stash(&op)).map(move |result| {
                    let done = RepoMessage::StashFinished(asked.clone(), Box::new(result));
                    Message::Repo(index, done)
                })
            }

            RepoMessage::StashFinished(op, result) => {
                // The refresh says that it worked, and shows the conflicts. That a
                // pop kept the stash because of them is seen nowhere.
                if let (StashOp::Pop(_), Ok(StashOutcome::Conflicted(_))) = (&op, &*result) {
                    self.app
                        .note("toast.pop-kept.title", "toast.pop-kept.body", &[]);
                }
                Task::done(Message::Repo(
                    index,
                    RepoMessage::WriteFinished(Box::new(result.map(|_| ()))),
                ))
            }

            RepoMessage::StashDropRequested(at) => {
                let Some(entry) = repo.stashes.get(at) else {
                    return Task::none();
                };
                let (id, describe) = (entry.id, entry.message.clone());

                self.app.confirming = Some(Confirmation {
                    title: self.app.text.get("dialog.drop-stash.title").to_owned(),
                    body: self
                        .app
                        .text
                        .fill("dialog.drop-stash.body", &[("message", &describe)]),
                    confirm_label: self.app.text.get("dialog.drop-stash.confirm").to_owned(),
                    action: Box::new(Message::Repo(index, RepoMessage::StashDropConfirmed(id))),
                });
                Task::none()
            }

            RepoMessage::StashDropConfirmed(id) => {
                // The selection is cleared first: dropping shifts every later
                // entry down by one, so `Stash(at)` would then be showing a
                // different stash's diff under the same heading.
                let dropped = repo.stashes.iter().position(|entry| entry.id == id);
                if let (Some(Selection::Stash(open)), Some(dropped)) = (&repo.selection, dropped)
                    && *open >= dropped
                {
                    repo.selection = None;
                    repo.detail = DetailPane::Empty;
                }
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.stash(&StashOp::Drop(id)).map(|_| ()))
            }

            RepoMessage::TagCreateRequested { name, at, message } => {
                let backend = Arc::clone(&repo.backend);
                let spec = TagSpec { name, at, message };
                let operation = self.app.text.fill("operation.tag", &[("name", &spec.name)]);
                started(
                    operation,
                    move || backend.create_tag(&spec),
                    |index, result| {
                        Message::Repo(index, RepoMessage::WriteFinished(Box::new(result)))
                    },
                    index,
                )
            }

            RepoMessage::TagDeleteRequested(name) => {
                self.app.confirming = Some(Confirmation {
                    title: self
                        .app
                        .text
                        .fill("dialog.delete-tag.title", &[("name", &name)]),
                    body: self
                        .app
                        .text
                        .fill("dialog.delete-tag.body", &[("name", &name)]),
                    confirm_label: self.app.text.get("dialog.delete-tag.confirm").to_owned(),
                    action: Box::new(Message::Repo(index, RepoMessage::TagDeleteConfirmed(name))),
                });
                Task::none()
            }

            RepoMessage::TagDeleteConfirmed(name) => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.delete_tag(&name))
            }

            other => unanswered(&other),
        }
    }
}
