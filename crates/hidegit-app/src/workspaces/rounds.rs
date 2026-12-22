//! Something done to all repositories of a workspace, a few at a time.
//!
//! Each ends on its own: one that fails or is left alone says so in its row, and the
//! others go on. One that is open shows it in its bar too, and nothing else can be
//! started in it meanwhile.

use std::path::{Path, PathBuf};

use futures::channel::mpsc;
use futures::stream::{self, StreamExt as _};
use hidegit_core::ask::Conversation;
use hidegit_core::ops::{CancelToken, Done, ProgressSink, ProgressUpdate};
use hidegit_core::watch::Change;

use super::{AT_ONCE, Workspace, WorkspaceMessage};
use crate::Hidegit;
use crate::asking::AtTheWindow;
use crate::message::{Message, RepoMessage, UiError};
use crate::state::Operation;
use crate::task::Task;

/// What can be done to all of them. No push: see ADR-0016.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Fetch,
    Pull,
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
    /// Fetched or pulled.
    pub done: usize,
    pub left: usize,
    pub failed: usize,
}

impl Workspace {
    pub fn tally(&self) -> Tally {
        let mut tally = Tally::default();
        for step in self.all().filter_map(|member| member.step.as_ref()) {
            tally.all += 1;
            tally.over += usize::from(step.is_over());
            match step {
                Step::Ended(Ok(Done::Fetched | Done::Pulled(_))) => tally.done += 1,
                Step::Busy | Step::Ended(Ok(Done::Left(_))) => tally.left += 1,
                Step::Ended(Err(_)) => tally.failed += 1,
                _ => {}
            }
        }
        tally
    }

    pub fn is_under_way(&self) -> bool {
        let mut steps = self.all().filter_map(|member| member.step.as_ref());
        steps.any(|step| !step.is_over())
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
    }
}

impl Hidegit {
    pub(super) fn begin_round(&mut self, action: Action) -> Task<Message> {
        let Some(root) = self.app.around().map(|one| one.root.path.clone()) else {
            return Task::none();
        };
        self.next_operation_id += 1;
        let id = self.next_operation_id;
        let text = &self.app.text;
        let (label, asks_as) = match action {
            Action::Fetch => (text.get("operation.fetch"), "operation.fetch-from"),
            Action::Pull => (text.get("operation.pull"), "operation.pull-from"),
        };
        let label = label.to_owned();

        let mut all = self.app.workspaces.iter_mut();
        let Some(workspace) = all.find(|one| one.root.path == root) else {
            return Task::none();
        };
        if workspace.is_under_way() {
            return Task::none();
        }
        workspace.forget_round();
        let (mut round, mut work) = (Round::new(id, action), Vec::new());
        let names = workspace.all().map(|one| workspace.name_of(&one.path));
        let names: Vec<_> = names.collect();
        for (member, name) in workspace.all_mut().zip(names) {
            match &member.summary {
                // Its row says why, and it would again.
                Some(Err(_)) => continue,
                // The one around the others often has no remote, and that is no news.
                Some(Ok(summary)) if !summary.has_remote && member.path == root => continue,
                _ => {}
            }
            let mut open = self.app.repos.iter_mut();
            let open = open.find(|repo| repo.path == member.path);
            if open.as_ref().is_some_and(|repo| repo.pending.is_some()) {
                member.step = Some(Step::Busy);
                continue;
            }
            let stop = CancelToken::new();
            if let Some(repo) = open {
                repo.pending = Some(Operation {
                    id,
                    label: label.clone(),
                    cancel: stop.clone(),
                    progress: None,
                });
            }
            member.step = Some(Step::Waiting);
            round.stops.push(stop.clone());
            let asks_as = text.fill(asks_as, &[("remote", &name)]);
            work.push(one(id, action, member.path.clone(), asks_as, stop).boxed());
        }
        workspace.round = Some(round);
        Task::stream(stream::iter(work).flatten_unordered(AT_ONCE))
    }

    pub(super) fn step(&mut self, round: u64, path: &Path, step: Step) -> Task<Message> {
        let mut all = self.app.workspaces.iter_mut();
        let of_it = |one: &&mut Workspace| one.round.as_ref().is_some_and(|it| it.id == round);
        if let Some(workspace) = all.find(of_it)
            && let Some(member) = workspace.all_mut().find(|member| member.path == path)
        {
            member.step = Some(step.clone());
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

/// The round in one of them.
fn one(
    round: u64,
    action: Action,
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
            match action {
                Action::Fetch => hidegit_core::fetch_one(&at, &sink, &stop),
                Action::Pull => hidegit_core::pull_one(&at, &sink, &stop),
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
