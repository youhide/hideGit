//! Repositories that belong together because one is around the others. See ADR-0016.
//!
//! Found when a repository opens, and summed up again when the window gets the focus
//! and after something was done to one. A member that is open is known better than its
//! summary, so what is shown of it comes from there.

use std::path::{Path, PathBuf};

use futures::stream::{self, StreamExt as _};
use hidegit_core::GitError;
use hidegit_core::model::{Head, MemberSummary, RepoState};

use crate::Hidegit;
use crate::message::{Message, UiError};
use crate::state::{App, OpenRepo};
use crate::task::Task;

/// How many repositories are read at a time.
const AT_ONCE: usize = 4;

#[derive(Debug, Clone)]
pub enum WorkspaceMessage {
    /// What the repository at `path` is part of.
    Found {
        path: PathBuf,
        workspace: Result<Option<hidegit_core::Workspace>, UiError>,
    },
    SummedUp {
        path: PathBuf,
        summary: Result<MemberSummary, UiError>,
    },
    /// All of the workspace around `root` was read.
    Read { root: PathBuf },
}

impl From<WorkspaceMessage> for Message {
    fn from(message: WorkspaceMessage) -> Self {
        Self::Workspace(Box::new(message))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    /// The repository around the others.
    pub root: Member,
    /// By path.
    pub members: Vec<Member>,
    /// It is being read, and one more round would say the same.
    reading: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub path: PathBuf,
    /// `None` until it was read.
    pub summary: Option<Result<MemberSummary, UiError>>,
}

impl Member {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            summary: None,
        }
    }
}

impl Workspace {
    pub fn new(root: PathBuf, members: Vec<PathBuf>) -> Self {
        Self {
            root: Member::new(root),
            members: members.into_iter().map(Member::new).collect(),
            reading: false,
        }
    }

    pub fn name(&self) -> String {
        folder_name(&self.root.path)
    }

    /// What a member is called in it: `api`, or `site/docs`. The one around them has
    /// the name of its folder.
    pub fn name_of(&self, member: &Path) -> String {
        match member.strip_prefix(&self.root.path) {
            Ok(inside) if !inside.as_os_str().is_empty() => {
                let parts = inside.components().map(|part| part.as_os_str());
                let parts: Vec<_> = parts.map(|part| part.to_string_lossy()).collect();
                parts.join("/")
            }
            _ => folder_name(member),
        }
    }

    /// The one around the others, and then them.
    pub fn all(&self) -> impl Iterator<Item = &Member> {
        std::iter::once(&self.root).chain(&self.members)
    }

    fn has(&self, path: &Path) -> bool {
        self.all().any(|member| member.path == path)
    }
}

/// What a repository is called before it has been read.
pub fn folder_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// What an open repository would be summed up as, but for when it was fetched.
fn sum_of(repo: &OpenRepo) -> MemberSummary {
    let branch = match &repo.head {
        Head::Branch { name, .. } => Some(name.full.as_str()),
        Head::Unborn { .. } | Head::Detached { .. } => None,
    };
    let mut locals = repo.refs.locals.iter();
    let upstream = locals
        .find(|local| Some(local.name.full.as_str()) == branch)
        .and_then(|local| local.upstream.as_deref())
        .map(|full| full.trim_start_matches("refs/remotes/").to_owned());
    MemberSummary {
        head: repo.head.clone(),
        state: repo.state,
        changes: repo.status.change_count(),
        has_remote: !repo.remotes.is_empty(),
        upstream,
        divergence: branch.and_then(|branch| repo.divergence_of(branch)),
        fetched: None,
    }
}

impl App {
    /// The workspace that the repository at `path` is part of.
    pub fn workspace_of(&self, path: &Path) -> Option<&Workspace> {
        self.workspaces.iter().find(|one| one.has(path))
    }

    /// The one around which the repository on screen is, if it is around any.
    pub fn overview(&self) -> Option<&Workspace> {
        let path = &self.active_repo()?.path;
        let mut all = self.workspaces.iter();
        all.find(|workspace| workspace.root.path == *path)
    }

    /// What there is to say of a member now. `None` before it was read.
    pub fn summary_of(&self, member: &Member) -> Option<Result<MemberSummary, UiError>> {
        let read = member.summary.clone();
        let mut open = self.repos.iter();
        let Some(open) = open.find(|repo| repo.path == member.path) else {
            return read;
        };
        let fetched = read.and_then(Result::ok).and_then(|read| read.fetched);
        Some(Ok(MemberSummary {
            fetched,
            ..sum_of(open)
        }))
    }
}

/// What a workspace comes to, for a line above its members.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    /// Repositories with something that is not committed.
    pub changed: usize,
    /// With commits that the remote does not have, or a branch it does not know.
    pub to_push: usize,
    pub to_pull: usize,
    pub unread: usize,
}

impl Totals {
    pub fn of(app: &App, workspace: &Workspace) -> Self {
        let mut totals = Self::default();
        for member in &workspace.members {
            let Some(Ok(summary)) = app.summary_of(member) else {
                totals.unread += 1;
                continue;
            };
            let (push, pull) = match Drift::of(&summary) {
                Some(Drift::Unpublished) => (true, false),
                Some(Drift::Apart { ahead, behind }) => (ahead > 0, behind > 0),
                _ => (false, false),
            };
            totals.changed += usize::from(summary.changes > 0);
            totals.to_push += usize::from(push);
            totals.to_pull += usize::from(pull);
        }
        totals
    }
}

/// Reads off the pool for blocking work.
async fn read<T: Send + 'static>(
    what: impl FnOnce() -> Result<T, GitError> + Send + 'static,
) -> Result<T, UiError> {
    match tokio::task::spawn_blocking(what).await {
        Ok(read) => read.map_err(UiError::from),
        Err(panicked) => Err(UiError::new(
            "a background Git operation panicked",
            panicked.to_string(),
        )),
    }
}

impl Hidegit {
    /// Looks what the repository at `path` is part of.
    pub(crate) fn look_around(&self, path: PathBuf) -> Task<Message> {
        let mut known = self.app.recents.clone();
        known.extend(self.app.repos.iter().map(|repo| repo.path.clone()));
        let look = async move {
            let at = path.clone();
            let workspace = read(move || hidegit_core::workspace_of(&at, &known)).await;
            WorkspaceMessage::Found { path, workspace }
        };
        Task::perform(look, Message::from)
    }

    /// Looks again at every workspace that something is open of.
    pub(crate) fn look_around_again(&self) -> Task<Message> {
        let roots = self.app.workspaces.iter().map(|one| one.root.path.clone());
        Task::batch(roots.map(|root| self.look_around(root)).collect::<Vec<_>>())
    }

    /// Reads one again, after something was done to it.
    pub(crate) fn sum_up_again(&self, path: &Path) -> Task<Message> {
        if self.app.workspace_of(path).is_none() {
            return Task::none();
        }
        let path = path.to_path_buf();
        Task::perform(sum_up(path), Message::from)
    }

    /// Forgets the workspaces nothing is open of.
    pub(crate) fn leave_workspaces(&mut self) {
        let repos = &self.app.repos;
        let is_open = |one: &Workspace| repos.iter().any(|repo| one.has(&repo.path));
        self.app.workspaces.retain(is_open);
    }

    pub(crate) fn update_workspace(&mut self, message: WorkspaceMessage) -> Task<Message> {
        match message {
            WorkspaceMessage::Found { path, workspace } => {
                let found = match workspace {
                    Ok(found) => found,
                    Err(error) => {
                        tracing::warn!(?path, ?error, "the folders could not be looked at");
                        return Task::none();
                    }
                };
                let Some(found) = found else {
                    // Its members are gone, if it had any.
                    self.app.workspaces.retain(|one| one.root.path != path);
                    return Task::none();
                };
                self.join(found)
            }
            WorkspaceMessage::SummedUp { path, summary } => {
                for workspace in &mut self.app.workspaces {
                    let members = workspace.members.iter_mut();
                    let mut all = std::iter::once(&mut workspace.root).chain(members);
                    if let Some(member) = all.find(|member| member.path == path) {
                        member.summary = Some(summary.clone());
                    }
                }
                Task::none()
            }
            WorkspaceMessage::Read { root } => {
                let mut all = self.app.workspaces.iter_mut();
                if let Some(read) = all.find(|one| one.root.path == root) {
                    read.reading = false;
                }
                Task::none()
            }
        }
    }

    /// Takes in what was found, keeps what was read before, and reads it again.
    fn join(&mut self, found: hidegit_core::Workspace) -> Task<Message> {
        let mut now = Workspace::new(found.root, found.members);
        let mut known = self.app.workspaces.iter();
        let before = known.position(|one| one.root.path == now.root.path);
        let before = before.map(|at| self.app.workspaces.remove(at));
        let was_reading = before.as_ref().is_some_and(|before| before.reading);
        if let Some(before) = before {
            let mut read = std::iter::once(before.root).chain(before.members);
            let mut all: Vec<_> = std::iter::once(&mut now.root)
                .chain(&mut now.members)
                .collect();
            for old in &mut read {
                if let Some(member) = all.iter_mut().find(|member| member.path == old.path) {
                    member.summary = old.summary;
                }
            }
        }
        // One that is new has not been read by the round that is under way.
        let paths: Vec<_> = now
            .all()
            .filter(|member| !was_reading || member.summary.is_none())
            .map(|member| member.path.clone())
            .collect();
        now.reading = !paths.is_empty();
        let root = now.root.path.clone();
        self.app.workspaces.push(now);

        let summaries = stream::iter(paths).map(sum_up).buffer_unordered(AT_ONCE);
        let done = stream::once(async { WorkspaceMessage::Read { root } });
        Task::stream(summaries.chain(done).map(Message::from))
    }
}

async fn sum_up(path: PathBuf) -> WorkspaceMessage {
    let at = path.clone();
    let summary = read(move || hidegit_core::summary(&at)).await;
    WorkspaceMessage::SummedUp { path, summary }
}

/// What a row says of where a repository is with its upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drift {
    /// There is nowhere to push to.
    NoRemote,
    /// The branch follows nothing.
    Unpublished,
    /// What it followed is not there any more.
    Gone,
    Level,
    Apart {
        ahead: usize,
        behind: usize,
    },
}

impl Drift {
    /// `None` when no branch is checked out, or it has no commit.
    pub fn of(summary: &MemberSummary) -> Option<Self> {
        let Head::Branch { .. } = summary.head else {
            return None;
        };
        if !summary.has_remote {
            return Some(Self::NoRemote);
        }
        Some(match (&summary.upstream, summary.divergence) {
            (None, _) => Self::Unpublished,
            (Some(_), None) => Self::Gone,
            (Some(_), Some(apart)) if apart.is_in_sync() => Self::Level,
            (Some(_), Some(apart)) => Self::Apart {
                ahead: apart.ahead,
                behind: apart.behind,
            },
        })
    }
}

/// Whether the branch is what a row should name, or the operation that owns it.
pub fn is_at_rest(summary: &MemberSummary) -> bool {
    summary.state == RepoState::Clean
}

#[cfg(test)]
mod tests;
