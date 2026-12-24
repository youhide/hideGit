//! What a repository is doing on this machine for somebody who has just asked for it:
//! from the press until the window shows what came of it.
//!
//! One place knows all of it, so that nothing begins, takes a while and says nothing.
//! A request can be several tasks: what it would write over is looked up, it is done,
//! and the repository is read again. To whoever waits they are one.

use std::path::Path;
use std::time::{Duration, Instant};

use hidegit_core::ops::{CheckoutTarget, SequenceControl, StashOp};

use crate::i18n::Catalogue;
use crate::message::{RepoMessage, UiError};
use crate::state::OpenRepo;
use crate::task::Task;
use crate::{Hidegit, Message};

/// How long something takes before the window says that it is under way.
pub(crate) const NOTICED: Duration = Duration::from_millis(300);

/// Where the window says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Going to another branch: where the branch is.
    Switch,
    /// Making a commit: on the button too.
    Commit,
    /// Anything else that writes.
    Write,
    /// Nothing is written, and what was asked for is not there yet.
    Read,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Work {
    pub what: String,
    /// What is gone to, for [`Kind::Switch`].
    pub to: Option<String>,
    pub kind: Kind,
    serial: u64,
    since: Instant,
    is_noticed: bool,
    stage: Stage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    UnderWay,
    /// Done, and not on screen yet. What was being read already when it ended is from
    /// before it.
    Written {
        is_stale: bool,
    },
}

impl Work {
    fn new(kind: Kind, what: String) -> Self {
        Self {
            what,
            to: None,
            kind,
            serial: 0,
            since: Instant::now(),
            is_noticed: false,
            stage: Stage::UnderWay,
        }
    }

    /// Something of that kind that has been under way for long enough to be seen.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn noticed(kind: Kind, what: impl Into<String>) -> Self {
        Self {
            is_noticed: true,
            ..Self::new(kind, what.into())
        }
    }

    /// Going to `name` for long enough to be seen.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn switching(name: &str, text: &Catalogue) -> Self {
        Self {
            is_noticed: true,
            ..Self::to(name.to_owned(), text)
        }
    }

    fn to(name: String, text: &Catalogue) -> Self {
        let what = text.fill("operation.checkout", &[("name", &name)]);
        Self {
            to: Some(name),
            ..Self::new(Kind::Switch, what)
        }
    }
}

impl OpenRepo {
    /// What is being done here, once it has taken long enough to say so.
    pub fn working(&self) -> Option<&Work> {
        self.work.as_ref().filter(|work| work.is_noticed)
    }

    /// Whether something is written, or has been and is not on screen yet. Until then
    /// nothing else begins.
    pub fn is_busy(&self) -> bool {
        self.work
            .as_ref()
            .is_some_and(|work| work.kind != Kind::Read)
    }

    /// Whether anything is being written on this machine now.
    pub fn is_writing(&self) -> bool {
        self.work
            .as_ref()
            .is_some_and(|work| work.kind != Kind::Read && work.stage == Stage::UnderWay)
    }

    /// Whether `kind` is under way, noticed or not.
    pub fn is_at(&self, kind: Kind) -> bool {
        self.work.as_ref().is_some_and(|work| work.kind == kind)
    }
}

/// What the branch will be called there, or the commit.
pub(crate) fn name_of(target: &CheckoutTarget) -> String {
    match target {
        CheckoutTarget::Branch(name) | CheckoutTarget::NewBranch { name, .. } => name.clone(),
        CheckoutTarget::TrackRemote { local, .. } => local.clone(),
        CheckoutTarget::Commit(id) => id.short(7),
    }
}

/// What `message` asks for, if that is something to wait for.
fn begins(message: &RepoMessage, repo: &OpenRepo, text: &Catalogue) -> Option<Work> {
    use RepoMessage as M;
    let say = |key| text.get(key).to_owned();
    let named = |key, name: &dyn std::fmt::Display| text.fill(key, &[("name", name)]);
    let file = |path: &Path| {
        let name = path.file_name().unwrap_or(path.as_os_str());
        name.to_string_lossy().into_owned()
    };
    let write = |what| Some(Work::new(Kind::Write, what));
    let read = |what| Some(Work::new(Kind::Read, what));
    let onto = |onto: &String| text.fill("operation.rebase", &[("onto", onto)]);
    match message {
        M::Allowed(message) => begins(message, repo, text),
        M::CheckoutRequested(target) => Some(Work::to(name_of(target), text)),
        M::CommitRequested
        | M::CommitAndPushRequested
        | M::CommitAllRequested
        | M::CommitAllConfirmed => Some(Work::new(Kind::Commit, say("operation.commit"))),
        M::UndoCommitRequested => write(say("operation.undo-commit")),
        M::BranchCreateRequested { name, .. } => write(named("operation.branch", name)),
        M::BranchRenameRequested { from, .. } => write(named("operation.rename-branch", from)),
        M::BranchDeleteConfirmed { name, .. } => write(named("operation.delete-branch", name)),
        M::WorktreeRemoveConfirmed { path, .. } => {
            write(named("operation.remove-worktree", &file(path)))
        }
        M::WorktreePruneRequested => write(say("operation.prune-worktrees")),
        M::DiscardConfirmed(_) | M::DiscardAllConfirmed(_) | M::PatchDiscardConfirmed(_) => {
            write(say("operation.discard"))
        }
        M::StashRequested(StashOp::Push { .. }) => write(say("operation.stash")),
        M::StashRequested(StashOp::Drop(_)) | M::StashDropConfirmed(_) => {
            write(say("operation.stash-drop"))
        }
        M::StashRequested(StashOp::Apply(_) | StashOp::Pop(_)) => {
            write(say("operation.stash-apply"))
        }
        M::MergeRequested(branch) => write(text.fill("operation.merge", &[("branch", branch)])),
        M::CherryPickRequested(id) | M::MergePickConfirmed(id) => {
            write(text.fill("operation.cherry-pick", &[("commit", &id.short(7))]))
        }
        M::RevertRequested(id) | M::MergeRevertConfirmed(id) => {
            write(text.fill("operation.revert", &[("commit", &id.short(7))]))
        }
        M::ResetConfirmed { to, .. } => {
            write(text.fill("operation.reset", &[("commit", &to.short(7))]))
        }
        M::RebaseConfirmed { onto: to, .. } => write(onto(to)),
        M::PlanStarted => write(onto(&repo.plan.as_ref()?.onto)),
        M::SequenceControlRequested(SequenceControl::Abort) => None,
        M::SequenceControlRequested(_) => {
            let verb = crate::app::operation_verb(repo.state);
            write(text.fill("operation.continue", &[("operation", &verb)]))
        }
        M::SequenceAbortConfirmed => {
            let verb = crate::app::operation_verb(repo.state);
            write(text.fill("operation.abort", &[("operation", &verb)]))
        }
        M::RemoteAddRequested { .. }
        | M::RemoteUrlChangeRequested { .. }
        | M::RemoteRemoveConfirmed(_) => write(say("operation.remotes")),
        M::TagCreateRequested { name, .. } => write(named("operation.tag", name)),
        M::TagDeleteConfirmed(name) => write(named("operation.delete-tag", name)),
        M::ConflictTaken(_) | M::ConflictTakenAsIs | M::ConflictMarkedResolved => {
            write(say("operation.resolve"))
        }
        // What is only read, before there is anything to show.
        M::BlameRequested { path, .. } => read(named("operation.blame", &file(path))),
        M::RebasePlanRequested(_) => read(say("operation.plan")),
        M::RebaseRequested { .. } | M::ResetRequested { .. } => read(say("operation.look")),
        _ => None,
    }
}

/// How `message` ends what is under way.
enum End {
    /// What was written is still to be read.
    Written,
    /// There is nothing more to wait for.
    Over,
}

fn ends(message: &RepoMessage, work: Kind) -> Option<End> {
    use RepoMessage as M;
    fn of<T>(result: &Result<T, UiError>) -> Option<End> {
        Some(result.as_ref().map_or(End::Over, |_| End::Written))
    }
    if work == Kind::Read {
        let is_there = matches!(
            message,
            M::BlameLoaded(_)
                | M::RebasePlanLoaded(_)
                | M::RebaseFound { .. }
                | M::HardResetFound { .. }
        );
        return is_there.then_some(End::Over);
    }
    match message {
        // Somebody is asked, or it goes on.
        M::OverwritesFound(found, _) => {
            let asks = found.as_ref().as_ref().is_ok_and(|files| !files.is_empty());
            asks.then_some(End::Over)
        }
        M::WriteFinished(result) | M::CommitUndone(result) => of(result),
        M::Committed(result) => of(result),
        M::StashFinished(_, result) => of(result),
        M::MergeFinished(result) => of(result),
        M::SequenceFinished(result) => of(result),
        M::ConflictSaved(result) => of(result),
        _ => None,
    }
}

impl Hidegit {
    /// Says what `message` begins and ends, around what it does.
    pub(crate) fn update_repo(&mut self, index: usize, message: RepoMessage) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        let begins = begins(&message, repo, &self.app.text);
        let ends = repo.work.as_ref().and_then(|w| ends(&message, w.kind));
        let is_read_again = matches!(message, RepoMessage::Refreshed(_));
        let noticed = match message {
            RepoMessage::WorkNoticed(serial) => {
                if let Some(work) = repo.work.as_mut().filter(|work| work.serial == serial) {
                    work.is_noticed = true;
                }
                return Task::none();
            }
            // A fetch, a pull or a push has said what it does all along. It goes on
            // saying that until its commits are there.
            RepoMessage::OperationFinished(id, ref result) if result.is_ok() => {
                let pending = repo.pending.as_ref().filter(|pending| pending.id == id);
                pending.map(|pending| pending.label.clone())
            }
            _ => None,
        };

        if let (Some(work), Some(end)) = (&mut repo.work, ends) {
            match end {
                End::Written => {
                    let is_stale = repo.rereading.is_under_way();
                    work.stage = Stage::Written { is_stale };
                }
                End::Over => repo.work = None,
            }
        }
        if is_read_again && let Some(work) = &mut repo.work {
            match &mut work.stage {
                Stage::Written { is_stale: false } => repo.work = None,
                Stage::Written { is_stale } => *is_stale = false,
                Stage::UnderWay => {}
            }
        }

        let task = self.do_in_repo(index, message);
        let Some(repo) = self.app.repos.get_mut(index) else {
            return task;
        };
        if let Some(what) = noticed {
            let mut work = Work::new(Kind::Write, what);
            work.is_noticed = true;
            let is_stale = repo.rereading.is_under_way();
            work.stage = Stage::Written { is_stale };
            repo.work.get_or_insert(work);
            return task;
        }
        // Refused, or something is to be answered first.
        let Some(begun) = begins.filter(|_| task.does_something()) else {
            return task;
        };
        // The next step of the same thing goes on where the last one was.
        let goes_on = repo.work.as_ref().is_some_and(|work| {
            (work.stage == Stage::UnderWay && work.kind != Kind::Read) || begun.kind == Kind::Read
        });
        if goes_on {
            return task;
        }
        self.next_operation_id += 1;
        let serial = self.next_operation_id;
        repo.work = Some(Work { serial, ..begun });
        let notice = Task::perform(async { tokio::time::sleep(NOTICED).await }, move |()| {
            Message::Repo(index, RepoMessage::WorkNoticed(serial))
        });
        Task::batch([task, notice])
    }
}

#[cfg(test)]
mod tests;
