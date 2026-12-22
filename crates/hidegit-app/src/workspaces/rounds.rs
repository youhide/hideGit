//! Something done to all repositories of a workspace, a few at a time.
//!
//! Each ends on its own: one that fails or is left alone says so in its row, and the
//! others go on. One that is open shows it in its bar too, and nothing else can be
//! started in it meanwhile.

use std::path::{Path, PathBuf};

use futures::channel::mpsc;
use futures::stream::{self, StreamExt as _};
use hidegit_core::ask::Conversation;
use hidegit_core::gather::{self, Place};
use hidegit_core::listed::clone_listed;
use hidegit_core::ops::{CancelToken, CommitOpts, Done, ProgressSink, ProgressUpdate, ToCommit};
use hidegit_core::watch::Change;
use hidegit_core::{GitError, backend};

use super::making::{Pick, Source};
use super::{AT_ONCE, Member, Workspace, WorkspaceMessage};
use crate::Hidegit;
use crate::asking::AtTheWindow;
use crate::message::{ErrorKind, Message, RepoMessage, UiError};
use crate::state::Operation;
use crate::task::Task;

/// What can be done to several of them. To all of a workspace no commit and no push: see
/// ADR-0016. The last three are for those of a task, chosen one by one: see ADR-0018.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Fetch,
    Pull,
    /// Clone or move those here that are to be in it.
    Bring,
    /// Go to the branch of a task.
    Begin,
    Commit,
    Push,
}

/// Where a round is with one repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Waiting,
    UnderWay(Option<ProgressUpdate>),
    /// Something else was being done to it when the round began.
    Busy,
    Ended(Result<Done, UiError>),
}

impl Step {
    pub fn is_over(&self) -> bool {
        matches!(self, Self::Busy | Self::Ended(_))
    }
}

#[derive(Debug, Clone)]
pub struct Round {
    id: u64,
    pub action: Action,
    /// One for each repository, so that one of them can be stopped in its own bar.
    stops: Vec<CancelToken>,
}

impl Round {
    pub fn new(id: u64, action: Action) -> Self {
        let stops = Vec::new();
        Self { id, action, stops }
    }
}

/// What came of a round so far.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub all: usize,
    pub over: usize,
    /// Something came of it.
    pub done: usize,
    pub left: usize,
    pub failed: usize,
    /// Somebody did not want it any more.
    pub cancelled: usize,
}

impl Workspace {
    pub fn tally(&self) -> Tally {
        let mut tally = Tally::default();
        for step in self.steps() {
            tally.all += 1;
            tally.over += usize::from(step.is_over());
            match step {
                Step::Busy | Step::Ended(Ok(Done::Left(_))) => tally.left += 1,
                Step::Ended(Err(error)) => match error.kind {
                    ErrorKind::Cancelled { left_a_lock: false } => tally.cancelled += 1,
                    _ => tally.failed += 1,
                },
                Step::Ended(Ok(Done::UpToDate)) | Step::Waiting | Step::UnderWay(_) => {}
                Step::Ended(Ok(_)) => tally.done += 1,
            }
        }
        tally
    }

    pub fn is_under_way(&self) -> bool {
        self.steps().any(|step| !step.is_over())
    }

    pub(super) fn steps(&self) -> impl Iterator<Item = &Step> {
        let here = self.all().filter_map(|member| member.step.as_ref());
        here.chain(self.coming.iter().filter_map(|one| one.step.as_ref()))
    }

    pub(crate) fn stop(&self) {
        for stop in self.round.iter().flat_map(|round| &round.stops) {
            stop.cancel();
        }
    }

    /// Forgets what came of the last round.
    pub(crate) fn forget_round(&mut self) {
        self.round = None;
        self.all_mut().for_each(|member| member.step = None);
        self.coming.iter_mut().for_each(|one| one.step = None);
    }
}

impl Hidegit {
    /// Fetches or pulls all of the workspace around `root`.
    pub(super) fn begin_with_all(&mut self, root: &Path, action: Action) -> Task<Message> {
        let mut all = self.app.workspaces.iter();
        let Some(workspace) = all.find(|one| one.root.path == *root) else {
            return Task::none();
        };
        let is_worth_it = |member: &&Member| match &member.summary {
            // Its row says why, and it would again.
            Some(Err(_)) => false,
            // The one around the others often has no remote, and that is no news.
            Some(Ok(summary)) => summary.has_remote || member.path != *root,
            None => true,
        };
        let work = workspace.all().filter(is_worth_it).map(|member| {
            let work = match action {
                Action::Pull => Work::Pull,
                _ => Work::Fetch,
            };
            (member.path.clone(), work)
        });
        let work = work.collect();
        self.begin_round(root, action, work)
    }

    /// Clones or moves what is in `picks` to the workspace around `root`.
    pub(super) fn begin_bringing(&mut self, root: &Path, picks: &[Pick]) -> Task<Message> {
        let Some((id, workspace)) = self.new_round(root) else {
            return Task::none();
        };
        let (mut round, mut work) = (Round::new(id, Action::Bring), Vec::new());
        for one in &mut workspace.coming {
            if !picks.contains(&one.pick()) {
                continue;
            }
            let stop = CancelToken::new();
            one.step = Some(Step::Waiting);
            round.stops.push(stop.clone());
            let (place, source) = (one.place.clone(), one.source.clone());
            work.push((place.below(root), place, source, stop));
        }
        if work.is_empty() {
            return Task::none();
        }
        workspace.round = Some(round);
        let text = &self.app.text;
        let work = work.into_iter().map(|(path, place, source, stop)| {
            let asks_as = text.fill("operation.clone", &[("path", &place)]);
            let work = Work::Bring(root.to_path_buf(), place, source);
            one(id, work, path, asks_as, stop).boxed()
        });
        Task::stream(stream::iter(work.collect::<Vec<_>>()).flatten_unordered(AT_ONCE))
    }

    /// The number of the next round over the workspace around `root`, and nothing left of
    /// the last one. `None` while that is not over.
    fn new_round(&mut self, root: &Path) -> Option<(u64, &mut Workspace)> {
        let mut all = self.app.workspaces.iter_mut();
        let workspace = all.find(|one| one.root.path == *root)?;
        if workspace.is_under_way() {
            return None;
        }
        workspace.forget_round();
        self.next_operation_id += 1;
        Some((self.next_operation_id, workspace))
    }

    /// Does `work` in the members that it names.
    pub(super) fn begin_round(
        &mut self,
        root: &Path,
        action: Action,
        work: Vec<(PathBuf, Work)>,
    ) -> Task<Message> {
        let text = self.app.text.clone();
        let (label, asks_as) = match action {
            Action::Fetch => ("operation.fetch", "operation.fetch-from"),
            Action::Pull => ("operation.pull", "operation.pull-from"),
            Action::Begin => ("operation.begin", "operation.begin"),
            Action::Commit => ("operation.commit", "operation.commit"),
            Action::Push => ("operation.push-task", "operation.push-from"),
            Action::Bring => return Task::none(),
        };
        let mut busy: Vec<PathBuf> = Vec::new();
        for repo in &self.app.repos {
            if repo.pending.is_some() || repo.working.is_some() {
                busy.push(repo.path.clone());
            }
        }
        let Some((id, workspace)) = self.new_round(root) else {
            return Task::none();
        };
        let (mut round, mut started) = (Round::new(id, action), Vec::new());
        for (path, work) in work {
            let name = workspace.name_of(&path);
            let Some(member) = workspace.all_mut().find(|member| member.path == path) else {
                continue;
            };
            if busy.contains(&path) {
                member.step = Some(Step::Busy);
                continue;
            }
            member.step = Some(Step::Waiting);
            let stop = CancelToken::new();
            round.stops.push(stop.clone());
            let asks_as = text.fill(asks_as, &[("remote", &name)]);
            started.push((path, work, asks_as, stop));
        }
        workspace.round = Some(round);
        for repo in &mut self.app.repos {
            let ours = started.iter().find(|(path, ..)| *path == repo.path);
            if let Some((_, _, _, stop)) = ours {
                repo.pending = Some(Operation {
                    id,
                    label: text.get(label).to_owned(),
                    cancel: stop.clone(),
                    progress: None,
                });
            }
        }
        let work = started
            .into_iter()
            .map(|(path, work, asks_as, stop)| one(id, work, path, asks_as, stop).boxed());
        Task::stream(stream::iter(work.collect::<Vec<_>>()).flatten_unordered(AT_ONCE))
    }

    pub(super) fn step(&mut self, round: u64, path: &Path, step: Step) -> Task<Message> {
        let mut all = self.app.workspaces.iter_mut();
        let of_it = |one: &&mut Workspace| one.round.as_ref().is_some_and(|it| it.id == round);
        if let Some(workspace) = all.find(of_it) {
            let root = workspace.root.path.clone();
            let mut coming = workspace.coming.iter_mut();
            if let Some(one) = coming.find(|one| one.place.below(&root) == path) {
                let has_ended = step.is_over();
                one.step = Some(step);
                // Then it is found there, and is a member like any other.
                return match has_ended {
                    true => self.look_around(root),
                    false => Task::none(),
                };
            }
            if let Some(member) = workspace.all_mut().find(|member| member.path == path) {
                member.step = Some(step.clone());
            }
            self.after_round(&root);
        }

        // It can be open without being so when the round began.
        let mut open = self.app.repos.iter_mut();
        let index = open.position(|repo| repo.path == path);
        let pending = index.and_then(|index| self.app.repos[index].pending.as_mut());
        let ours = pending.filter(|pending| pending.id == round);
        match (step, ours) {
            (Step::UnderWay(progress), Some(pending)) => {
                pending.progress = progress;
                return Task::none();
            }
            (Step::Ended(_), Some(_)) => {
                if let Some(index) = index {
                    self.app.repos[index].pending = None;
                }
            }
            (Step::Ended(_), None) => {}
            _ => return Task::none(),
        }
        // Also when it failed: some of it may have been done.
        let again = index.map(|index| {
            let changed = RepoMessage::RepositoryChanged(Change::Repository);
            Task::done(Message::Repo(index, changed))
        });
        Task::batch([self.sum_up_again(path)].into_iter().chain(again))
    }
}

/// Reports to the row of the repository.
struct ToItsRow<F> {
    window: mpsc::UnboundedSender<Message>,
    report: F,
    conversation: Conversation,
}

impl<F: Fn(ProgressUpdate) -> Message + Send + Sync> ProgressSink for ToItsRow<F> {
    fn report(&self, update: ProgressUpdate) {
        let _ = self.window.unbounded_send((self.report)(update));
    }

    fn conversation(&self) -> Option<&Conversation> {
        Some(&self.conversation)
    }
}

/// What is done in one of them.
#[derive(Debug)]
pub(super) enum Work {
    Fetch,
    Pull,
    Begin {
        branch: String,
        base: Option<String>,
    },
    Commit {
        branch: String,
        what: ToCommit,
        message: String,
        opts: CommitOpts,
    },
    Push {
        branch: String,
    },
    Bring(PathBuf, Place, Source),
}

/// The round in one of them.
fn one(
    round: u64,
    work: Work,
    path: PathBuf,
    operation: String,
    stop: CancelToken,
) -> impl stream::Stream<Item = Message> + Send {
    let step =
        move |path: PathBuf, step| Message::from(WorkspaceMessage::Step { round, path, step });
    // It begins when it is first polled, which is when its turn comes.
    let start = async move {
        let (window, reports) = mpsc::unbounded();
        let at = path.clone();
        let worker = tokio::task::spawn_blocking(move || {
            let person = AtTheWindow {
                window: window.clone(),
                operation,
            };
            let row = at.clone();
            let sink = ToItsRow {
                window,
                report: move |update| step(row.clone(), Step::UnderWay(Some(update))),
                conversation: Conversation::with(person),
            };
            match work {
                Work::Fetch => hidegit_core::fetch_one(&at, &sink, &stop),
                Work::Pull => hidegit_core::pull_one(&at, &sink, &stop),
                Work::Begin { branch, base } => {
                    backend::begin_one(&at, &branch, base.as_deref(), &stop)
                }
                Work::Commit {
                    branch,
                    what,
                    message,
                    opts,
                } => backend::commit_one(&at, &branch, &what, &message, opts, &stop),
                Work::Push { branch } => backend::push_one(&at, &branch, &sink, &stop),
                Work::Bring(root, place, Source::Clone { url }) => {
                    gather::clone_member(&root, &place, &url, &sink, &stop).map(|()| Done::Arrived)
                }
                Work::Bring(root, _, Source::Listed(listed)) => {
                    clone_listed(&root, &listed, &sink, &stop).map(|()| Done::Arrived)
                }
                Work::Bring(root, place, Source::Move { from }) => {
                    if stop.is_cancelled() {
                        return Err(GitError::Cancelled { stale_lock: None });
                    }
                    gather::move_member(&root, &place, &from).map(|()| Done::Arrived)
                }
            }
        });
        let began = step(path.clone(), Step::UnderWay(None));
        let finish = async move {
            let ended = match worker.await {
                Ok(ended) => ended.map_err(UiError::from),
                Err(panicked) => Err(super::panicked(&panicked)),
            };
            step(path, Step::Ended(ended))
        };
        let began = stream::once(async { began });
        began.chain(reports).chain(stream::once(finish))
    };
    stream::once(start).flatten()
}
