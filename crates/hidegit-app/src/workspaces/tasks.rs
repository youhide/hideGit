//! One task in several repositories: those that have the same branch checked out. See
//! ADR-0018.
//!
//! What is done is done in each by itself. Nothing here says that it is one step, because
//! it cannot be.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use hidegit_core::backend::Bases;
use hidegit_core::model::{DiffTarget, FileDiff, Head, Whitespace, WorktreeStatus};
use hidegit_core::ops::{CommitOpts, Done, ToCommit};
use hidegit_core::{GitBackend as _, HybridBackend};
use hidegit_forge::PullRequest;

use super::pulls::PullsMessage;
use super::rounds::{Action, Step, Work};
use super::{Member, Workspace, WorkspaceMessage};
use crate::Hidegit;
use crate::app::blocking;
use crate::changes::ChangedFile;
use crate::message::{Message, UiError};
use crate::state::{App, Draft, Section, StagingRow};
use crate::task::Task;

/// Members with the same branch checked out.
#[derive(Debug, Clone)]
pub struct Found<'a> {
    pub branch: String,
    pub members: Vec<&'a Member>,
}

/// What somebody is doing about the task on screen.
#[derive(Debug, Clone, Default)]
pub struct Doing {
    /// The one that was chosen, where there are several.
    branch: Option<String>,
    /// Members of it that nothing is to be done in.
    left_out: BTreeSet<PathBuf>,
    pub draft: Draft,
    /// The subject and the rest of the message that was committed last.
    pub said: Option<(String, String)>,
    pub open: Option<OpenFile>,
    /// Pull requests of members that are not open, as they were when they were read.
    pub pulls: HashMap<PathBuf, PullRequest>,
}

/// A changed file of a member, on screen without opening the member.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenFile {
    pub member: PathBuf,
    pub file: PathBuf,
    pub row: StagingRow,
    /// None while it is read, and when there is nothing to show of it.
    pub diff: Option<Result<Option<FileDiff>, UiError>>,
}

/// What would be committed in one member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub path: PathBuf,
    pub name: String,
    pub what: ToCommit,
}

/// What a commit of the task comes to, for somebody to agree to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub branch: String,
    pub parts: Vec<Part>,
}

/// The dialog that begins a task.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Starting {
    pub name: String,
    pub rows: Vec<Start>,
}

/// What it says of one repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    pub path: PathBuf,
    pub name: String,
    pub is_chosen: bool,
    /// What the branch is made from.
    pub base: Option<String>,
    /// None until it was read.
    pub bases: Option<Result<Bases, UiError>>,
}

impl Starting {
    /// The branch, once it is a name that one can have.
    pub fn branch(&self) -> Option<&str> {
        let name = self.name.trim();
        hidegit_core::is_branch_name(name).then_some(name)
    }

    /// What is needed before it can begin, by the key of what says so.
    pub fn lacks(&self) -> Option<&'static str> {
        if self.name.trim().is_empty() {
            return Some("task.lacks.name");
        }
        let Some(branch) = self.branch() else {
            return Some("task.name.wrong");
        };
        let mut chosen = self.rows.iter().filter(|row| row.is_chosen).peekable();
        if chosen.peek().is_none() {
            return Some("task.lacks.repository");
        }
        let is_somewhere = chosen.all(|row| row.can_go_to(branch));
        (!is_somewhere).then_some("task.from.nothing")
    }

    pub fn is_ready(&self) -> bool {
        self.lacks().is_none()
    }
}

impl Start {
    /// Whether it has the branch already.
    pub fn has(&self, branch: &str) -> bool {
        matches!(&self.bases, Some(Ok(bases)) if bases.has(branch))
    }

    fn can_go_to(&self, branch: &str) -> bool {
        self.base.is_some() || self.has(branch)
    }
}

#[derive(Debug, Clone)]
pub enum TaskMessage {
    // ---- beginning one ----
    StartAsked,
    Named(String),
    Joined(usize, bool),
    Based(usize, String),
    BasesRead(PathBuf, Result<Bases, UiError>),
    StartAccepted,
    StartDismissed,

    // ---- the one on screen ----
    Shown(String),
    Chosen(PathBuf, bool),
    SubjectChanged(String),
    BodyChanged(String),
    SignOffToggled(bool),
    FileOpened(PathBuf, StagingRow),
    FileRead(Box<OpenFile>),
    FileClosed,
    CommitAsked,
    CommitAccepted,
    CommitDismissed,
    PushAsked,
    /// Something about a pull request in each of them.
    Pulls(PullsMessage),
}

impl From<TaskMessage> for Message {
    fn from(message: TaskMessage) -> Self {
        WorkspaceMessage::Task(message).into()
    }
}

impl App {
    /// What is changed in a member, where it is known.
    pub fn status_of<'a>(&'a self, member: &'a Member) -> Option<&'a WorktreeStatus> {
        let mut open = self.repos.iter();
        match open.find(|repo| repo.path == member.path) {
            Some(open) => Some(&open.status),
            None => member.status.as_ref(),
        }
    }

    /// What a commit of a member would take: of one that is open, what is ticked there.
    pub fn to_commit(&self, member: &Member) -> Option<ToCommit> {
        let what = ToCommit::of(self.status_of(member)?)?;
        match self.repos.iter().find(|repo| repo.path == member.path) {
            Some(open) => open.only_ticked(what),
            None => Some(what),
        }
    }

    /// The members that are on the same branch, other than the one that others are
    /// merged into. By the name of the branch.
    pub fn tasks<'a>(&self, workspace: &'a Workspace) -> Vec<Found<'a>> {
        let mut by_branch: BTreeMap<String, Vec<&Member>> = BTreeMap::new();
        for member in workspace.all() {
            let Some(Ok(summary)) = self.summary_of(member) else {
                continue;
            };
            let Head::Branch { name, .. } = summary.head else {
                continue;
            };
            if summary.trunk.as_ref() != Some(&name.short) {
                by_branch.entry(name.short).or_default().push(member);
            }
        }
        by_branch.retain(|_, members| members.len() > 1);
        let all = by_branch.into_iter();
        all.map(|(branch, members)| Found { branch, members })
            .collect()
    }

    /// The task that is on screen: the one that was chosen, or the first.
    pub fn task<'a>(&self, workspace: &'a Workspace) -> Option<Found<'a>> {
        let mut all = self.tasks(workspace);
        let chosen = workspace.doing.branch.as_ref();
        let at = all.iter().position(|one| Some(&one.branch) == chosen);
        (!all.is_empty()).then(|| all.swap_remove(at.unwrap_or(0)))
    }

    /// What a commit would take now, from the members that are chosen.
    pub fn plan(&self, workspace: &Workspace) -> Option<Plan> {
        let task = self.task(workspace)?;
        let chosen = task.members.iter();
        let chosen = chosen.filter(|member| workspace.doing.takes(&member.path));
        let parts = chosen.filter_map(|member| {
            Some(Part {
                path: member.path.clone(),
                name: workspace.name_of(&member.path),
                what: self.to_commit(member)?,
            })
        });
        let parts: Vec<_> = parts.collect();
        (!parts.is_empty()).then_some(Plan {
            branch: task.branch,
            parts,
        })
    }

    /// The pull request of a member's branch, from its own polling while it is open.
    pub fn pull_of<'a>(
        &'a self,
        workspace: &'a Workspace,
        member: &Path,
        branch: &str,
    ) -> Option<&'a PullRequest> {
        let mut open = self.repos.iter();
        let polled = open.find(|repo| repo.path == *member).and_then(|repo| {
            let from = repo.pushes_to()?;
            let mut all = repo.prs.items.iter();
            all.find(|pull| pull.is_from(&from, branch))
        });
        // Those were looked up by where the branch is.
        let looked_up = workspace.doing.pulls.get(member);
        polled.or_else(|| looked_up.filter(|pull| pull.head == branch))
    }
}

impl Doing {
    /// Whether something is to be done in it.
    pub fn takes(&self, member: &Path) -> bool {
        !self.left_out.contains(member)
    }
}

impl Hidegit {
    pub(super) fn update_task(&mut self, message: TaskMessage) -> Task<Message> {
        match message {
            TaskMessage::StartAsked => return self.ask_what_to_start(),
            TaskMessage::StartDismissed => {
                self.app.starting = None;
                return Task::none();
            }
            TaskMessage::StartAccepted => return self.start(),
            TaskMessage::Named(_)
            | TaskMessage::Joined(..)
            | TaskMessage::Based(..)
            | TaskMessage::BasesRead(..) => {
                if let Some(starting) = &mut self.app.starting {
                    starting.take(message);
                }
                return Task::none();
            }
            TaskMessage::CommitAsked => {
                let plan = self.app.around().filter(|one| {
                    // An empty subject is not a message Git will accept.
                    one.doing.draft.is_ready() && !one.is_under_way()
                });
                self.app.committing = plan.and_then(|one| self.app.plan(one));
                return Task::none();
            }
            TaskMessage::CommitDismissed => {
                self.app.committing = None;
                return Task::none();
            }
            TaskMessage::CommitAccepted => return self.commit_task(),
            TaskMessage::PushAsked => return self.push_task(),
            TaskMessage::Pulls(message) => return self.update_pulls(message),
            TaskMessage::FileOpened(member, row) => return self.open_file(member, row),
            _ => {}
        }
        let Some(workspace) = self.around_mut() else {
            return Task::none();
        };
        let doing = &mut workspace.doing;
        match message {
            TaskMessage::Shown(branch) => {
                doing.branch = Some(branch);
                doing.open = None;
            }
            TaskMessage::Chosen(member, is_chosen) => {
                match is_chosen {
                    true => doing.left_out.remove(&member),
                    false => doing.left_out.insert(member),
                };
            }
            TaskMessage::SubjectChanged(subject) => doing.draft.subject = subject,
            TaskMessage::BodyChanged(body) => doing.draft.body = body,
            TaskMessage::SignOffToggled(is_on) => doing.draft.sign_off = is_on,
            TaskMessage::FileClosed => doing.open = None,
            TaskMessage::FileRead(read) => {
                // Another may have been opened since.
                if let Some(open) = &mut doing.open
                    && (&open.member, &open.file, open.row.section)
                        == (&read.member, &read.file, read.row.section)
                {
                    open.diff = read.diff;
                }
            }
            _ => {}
        }
        Task::none()
    }

    // ---- beginning one ----

    fn ask_what_to_start(&mut self) -> Task<Message> {
        let Some(workspace) = self.app.around() else {
            return Task::none();
        };
        // The outer repository last: it is often not part of it.
        let all = workspace.members.iter().chain([&workspace.root]);
        let readable = all.filter(|one| !matches!(one.summary, Some(Err(_))));
        let rows = readable.map(|one| Start {
            path: one.path.clone(),
            name: workspace.name_of(&one.path),
            is_chosen: false,
            base: None,
            bases: None,
        });
        let rows: Vec<_> = rows.collect();
        let reads = rows.iter().map(|row| {
            let (path, at) = (row.path.clone(), row.path.clone());
            blocking(move || hidegit_core::backend::bases(&at))
                .map(move |read| TaskMessage::BasesRead(path.clone(), read).into())
        });
        let reads: Vec<_> = reads.collect();
        let name = String::new();
        self.app.starting = Some(Starting { name, rows });
        Task::batch(reads)
    }

    fn start(&mut self) -> Task<Message> {
        let ready = self.app.starting.take_if(|starting| starting.is_ready());
        let Some((starting, branch)) =
            ready.and_then(|one| Some((one.clone(), one.branch()?.to_owned())))
        else {
            return Task::none();
        };
        let chosen = starting.rows.into_iter().filter(|row| row.is_chosen);
        let work = chosen.map(|row| {
            let (branch, base) = (branch.clone(), row.base);
            (row.path, Work::Begin { branch, base })
        });
        let work = work.collect();
        if let Some(workspace) = self.around_mut() {
            workspace.doing.branch = Some(branch);
            workspace.doing.open = None;
        }
        self.do_in(Action::Begin, work)
    }

    // ---- the one on screen ----

    fn commit_task(&mut self) -> Task<Message> {
        let plan = self.app.committing.take();
        let Some((plan, workspace)) = plan.zip(self.around_mut()) else {
            return Task::none();
        };
        workspace.doing.open = None;
        let message = workspace.doing.draft.message();
        let opts = CommitOpts {
            sign_off: workspace.doing.draft.sign_off,
            ..CommitOpts::default()
        };
        let work = plan.parts.into_iter().map(|part| {
            let commit = Work::Commit {
                branch: plan.branch.clone(),
                what: part.what,
                message: message.clone(),
                opts,
            };
            (part.path, commit)
        });
        self.do_in(Action::Commit, work.collect())
    }

    fn push_task(&mut self) -> Task<Message> {
        let Some(workspace) = self.app.around() else {
            return Task::none();
        };
        let Some(task) = self.app.task(workspace) else {
            return Task::none();
        };
        let chosen = task.members.iter();
        let chosen = chosen.filter(|member| workspace.doing.takes(&member.path));
        let work = chosen.map(|member| {
            let branch = task.branch.clone();
            (member.path.clone(), Work::Push { branch })
        });
        let work = work.collect();
        self.do_in(Action::Push, work)
    }

    fn do_in(&mut self, action: Action, work: Vec<(PathBuf, Work)>) -> Task<Message> {
        let Some(root) = self.app.around().map(|one| one.root.path.clone()) else {
            return Task::none();
        };
        // What comes of it is said there.
        let go = self.go_to_overview();
        Task::batch([go, self.begin_round(&root, action, work)])
    }

    /// Reads the diff of a file without opening the repository it is in.
    fn open_file(&mut self, member: PathBuf, row: StagingRow) -> Task<Message> {
        let Some(workspace) = self.app.around() else {
            return Task::none();
        };
        let status = workspace.all().find(|one| one.path == member);
        let status = status.and_then(|one| self.app.status_of(one));
        let files = status.map(ChangedFile::all).unwrap_or_default();
        let Some(file) = files.into_iter().find(|file| file.row == row) else {
            return Task::none();
        };
        let open = OpenFile {
            member,
            file: file.path,
            row,
            diff: None,
        };
        if let Some(workspace) = self.around_mut() {
            workspace.doing.open = Some(open.clone());
        }
        let (at, path) = (open.member.clone(), open.file.clone());
        blocking(move || read_diff(&at, &path, row.section)).map(move |read| {
            let read = OpenFile {
                diff: Some(read),
                ..open.clone()
            };
            TaskMessage::FileRead(Box::new(read)).into()
        })
    }

    /// Reads the open file again, once its repository was.
    pub(super) fn read_open_file_again(&mut self, member: &Path) -> Task<Message> {
        let mut all = self.app.workspaces.iter();
        let open = all.find_map(|one| {
            one.doing
                .open
                .as_ref()
                .filter(|open| open.member == *member)
        });
        let Some(open) = open.cloned() else {
            return Task::none();
        };
        let workspace = self.app.workspace_of(member);
        let status = workspace.and_then(|one| one.all().find(|one| one.path == *member));
        let files = status.and_then(|one| self.app.status_of(one));
        let files = files.map(ChangedFile::all).unwrap_or_default();
        // It may have been staged, or committed.
        match files.into_iter().find(|file| file.path == open.file) {
            Some(file) => self.open_file(open.member, file.row),
            None => {
                for workspace in &mut self.app.workspaces {
                    workspace.doing.open.take_if(|now| *now == open);
                }
                Task::none()
            }
        }
    }

    /// Once a round over a task has ended.
    pub(super) fn after_round(&mut self, root: &Path) {
        let mut all = self.app.workspaces.iter_mut();
        let Some(workspace) = all.find(|one| one.root.path == *root) else {
            return;
        };
        let is_commit = matches!(&workspace.round, Some(round) if round.action == Action::Commit);
        if !is_commit || workspace.is_under_way() {
            return;
        }
        // The message stays for those that did not go through. They are the only ones
        // that still have something to commit.
        let is_made = |step: &Step| matches!(step, Step::Ended(Ok(Done::Committed(_))));
        if workspace.steps().all(is_made) {
            let draft = std::mem::take(&mut workspace.doing.draft);
            workspace.doing.said = Some((draft.subject, draft.body));
        }
    }
}

impl Starting {
    fn take(&mut self, message: TaskMessage) {
        match message {
            TaskMessage::Named(name) => self.name = name,
            TaskMessage::Joined(at, is_chosen) => {
                if let Some(row) = self.rows.get_mut(at) {
                    row.is_chosen = is_chosen;
                }
            }
            TaskMessage::Based(at, base) => {
                if let Some(row) = self.rows.get_mut(at) {
                    row.base = Some(base);
                }
            }
            TaskMessage::BasesRead(path, read) => {
                if let Some(row) = self.rows.iter_mut().find(|row| row.path == path) {
                    let usual = read.as_ref().ok().and_then(|bases| bases.usual.clone());
                    row.base = row.base.take().or(usual);
                    row.bases = Some(read);
                }
            }
            _ => {}
        }
    }
}

/// The part of a file's changes that a row is about.
fn read_diff(
    member: &Path,
    file: &Path,
    section: Section,
) -> Result<Option<FileDiff>, hidegit_core::GitError> {
    let repo = HybridBackend::open(member)?;
    let status = repo.status()?;
    let (target, changes) = match section {
        Section::Staged => (DiffTarget::Staged, &status.staged),
        Section::Unstaged => (DiffTarget::Unstaged, &status.unstaged),
        Section::Untracked => return repo.untracked(file),
        // It is resolved in the repository itself.
        Section::Conflicted => return Ok(None),
    };
    let Some(change) = changes.iter().find(|one| one.path == *file) else {
        return Ok(None);
    };
    let change = std::slice::from_ref(change);
    Ok(repo.diff_of(&target, change, Whitespace::Shown)?.pop())
}
