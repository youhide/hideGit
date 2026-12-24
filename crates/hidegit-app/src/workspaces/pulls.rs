//! A pull request in each repository of a task, with links between them. See ADR-0018.
//!
//! Each is opened by itself. The links are written once every number is known, so a
//! pull request is there without them for a moment.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use hidegit_core::backend::Published;
use hidegit_forge::{
    Forge as _, ForgeError, ForkPrefs, GitHub, NewPullRequest, PullRequest, RepoRef,
};

use super::tasks::TaskMessage;
use crate::Hidegit;
use crate::forge;
use crate::message::{Message, RepoMessage, UiError};
use crate::state::App;
use crate::task::Task;

/// The dialog: one title and one text, for several repositories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    pub branch: String,
    pub title: String,
    pub body: String,
    /// Whether the text of each names the others.
    pub is_linked: bool,
    pub rows: Vec<Proposed>,
}

/// What it says of one repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposed {
    pub path: PathBuf,
    pub name: String,
    pub is_chosen: bool,
    /// Where it is on GitHub.
    pub repo: Option<RepoRef>,
    /// The fork that the branch is in, if it is in one.
    pub fork: Option<RepoRef>,
    /// The branch it would be merged into.
    pub into: Option<String>,
    /// Commits that were not pushed, and would be missing.
    pub ahead: usize,
    pub state: State,
    /// Whether its text was given the links. None before that was tried.
    pub links: Option<Result<(), UiError>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Reading,
    /// No remote of it is on GitHub.
    Elsewhere,
    NotPushed,
    /// There can be one.
    Ready,
    /// There is one already.
    There(PullRequest),
    Opening,
    Opened(PullRequest),
    /// hideGit may not open it. It can be done in the browser, on a page with all of it
    /// filled in. With why, in the words of GitHub.
    InBrowser(String),
    Failed(UiError),
}

/// What was read of one, or came of opening it.
#[derive(Debug, Clone)]
pub struct Read {
    pub published: Published,
    pub repo: Option<RepoRef>,
    pub fork: Option<RepoRef>,
    pub state: State,
}

#[derive(Debug, Clone)]
pub enum PullsMessage {
    Asked,
    Read(PathBuf, Box<Result<Read, UiError>>),
    Titled(String),
    Described(String),
    Joined(usize, bool),
    Linked(bool),
    Accepted,
    Ended(PathBuf, Box<State>),
    LinksWritten(PathBuf, Result<(), UiError>),
    /// The page for the one of that number.
    PageOpened(usize),
    Dismissed,
    /// Ask GitHub about those of the task on screen again.
    Refreshed,
}

impl From<PullsMessage> for Message {
    fn from(message: PullsMessage) -> Self {
        TaskMessage::Pulls(message).into()
    }
}

impl Proposed {
    /// The pull request, whoever opened it.
    pub fn pull(&self) -> Option<&PullRequest> {
        match &self.state {
            State::There(pull) | State::Opened(pull) => Some(pull),
            _ => None,
        }
    }

    /// Whether one is opened in it when somebody goes ahead. One that failed is tried
    /// again.
    pub fn is_to_open(&self) -> bool {
        self.is_chosen && matches!(self.state, State::Ready | State::Failed(_))
    }

    fn is_waiting(&self) -> bool {
        matches!(self.state, State::Reading | State::Opening)
    }
}

impl Proposal {
    /// How many are opened when somebody goes ahead.
    pub fn count(&self) -> usize {
        self.rows.iter().filter(|row| row.is_to_open()).count()
    }

    pub fn is_ready(&self) -> bool {
        let mut chosen = self.rows.iter().filter(|row| row.is_chosen);
        let is_settled = !chosen.any(Proposed::is_waiting);
        is_settled && self.count() > 0 && !self.title.trim().is_empty()
    }

    /// The text for the one at `path`, with links to the others there are.
    fn text_for(&self, path: &Path, body: &str) -> String {
        let others = self.rows.iter().filter(|row| row.path != *path);
        let others = others.filter(|row| row.is_chosen && self.is_linked);
        let links = others.filter_map(|row| Some((row.repo.as_ref()?, row.pull()?.number)));
        let links: Vec<_> = links.collect();
        with_links(body, &links)
    }

    fn draft_for(&self, row: &Proposed) -> Option<NewPullRequest> {
        Some(NewPullRequest {
            title: self.title.trim().to_owned(),
            body: self.text_for(&row.path, self.body.trim()),
            head: self.branch.clone(),
            fork: row.fork.clone(),
            base: row.into.clone()?,
            draft: false,
        })
    }
}

/// Around the links, so that they are found and replaced and not added again.
const START: &str = "<!-- hideGit: the same task -->";
const END: &str = "<!-- hideGit: end -->";

/// `body` with links to `others` at its end, in place of those it had. GitHub makes a
/// link of `owner/name#12`.
fn with_links(body: &str, others: &[(&RepoRef, u64)]) -> String {
    let before = body.find(START).map(|start| {
        let after = body[start..].find(END);
        let after = after.map_or("", |end| &body[start + end + END.len()..]);
        format!("{}{}", body[..start].trim_end(), after)
    });
    let body = before.unwrap_or_else(|| body.to_owned());
    if others.is_empty() {
        return body;
    }
    let links = others
        .iter()
        .map(|(repo, number)| format!("- {repo}#{number}\n"));
    let links: String = links.collect();
    // In the language that the pull requests of a product mostly have.
    let block = format!("{START}\nPart of one change, with:\n\n{links}{END}");
    match body.trim().is_empty() {
        true => block,
        false => format!("{}\n\n{block}", body.trim_end()),
    }
}

/// Where the branch at `path` is on GitHub, and whether there is a pull request from it.
async fn read(
    client: Option<Arc<GitHub>>,
    path: PathBuf,
    branch: String,
    forks: ForkPrefs,
    login: Option<String>,
) -> Result<Read, UiError> {
    let (at, name) = (path, branch.clone());
    let mut known = super::read(move || hidegit_core::backend::published(&at, &name)).await?;
    let origin = forge::Origin::asked(&known.remotes, client.as_deref()).await;
    let chosen = origin.chosen(&forks, login.as_deref());
    // A branch of the project, which the fork may call otherwise.
    if let Some(trunk) = chosen.as_ref().and_then(|project| project.trunk.clone()) {
        known.into = Some(trunk);
    }
    let repo = chosen.map(|project| project.repo);
    let head = known.to.as_ref().and_then(forge::pushed_to);
    let done = |state| Read {
        published: known.clone(),
        repo: repo.clone(),
        fork: repo
            .as_ref()
            .and_then(|repo| forge::fork_of(repo, head.clone())),
        state,
    };
    let Some((there, head)) = repo.as_ref().zip(head.as_ref()) else {
        return Ok(done(State::Elsewhere));
    };
    if !known.is_there {
        return Ok(done(State::NotPushed));
    }
    let Some(client) = client else {
        return Ok(done(State::InBrowser(String::new())));
    };
    let found = client.pull_requests_from(there, head, &branch).await;
    Ok(done(match found {
        Ok(mut all) => {
            // There can be one into each branch.
            let into = known.into.as_ref();
            let at = all.iter().position(|pull| Some(&pull.base) == into);
            match all.is_empty() {
                true => State::Ready,
                false => State::There(all.swap_remove(at.unwrap_or(0))),
            }
        }
        Err(ForgeError::NotInstalled { .. }) => State::InBrowser(String::new()),
        Err(ForgeError::NotPermitted { said, .. }) => State::InBrowser(said),
        // Opening one may work all the same, and says why if not.
        Err(_) => State::Ready,
    }))
}

async fn open(client: Arc<GitHub>, repo: RepoRef, draft: NewPullRequest) -> State {
    match client.create_pull_request(&repo, draft).await {
        Ok(made) => State::Opened(made),
        Err(ForgeError::AlreadyOpen(there)) => State::There(*there),
        Err(ForgeError::NotPermitted { said, .. }) => State::InBrowser(said),
        Err(error) => State::Failed(UiError::from(error)),
    }
}

impl App {
    /// The client, if somebody is signed in.
    fn signed_in(&self) -> Option<Arc<GitHub>> {
        let client = self.forge.client.clone();
        client.filter(|_| self.forge.is_connected())
    }
}

impl Hidegit {
    pub(super) fn update_pulls(&mut self, message: PullsMessage) -> Task<Message> {
        match message {
            PullsMessage::Asked => return self.ask_for_pulls(),
            PullsMessage::Refreshed => return self.read_pulls_again(),
            PullsMessage::Dismissed => {
                self.app.proposing = None;
                return Task::none();
            }
            PullsMessage::Accepted => return self.open_pulls(),
            PullsMessage::PageOpened(at) => return self.open_page(at),
            PullsMessage::Read(path, read) => {
                self.pull_read(&path, *read);
                return Task::none();
            }
            PullsMessage::Ended(path, state) => return self.pull_ended(&path, *state),
            _ => {}
        }
        let Some(proposal) = &mut self.app.proposing else {
            return Task::none();
        };
        match message {
            PullsMessage::Titled(title) => proposal.title = title,
            PullsMessage::Described(body) => proposal.body = body,
            PullsMessage::Linked(is_linked) => proposal.is_linked = is_linked,
            PullsMessage::Joined(at, is_chosen) => {
                if let Some(row) = proposal.rows.get_mut(at) {
                    row.is_chosen = is_chosen;
                }
            }
            PullsMessage::LinksWritten(path, written) => {
                if let Some(row) = proposal.rows.iter_mut().find(|row| row.path == path) {
                    row.links = Some(written);
                }
            }
            _ => {}
        }
        Task::none()
    }

    fn ask_for_pulls(&mut self) -> Task<Message> {
        let Some(workspace) = self.app.around() else {
            return Task::none();
        };
        let Some(task) = self.app.task(workspace) else {
            return Task::none();
        };
        let rows = task.members.iter().map(|member| Proposed {
            path: member.path.clone(),
            name: workspace.name_of(&member.path),
            is_chosen: workspace.doing.takes(&member.path),
            repo: None,
            fork: None,
            into: None,
            ahead: 0,
            state: State::Reading,
            links: None,
        });
        let rows: Vec<_> = rows.collect();
        // What was committed last is what it is about, more often than not.
        let (title, body) = workspace.doing.said.clone().unwrap_or_default();
        let paths = rows.iter().map(|row| row.path.clone()).collect();
        let branch = task.branch;
        self.app.proposing = Some(Proposal {
            branch: branch.clone(),
            title,
            body,
            is_linked: true,
            rows,
        });
        self.read_pulls(paths, &branch)
    }

    /// Asks once about each. What polls is the repositories that are open.
    fn read_pulls(&self, paths: Vec<PathBuf>, branch: &str) -> Task<Message> {
        let client = self.app.signed_in();
        Task::batch(paths.into_iter().map(|path| {
            let (forks, login) = (self.app.forks.clone(), self.app.forge.login());
            let login = login.map(str::to_owned);
            let asked = read(
                client.clone(),
                path.clone(),
                branch.to_owned(),
                forks,
                login,
            );
            Task::perform(asked, move |read| {
                PullsMessage::Read(path.clone(), Box::new(read)).into()
            })
        }))
    }

    fn read_pulls_again(&self) -> Task<Message> {
        let Some(workspace) = self.app.around() else {
            return Task::none();
        };
        let Some(task) = self.app.task(workspace) else {
            return Task::none();
        };
        let paths = task.members.iter().map(|member| member.path.clone());
        let (open, closed): (Vec<_>, Vec<_>) =
            paths.partition(|path| self.app.repos.iter().any(|repo| repo.path == *path));
        let polls = self.app.repos.iter().enumerate();
        let polls = polls.filter(|(_, repo)| open.contains(&repo.path));
        let polls = polls
            .map(|(index, _)| Task::done(Message::Repo(index, RepoMessage::PrsRefreshRequested)));
        let polls: Vec<_> = polls.collect();
        Task::batch(
            polls
                .into_iter()
                .chain([self.read_pulls(closed, &task.branch)]),
        )
    }

    fn pull_read(&mut self, path: &Path, read: Result<Read, UiError>) {
        if let Ok(read) = &read {
            match &read.state {
                State::There(pull) => self.take_in_pull(path, pull.clone()),
                // It was merged or closed.
                State::Ready => {
                    for workspace in &mut self.app.workspaces {
                        workspace.doing.pulls.remove(path);
                    }
                }
                _ => {}
            }
        }
        let proposal = self.app.proposing.as_mut();
        let row = proposal.and_then(|one| one.rows.iter_mut().find(|row| row.path == *path));
        let Some(row) = row.filter(|row| row.state == State::Reading) else {
            return;
        };
        match read {
            Ok(read) => {
                row.ahead = read.published.ahead;
                row.into = read.published.into;
                row.repo = read.repo;
                row.fork = read.fork;
                row.state = read.state;
                // There is no branch to say that it goes into.
                if row.into.is_none() && row.state == State::Ready {
                    row.state = State::InBrowser(String::new());
                }
            }
            Err(error) => row.state = State::Failed(error),
        }
    }

    fn open_pulls(&mut self) -> Task<Message> {
        let client = self.app.signed_in();
        let ready = self.app.proposing.as_mut().filter(|one| one.is_ready());
        let Some((client, proposal)) = client.zip(ready) else {
            return Task::none();
        };
        let drafts = proposal.rows.iter().filter(|row| row.is_to_open());
        let drafts = drafts.filter_map(|row| {
            // The links come when there are numbers.
            let draft = NewPullRequest {
                body: proposal.body.trim().to_owned(),
                ..proposal.draft_for(row)?
            };
            Some((row.path.clone(), row.repo.clone()?, draft))
        });
        let drafts: Vec<_> = drafts.collect();
        for row in &mut proposal.rows {
            if drafts.iter().any(|(path, ..)| *path == row.path) {
                row.state = State::Opening;
            }
        }
        Task::batch(drafts.into_iter().map(|(path, repo, draft)| {
            let opened = open(Arc::clone(&client), repo, draft);
            Task::perform(opened, move |state| {
                PullsMessage::Ended(path.clone(), Box::new(state)).into()
            })
        }))
    }

    fn pull_ended(&mut self, path: &Path, state: State) -> Task<Message> {
        if let State::Opened(pull) = &state {
            self.take_in_pull(path, pull.clone());
        }
        let client = self.app.signed_in();
        let Some(proposal) = &mut self.app.proposing else {
            return Task::none();
        };
        if let Some(row) = proposal.rows.iter_mut().find(|row| row.path == *path) {
            row.state = state;
        }
        let is_over = !proposal.rows.iter().any(|row| row.state == State::Opening);
        let numbers = proposal.rows.iter().filter(|row| row.is_chosen);
        let numbers = numbers.filter(|row| row.pull().is_some()).count();
        // They need each other's numbers, so this is after the last one.
        let Some(client) = client.filter(|_| is_over && proposal.is_linked && numbers > 1) else {
            return Task::none();
        };
        let linked = proposal.rows.iter().filter(|row| row.is_chosen);
        let linked = linked.filter_map(|row| {
            let (repo, number) = (row.repo.clone()?, row.pull()?.number);
            Some((row.path.clone(), repo, number, proposal.clone()))
        });
        Task::batch(linked.map(|(path, repo, number, proposal)| {
            let (client, of) = (Arc::clone(&client), path.clone());
            let written = async move {
                // Somebody may have changed what it says since.
                let now = client.pull_request(&repo, number).await?;
                let body = proposal.text_for(&of, &now.body);
                match body == now.body {
                    true => Ok(()),
                    false => client.describe_pull_request(&repo, number, &body).await,
                }
            };
            Task::perform(written, move |written: Result<(), ForgeError>| {
                let written = written.map_err(UiError::from);
                PullsMessage::LinksWritten(path.clone(), written).into()
            })
        }))
    }

    /// The page for a new pull request, with all of it filled in.
    fn open_page(&self, at: usize) -> Task<Message> {
        let page = self.app.proposing.as_ref().and_then(|proposal| {
            let row = proposal.rows.get(at)?;
            let target = match (row.pull(), proposal.draft_for(row)) {
                (Some(pull), _) => return Some(pull.url.clone()),
                (None, Some(draft)) => forge::in_browser(draft),
                (None, None) => hidegit_forge::WebTarget::Repository,
            };
            let client = self.app.forge.client.as_ref()?;
            Some(forge::web_url(client, row.repo.as_ref()?, target))
        });
        page.map_or_else(Task::none, |url| Task::done(Message::OpenUrl(url)))
    }

    /// Keeps a pull request where it is looked for: with its repository if that is open.
    fn take_in_pull(&mut self, path: &Path, pull: PullRequest) {
        if let Some(repo) = self.app.repos.iter_mut().find(|repo| repo.path == *path) {
            repo.prs.items.retain(|one| one.number != pull.number);
            repo.prs.items.insert(0, pull);
            return;
        }
        let mut all = self.app.workspaces.iter_mut();
        if let Some(workspace) = all.find(|one| one.has(path)) {
            workspace.doing.pulls.insert(path.to_path_buf(), pull);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(name: &str) -> RepoRef {
        RepoRef {
            host: "github.com".to_owned(),
            owner: "team".to_owned(),
            name: name.to_owned(),
        }
    }

    #[test]
    fn links_are_at_the_end_once_and_go_when_there_are_none() {
        let (app, docs) = (repo("app"), repo("docs"));
        let first = with_links("Why.\n", &[(&app, 3)]);
        assert_eq!(
            first,
            "Why.\n\n<!-- hideGit: the same task -->\nPart of one change, with:\n\n\
             - team/app#3\n<!-- hideGit: end -->"
        );
        // Somebody wrote below them meanwhile.
        let edited = first + "\n\nAnd more.";
        let second = with_links(&edited, &[(&app, 3), (&docs, 7)]);
        assert_eq!(second.matches("team/app#3").count(), 1);
        assert!(second.starts_with("Why.\n\nAnd more.\n\n<!--") && second.contains("team/docs#7"));
        assert_eq!(with_links(&second, &[]), "Why.\n\nAnd more.");
        assert!(with_links("", &[(&app, 3)]).starts_with("<!-- hideGit"));
    }
}
