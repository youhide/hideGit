//! Repositories that belong together because one is around the others. See ADR-0016.
//!
//! Found when a repository opens, and summed up again when the window gets the focus
//! and after something was done to one. A member that is open is known better than its
//! summary, so what is shown of it comes from there.

use std::path::{Path, PathBuf};

use futures::stream::{self, StreamExt as _};
use hidegit_core::GitError;
use hidegit_core::listed::List;
use hidegit_core::model::{Head, MemberSummary, RepoState, WorktreeStatus};

use crate::Hidegit;
use crate::message::{Message, RepoMessage, UiError};
use crate::state::{App, OpenRepo, Selection};
use crate::task::Task;

pub mod making;
pub mod pulls;
pub mod rounds;
pub mod tasks;

use hidegit_core::ops::Done;
use making::{Coming, MakingMessage};
use rounds::{Action, Round, Step};
use tasks::{Doing, TaskMessage};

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
        /// With the files that it counts.
        summary: Result<(MemberSummary, WorktreeStatus), UiError>,
    },
    /// All of the workspace around `root` was read.
    Read {
        root: PathBuf,
    },
    /// The workspaces that the known repositories are in, whether anything of them is
    /// open or not. They are read when somebody is looking at the list of them.
    Remembered {
        found: Vec<hidegit_core::Workspace>,
        is_shown: bool,
    },
    /// The list of repositories is on screen.
    ListShown,
    /// Take the workspace around this repository off the list.
    Forgotten(PathBuf),
    /// Go to the overview of the workspace that the repository on screen is in.
    Overview,
    /// Only those that need this are shown. Asked for again, all are.
    Filtered(Option<Need>),
    /// Do it to all of the workspace that the repository on screen is in.
    Begun(Action),
    /// How far a round is with one of them.
    Step {
        round: u64,
        path: PathBuf,
        step: Step,
    },
    Stopped,
    /// What came of the last round was read.
    Dismissed,
    /// Something about making one, or adding to it.
    Making(MakingMessage),
    /// Something about a task in several of them.
    Task(TaskMessage),
}

impl From<WorkspaceMessage> for Message {
    fn from(message: WorkspaceMessage) -> Self {
        Self::Workspace(Box::new(message))
    }
}

#[derive(Debug, Clone)]
pub struct Workspace {
    /// The repository around the others.
    pub root: Member,
    /// By path.
    pub members: Vec<Member>,
    /// Those that are to be in it, and are not there yet.
    pub coming: Vec<Coming>,
    /// What it says of its repositories itself: see ADR-0017.
    pub list: List,
    /// It is being read, and one more round would say the same.
    reading: bool,
    /// It was just made, and nothing of it is open yet.
    is_opening: bool,
    /// The only ones that the overview shows.
    filter: Option<Need>,
    /// The last thing done to all of them, until it is dismissed.
    pub round: Option<Round>,
    /// The task of several of its members that is on screen.
    pub doing: Doing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub path: PathBuf,
    /// `None` until it was read.
    pub summary: Option<Result<MemberSummary, UiError>>,
    /// The files that it counts.
    pub status: Option<WorktreeStatus>,
    /// Where the last round is with it.
    pub step: Option<Step>,
}

impl Member {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            summary: None,
            status: None,
            step: None,
        }
    }
}

impl Workspace {
    pub fn new(root: PathBuf, members: Vec<PathBuf>) -> Self {
        Self {
            root: Member::new(root),
            members: members.into_iter().map(Member::new).collect(),
            coming: Vec::new(),
            list: List::default(),
            reading: false,
            is_opening: false,
            filter: None,
            round: None,
            doing: Doing::default(),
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

    fn all_mut(&mut self) -> impl Iterator<Item = &mut Member> {
        std::iter::once(&mut self.root).chain(&mut self.members)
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
pub fn sum_of(repo: &OpenRepo) -> MemberSummary {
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
        trunk: None,
    }
}

impl App {
    /// The workspace that the repository at `path` is part of.
    pub fn workspace_of(&self, path: &Path) -> Option<&Workspace> {
        self.workspaces.iter().find(|one| one.has(path))
    }

    /// Whether any of it is open. One that is not is in the list all the same.
    pub fn is_open(&self, workspace: &Workspace) -> bool {
        workspace.is_opening || self.repos.iter().any(|repo| workspace.has(&repo.path))
    }

    /// The one around which the repository on screen is, if it is around any.
    pub fn overview(&self) -> Option<&Workspace> {
        let path = &self.active_repo()?.path;
        let mut all = self.workspaces.iter();
        all.find(|workspace| workspace.root.path == *path)
    }

    /// The one that the repository on screen is in, or around.
    pub fn around(&self) -> Option<&Workspace> {
        self.workspace_of(&self.active_repo()?.path)
    }

    /// The one whose overview is on screen.
    pub fn overview_shown(&self) -> Option<&Workspace> {
        let selection = self.active_repo()?.selection.as_ref();
        self.overview()
            .filter(|_| selection == Some(&Selection::Overview))
    }

    /// What the overview is narrowed to. Nothing once none of them needs it.
    pub fn need(&self, workspace: &Workspace) -> Option<Need> {
        let totals = Totals::of(self, workspace);
        workspace.filter.filter(|need| totals.count(*need) > 0)
    }

    /// Whether the overview has a row for it.
    pub fn is_listed(&self, workspace: &Workspace, member: &Member) -> bool {
        let Some(need) = self.need(workspace) else {
            // The one around the others is in the bar, and has a row only for what
            // came of a round.
            return member.path != workspace.root.path || member.step.is_some();
        };
        let summary = self.summary_of(member).and_then(Result::ok);
        member.path != workspace.root.path && summary.is_some_and(|summary| need.is_of(&summary))
    }

    /// What there is to say of a member now. `None` before it was read.
    pub fn summary_of(&self, member: &Member) -> Option<Result<MemberSummary, UiError>> {
        let read = member.summary.clone();
        let mut open = self.repos.iter();
        let Some(open) = open.find(|repo| repo.path == member.path) else {
            return read;
        };
        // What an open one does not keep.
        let read = read.and_then(Result::ok);
        let (fetched, trunk) = read.map_or((None, None), |read| (read.fetched, read.trunk));
        Some(Ok(MemberSummary {
            fetched,
            trunk,
            ..sum_of(open)
        }))
    }
}

/// What there can be to do in a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Something is not committed.
    Commit,
    /// It has commits that the remote does not have, or a branch it does not know.
    Push,
    Pull,
}

impl Need {
    pub const ALL: [Self; 3] = [Self::Commit, Self::Push, Self::Pull];

    pub fn is_of(self, summary: &MemberSummary) -> bool {
        let drift = Drift::of(summary);
        match self {
            Self::Commit => summary.changes > 0,
            Self::Push => match drift {
                Some(Drift::Apart { ahead, .. }) => ahead > 0,
                drift => drift == Some(Drift::Unpublished),
            },
            Self::Pull => matches!(drift, Some(Drift::Apart { behind, .. }) if behind > 0),
        }
    }
}

/// What a workspace comes to, for a line above its members.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub to_commit: usize,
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
            let counts = |need: Need| usize::from(need.is_of(&summary));
            totals.to_commit += counts(Need::Commit);
            totals.to_push += counts(Need::Push);
            totals.to_pull += counts(Need::Pull);
        }
        totals
    }

    pub fn count(&self, need: Need) -> usize {
        match need {
            Need::Commit => self.to_commit,
            Need::Push => self.to_push,
            Need::Pull => self.to_pull,
        }
    }
}

fn has_arrived(step: Option<&Step>) -> bool {
    matches!(step, Some(Step::Ended(Ok(Done::Arrived))))
}

/// Reads off the pool for blocking work.
async fn read<T: Send + 'static>(
    what: impl FnOnce() -> Result<T, GitError> + Send + 'static,
) -> Result<T, UiError> {
    match tokio::task::spawn_blocking(what).await {
        Ok(read) => read.map_err(UiError::from),
        Err(panicked) => Err(self::panicked(&panicked)),
    }
}

fn panicked(error: &tokio::task::JoinError) -> UiError {
    UiError::new("a background Git operation panicked", error.to_string())
}

impl Hidegit {
    /// The repositories that one can be found to be in: see ADR-0016.
    pub(crate) fn known_repositories(&self) -> Vec<PathBuf> {
        let open = self.app.repos.iter().map(|repo| &repo.path);
        self.app.recents.iter().chain(open).cloned().collect()
    }

    /// Looks what the repository at `path` is part of.
    fn look_around(&self, path: PathBuf) -> Task<Message> {
        let known = self.known_repositories();
        let look = async move {
            let at = path.clone();
            let workspace = read(move || hidegit_core::workspace_of(&at, &known)).await;
            WorkspaceMessage::Found { path, workspace }
        };
        Task::perform(look, Message::from)
    }

    /// Looks which workspaces the known repositories are in, for the list to have them
    /// without anything of them being open.
    pub(crate) fn look_back(&self, is_shown: bool) -> Task<Message> {
        let known = self.known_repositories();
        if known.is_empty() {
            return Task::none();
        }
        let look = async move {
            let found = tokio::task::spawn_blocking(move || workspaces_of(&known)).await;
            let found = found.unwrap_or_else(|error| {
                tracing::warn!(%error, "the known repositories could not be looked at");
                Vec::new()
            });
            WorkspaceMessage::Remembered { found, is_shown }
        };
        Task::perform(look, Message::from)
    }

    /// Takes in the workspaces of [`Self::look_back`]. What is open of them is looked at
    /// more often than this.
    fn remembered(&mut self, found: Vec<hidegit_core::Workspace>, is_shown: bool) -> Task<Message> {
        let mut to_read = Vec::new();
        let mut roots = Vec::new();
        for found in found {
            let mut all = self.app.workspaces.iter();
            let known = all.find(|one| one.root.path == found.root);
            // It may have been taken off the list while the folders were looked at.
            let is_wanted = found.members.iter().chain([&found.root]);
            let is_wanted = is_wanted
                .into_iter()
                .any(|path| self.app.recents.contains(path));
            if !is_wanted || known.is_some_and(|one| self.app.is_open(one)) {
                continue;
            }
            let (root, paths) = self.take_in(found);
            let mut all = self.app.workspaces.iter_mut();
            if let Some(taken) = all.find(|one| one.root.path == root)
                && !is_shown
            {
                taken.reading = false;
                continue;
            }
            to_read.extend(paths);
            roots.push(root);
        }
        read_all(to_read, roots)
    }

    /// Takes a workspace off the list that nothing is open of.
    fn forget_workspace(&mut self, root: &Path) {
        let mut all = self.app.workspaces.iter();
        let Some(workspace) = all.find(|one| one.root.path == root) else {
            return;
        };
        if self.app.is_open(workspace) {
            return;
        }
        self.app.recents.retain(|path| !workspace.has(path));
        self.leave_workspaces();
    }

    /// Looks again at every workspace that something is open of.
    pub(crate) fn look_around_again(&self) -> Task<Message> {
        let open = self.app.workspaces.iter();
        let open = open.filter(|one| self.app.is_open(one));
        let roots = open.map(|one| one.root.path.clone());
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

    /// Forgets the workspaces that nothing is open of, and nothing known is in. What
    /// goes on in one that is not open any more ends.
    pub(crate) fn leave_workspaces(&mut self) {
        let App {
            repos,
            recents,
            workspaces,
            ..
        } = &mut self.app;
        workspaces.retain(|one| {
            let is_open = one.is_opening || repos.iter().any(|repo| one.has(&repo.path));
            if !is_open {
                one.stop();
            }
            is_open || recents.iter().any(|path| one.has(path))
        });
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
                self.found_around(&path, found)
            }
            WorkspaceMessage::SummedUp { path, summary } => {
                for workspace in &mut self.app.workspaces {
                    if let Some(member) = workspace.all_mut().find(|member| member.path == path) {
                        let (summary, status) = match summary.clone() {
                            Ok((summary, status)) => (Ok(summary), Some(status)),
                            Err(error) => (Err(error), None),
                        };
                        (member.summary, member.status) = (Some(summary), status);
                    }
                }
                self.read_open_file_again(&path)
            }
            WorkspaceMessage::Read { root } => {
                let mut all = self.app.workspaces.iter_mut();
                if let Some(read) = all.find(|one| one.root.path == root) {
                    read.reading = false;
                }
                Task::none()
            }
            WorkspaceMessage::Remembered { found, is_shown } => self.remembered(found, is_shown),
            WorkspaceMessage::ListShown => self.look_back(true),
            WorkspaceMessage::Forgotten(root) => {
                self.forget_workspace(&root);
                Task::none()
            }
            WorkspaceMessage::Overview => self.go_to_overview(),
            WorkspaceMessage::Filtered(need) => {
                if let Some(workspace) = self.around_mut() {
                    workspace.filter = need.filter(|_| workspace.filter != need);
                }
                Task::none()
            }
            WorkspaceMessage::Begun(action) => {
                let Some(root) = self.app.around().map(|one| one.root.path.clone()) else {
                    return Task::none();
                };
                // What comes of it is said there.
                let go = self.go_to_overview();
                Task::batch([go, self.begin_with_all(&root, action)])
            }
            WorkspaceMessage::Making(message) => self.update_making(message),
            WorkspaceMessage::Task(message) => self.update_task(message),
            WorkspaceMessage::Step { round, path, step } => self.step(round, &path, step),
            WorkspaceMessage::Stopped => {
                if let Some(workspace) = self.around_mut() {
                    workspace.stop();
                }
                Task::none()
            }
            WorkspaceMessage::Dismissed => {
                if let Some(workspace) = self.around_mut()
                    && !workspace.is_under_way()
                {
                    workspace.forget_round();
                }
                Task::none()
            }
        }
    }

    fn around_mut(&mut self) -> Option<&mut Workspace> {
        let path = &self.app.active_repo()?.path.clone();
        self.app.workspaces.iter_mut().find(|one| one.has(path))
    }

    fn go_to_overview(&mut self) -> Task<Message> {
        let Some(workspace) = self.around_mut() else {
            return Task::none();
        };
        // The table, and not a file that was open in place of it.
        workspace.doing.open = None;
        let root = workspace.root.path.clone();
        match self.app.repos.iter().position(|repo| repo.path == root) {
            Some(index) => {
                let show = RepoMessage::Selected(Selection::Overview);
                let show = Task::done(Message::Repo(index, show));
                if self.app.active == Some(index) {
                    return show;
                }
                Task::done(Message::RepositorySelected(index)).chain(show)
            }
            // It opens on it.
            None => Task::done(Message::OpenRepository(root)),
        }
    }

    /// Goes to the changes where the overview was, once there is nothing to look over.
    fn leave_overview(&self, root: &Path) -> Task<Message> {
        let mut repos = self.app.repos.iter();
        let shown = repos
            .position(|repo| repo.path == *root && repo.selection == Some(Selection::Overview));
        shown.map_or_else(Task::none, |index| {
            let changes = RepoMessage::Selected(Selection::WorkingDirectory);
            Task::done(Message::Repo(index, changes))
        })
    }

    /// Takes in what the repository at `path` is part of.
    pub(crate) fn found_around(
        &mut self,
        path: &Path,
        found: Option<hidegit_core::Workspace>,
    ) -> Task<Message> {
        if let Some(made) = self
            .app
            .workspaces
            .iter_mut()
            .find(|one| one.root.path == *path)
        {
            made.is_opening = false;
        }
        if let Some(found) = found {
            return self.join(found);
        }
        // Its members are gone, if it had any. Some may be on their way.
        self.app.workspaces.retain_mut(|one| {
            let is_other = one.root.path != *path;
            if !is_other {
                one.members.clear();
                one.read_list(List::default());
            }
            is_other || !one.coming.is_empty()
        });
        if self.app.workspaces.iter().any(|one| one.root.path == *path) {
            return self.sum_up_again(path);
        }
        self.leave_overview(path)
    }

    /// Takes in what was found, and reads it again.
    fn join(&mut self, found: hidegit_core::Workspace) -> Task<Message> {
        let (root, paths) = self.take_in(found);
        read_all(paths, vec![root])
    }

    /// Takes in what was found, and keeps what was read before. What is to be read of it
    /// now comes back, with the repository around it.
    fn take_in(&mut self, found: hidegit_core::Workspace) -> (PathBuf, Vec<PathBuf>) {
        let mut found = found;
        // Git makes the folder first, and nothing in it can be read before the clone is
        // over. Until then it is a row of its own.
        let known = self
            .app
            .workspaces
            .iter()
            .find(|one| one.root.path == found.root);
        let coming = known.into_iter().flat_map(|one| &one.coming);
        let unfinished = coming.filter(|one| one.is_under_way());
        let unfinished: Vec<_> = unfinished.map(|one| one.place.below(&found.root)).collect();
        found.members.retain(|path| !unfinished.contains(path));
        let mut now = Workspace::new(found.root, found.members);
        let mut known = self.app.workspaces.iter();
        let before = known.position(|one| one.root.path == now.root.path);
        let before = before.map(|at| self.app.workspaces.remove(at));
        let was_reading = before.as_ref().is_some_and(|before| before.reading);
        if let Some(before) = before {
            (now.filter, now.round) = (before.filter, before.round);
            now.doing = before.doing;
            now.coming = before.coming;
            now.is_opening = before.is_opening;
            for old in std::iter::once(before.root).chain(before.members) {
                if let Some(member) = now.all_mut().find(|member| member.path == old.path) {
                    *member = old;
                } else if has_arrived(old.step.as_ref()) {
                    // The folders were looked at before it was there.
                    now.members.push(old);
                }
            }
        }
        // One that has arrived takes the place of its row, with what is said there.
        let root = now.root.path.clone();
        for one in now
            .coming
            .iter()
            .filter(|one| has_arrived(one.step.as_ref()))
        {
            let path = one.place.below(&root);
            let known = now.members.iter().position(|member| member.path == path);
            let at = known.unwrap_or_else(|| {
                now.members.push(Member::new(path));
                now.members.len() - 1
            });
            now.members[at].step = one.step.clone();
        }
        now.members.sort_by(|one, other| one.path.cmp(&other.path));
        let is_here = |one: &Coming| {
            let path = one.place.below(&root);
            now.members.iter().any(|member| member.path == path)
        };
        let is_done = |one: &Coming| one.step.as_ref().is_none_or(Step::is_over);
        now.coming.retain(|one| !(is_here(one) && is_done(one)));
        now.read_list(found.list);
        // One that is new has not been read by the round that is under way.
        let paths: Vec<_> = now
            .all()
            .filter(|member| !was_reading || member.summary.is_none())
            .map(|member| member.path.clone())
            .collect();
        now.reading = !paths.is_empty();
        let root = now.root.path.clone();
        // By name, or each would go to the end of the list when it is read again.
        let place = |one: &Workspace| (one.name().to_lowercase(), one.root.path.clone());
        let after = place(&now);
        let mut all = self.app.workspaces.iter();
        let at = all.position(|one| place(one) > after);
        let at = at.unwrap_or(self.app.workspaces.len());
        self.app.workspaces.insert(at, now);
        (root, paths)
    }
}

/// The workspaces that any of `known` is in, each once.
fn workspaces_of(known: &[PathBuf]) -> Vec<hidegit_core::Workspace> {
    let mut found: Vec<hidegit_core::Workspace> = Vec::new();
    for path in known {
        if found
            .iter()
            .any(|one| one.root == *path || one.members.contains(path))
        {
            continue;
        }
        match hidegit_core::workspace_of(path, known) {
            Ok(Some(workspace)) => found.push(workspace),
            Ok(None) => {}
            Err(error) => tracing::warn!(?path, %error, "the folders could not be looked at"),
        }
    }
    found
}

/// Sums up the repositories at `paths`, a few at a time, and then says that the
/// workspaces around `roots` were read.
fn read_all(paths: Vec<PathBuf>, roots: Vec<PathBuf>) -> Task<Message> {
    let summaries = stream::iter(paths).map(sum_up).buffer_unordered(AT_ONCE);
    let done = roots
        .into_iter()
        .map(|root| WorkspaceMessage::Read { root });
    Task::stream(summaries.chain(stream::iter(done)).map(Message::from))
}

async fn sum_up(path: PathBuf) -> WorkspaceMessage {
    let at = path.clone();
    let summary = read(move || hidegit_core::look_over(&at)).await;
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
