//! Talking to the forge from the UI thread, which is to say: not on it.
//!
//! Every function here returns a `Task`. Forge calls are `async` rather than
//! blocking, so they go straight onto the runtime with `Task::perform` instead
//! of through the blocking pool that `gix` calls and `git` subprocesses use.

use std::sync::Arc;

use hidegit_core::model::Remote;
use hidegit_forge::{
    AuthFlow, DeviceCode, Forge, ForgeError, ForkPrefs, ForkShows, GitHub, Identity, Keychain,
    NewPullRequest, Project, PullRequestDetail, RepoRef, SecretString, WebTarget,
};

use crate::message::{Message, PrsLoad, RepoMessage, UiError};
use crate::task::Task;

/// Builds the client and restores a stored session.
///
/// Runs once at boot. A first run resolves to `Ok(None)`, which is not a
/// failure and must not raise anything.
pub fn boot() -> Task<Message> {
    Task::perform(
        async {
            let client = Arc::new(GitHub::public(Arc::new(Keychain)));
            let identity = client.resume().await;
            (client, identity)
        },
        |(client, identity)| {
            Message::ForgeClientBuilt(client, Box::new(identity.map_err(UiError::from)))
        },
    )
}

/// Runs the device flow, announcing the code as soon as GitHub issues one.
///
/// The announcement travels back as an ordinary `Message` through a channel,
/// because the flow keeps polling afterwards: the code has to reach the screen
/// *while* this task is still running, not when it finishes.
pub fn device_flow(client: Arc<GitHub>) -> Task<Message> {
    let (sender, receiver) = futures::channel::mpsc::unbounded();

    let announce =
        Task::stream(receiver).map(|code: DeviceCode| Message::DeviceCodeIssued(Box::new(code)));

    let connect = Task::perform(
        async move {
            client
                .authenticate(AuthFlow::Device(Box::new(move |code| {
                    // A closed receiver means the window went away mid-flow.
                    // The flow is still worth finishing: the token is stored,
                    // so the next launch is already signed in.
                    let _ = sender.unbounded_send(code);
                })))
                .await
        },
        |result| Message::ForgeConnected(Box::new(result.map_err(UiError::from))),
    );

    Task::batch([announce, connect])
}

/// Signs in with a pasted personal access token.
pub fn with_token(client: Arc<GitHub>, token: String) -> Task<Message> {
    Task::perform(
        async move {
            client
                .authenticate(AuthFlow::Token(SecretString::new(token)))
                .await
        },
        |result| Message::ForgeConnected(Box::new(result.map_err(UiError::from))),
    )
}

pub fn sign_out(client: Arc<GitHub>) -> Task<Message> {
    // The keychain is touched off the runtime inside `hidegit-forge`, so there
    // is nothing to wrap here.
    Task::perform(async move { client.sign_out().await }, |result| {
        Message::ForgeSignedOut(Box::new(result.map_err(UiError::from)))
    })
}

/// One poll for one repository. What it was forked from is asked for before the first one,
/// with `asks` being the repository: that decides whose pull requests to poll.
pub fn poll(
    client: Arc<GitHub>,
    index: usize,
    asks: Option<RepoRef>,
    repo: RepoRef,
    number: u64,
) -> Task<Message> {
    Task::perform(
        async move {
            if let Some(own) = asks {
                return lineage(&client, &own).await.map(PrsLoad::Lineage);
            }
            match client.pull_requests(&repo, None).await {
                // A cursor-less poll always carries data; `None` would mean
                // "unchanged", which GraphQL never reports.
                Ok(result) => Ok(PrsLoad::Loaded {
                    items: result.data.unwrap_or_default(),
                    budget: result.budget,
                }),
                // Lifted out of the error channel: the request succeeded and
                // the answer is that hideGit cannot see this repository, which
                // has an action attached rather than a failure to report.
                Err(ForgeError::NotInstalled { install_url, .. }) => {
                    Ok(PrsLoad::NotInstalled { install_url })
                }
                Err(ForgeError::NotPermitted {
                    settings_url, said, ..
                }) => Ok(PrsLoad::NotPermitted { settings_url, said }),
                Err(error) => Err(UiError::from(error)),
            }
        },
        move |result| Message::Repo(index, RepoMessage::PrsLoaded(number, Box::new(result))),
    )
}

pub fn detail(client: Arc<GitHub>, index: usize, repo: RepoRef, number: u64) -> Task<Message> {
    Task::perform(
        async move { client.pull_request(&repo, number).await },
        move |result: Result<PullRequestDetail, _>| {
            Message::Repo(
                index,
                RepoMessage::PrDetailLoaded(Box::new(result.map_err(UiError::from))),
            )
        },
    )
}

/// Finds out how a pull request that vanished from the open list ended.
///
/// The same request as `detail`, landing on a different message: this one feeds
/// a notification rather than the detail pane, and routing both through one
/// message would put a merged pull request on screen because it was merged.
pub fn ending(client: Arc<GitHub>, index: usize, repo: RepoRef, number: u64) -> Task<Message> {
    Task::perform(
        async move { client.pull_request(&repo, number).await },
        move |result: Result<PullRequestDetail, _>| {
            Message::Repo(
                index,
                RepoMessage::PrEndingLoaded(number, Box::new(result.map_err(UiError::from))),
            )
        },
    )
}

pub fn create(
    client: Arc<GitHub>,
    index: usize,
    repo: RepoRef,
    draft: NewPullRequest,
) -> Task<Message> {
    Task::perform(
        async move {
            let created = client.create_pull_request(&repo, draft.clone()).await;
            match created {
                // Whoever is signed in there may do it all the same.
                Err(ForgeError::NotPermitted { .. }) => {
                    RepoMessage::PrToBrowser(client.web_url(&repo, in_browser(draft)))
                }
                Err(ForgeError::AlreadyOpen(there)) => RepoMessage::PrFound(there),
                created => RepoMessage::PrCreated(Box::new(created.map_err(UiError::from))),
            }
        },
        move |message| Message::Repo(index, message),
    )
}

/// The page to open a pull request on, with all of it filled in.
pub fn in_browser(draft: NewPullRequest) -> WebTarget {
    WebTarget::NewPullRequest {
        head: draft.head,
        fork: draft.fork,
        base: Some(draft.base),
        title: draft.title,
        body: draft.body,
    }
}

/// The web URL for something on the forge.
pub fn web_url(client: &GitHub, repo: &RepoRef, target: WebTarget) -> String {
    client.web_url(repo, target)
}

/// Hands a URL to the platform's browser.
///
/// Failure is a toast rather than silence: a button that looks like it opened
/// something and did not is worse than one that says it could not.
pub fn open_url(url: String) -> Task<Message> {
    Task::perform(
        async move {
            (
                url.clone(),
                tokio::task::spawn_blocking(move || crate::tools::open_address(&url)).await,
            )
        },
        |(url, joined)| match joined {
            Ok(Ok(())) => Message::ToastDismissed(u64::MAX),
            Ok(Err(error)) => Message::OpenUrlFailed(Box::new(UiError::new(
                format!("could not open {url}"),
                error,
            ))),
            Err(error) => Message::OpenUrlFailed(Box::new(UiError::new(
                format!("could not open {url}"),
                error.to_string(),
            ))),
        },
    )
}

/// Which forge repository a set of remotes points at.
///
/// The first remote that names one wins, with `origin` preferred. In a fork that is your
/// copy, and [`Origin`] says which project it is of.
pub fn detect(remotes: &[Remote]) -> Option<RepoRef> {
    let named = |name: &str| {
        remotes
            .iter()
            .find(|remote| remote.name == name)
            .and_then(|remote| GitHub::detect(&remote.fetch_url))
    };

    named("origin")
        .or_else(|| named(UPSTREAM))
        .or_else(|| remotes.iter().find_map(|r| GitHub::detect(&r.fetch_url)))
}

/// The repository that a push to `remote` ends up in, if that is one on the forge.
pub fn pushed_to(remote: &Remote) -> Option<RepoRef> {
    GitHub::detect(remote.push_url.as_ref().unwrap_or(&remote.fetch_url))
}

/// What is known of where a repository comes from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Lineage {
    #[default]
    Unasked,
    /// GitHub does not say, because hideGit may not see it.
    Unknown,
    /// What it was forked from, the nearest first.
    From(Vec<Project>),
}

/// Asks GitHub. Nothing is learned from a failure that is about the network, so that is one.
async fn lineage(client: &GitHub, own: &RepoRef) -> Result<Lineage, UiError> {
    match client.forked_from(own).await {
        Ok(all) => Ok(Lineage::From(all)),
        Err(ForgeError::NotInstalled { .. } | ForgeError::NotPermitted { .. }) => {
            Ok(Lineage::Unknown)
        }
        Err(error) => Err(UiError::from(error)),
    }
}

/// A repository on the forge, and the project that it was forked from.
///
/// In a fork one mostly works for the project: that is where the pull requests are, and
/// where a new one goes. But somebody may work inside the fork, so that can be chosen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Origin {
    /// What the remotes name.
    pub own: Option<RepoRef>,
    /// What the remote called `upstream` names, if that is another one.
    pub upstream: Option<RepoRef>,
    pub lineage: Lineage,
}

impl Origin {
    pub fn of(remotes: &[Remote]) -> Self {
        let own = detect(remotes);
        let upstream = remotes.iter().find(|remote| remote.name == UPSTREAM);
        let upstream = upstream.and_then(|remote| GitHub::detect(&remote.fetch_url));
        Self {
            upstream: upstream.filter(|one| own.as_ref().is_some_and(|own| !own.is(one))),
            own,
            lineage: Lineage::Unasked,
        }
    }

    /// The same as GitHub says it, for who asks it once.
    pub async fn asked(remotes: &[Remote], client: Option<&GitHub>) -> Self {
        let mut origin = Self::of(remotes);
        if let Some((client, own)) = client.zip(origin.own.as_ref()) {
            // A failure says nothing, and then the remotes do.
            origin.lineage = lineage(client, own).await.unwrap_or_default();
        }
        origin
    }

    /// The project that it was forked from.
    ///
    /// GitHub knows, and a remote can be called `upstream` for any reason. So that is only
    /// believed while there is no answer, and to choose between the forks of a fork.
    pub fn project(&self) -> Option<Project> {
        let hint = self.upstream.as_ref();
        match &self.lineage {
            Lineage::From(all) => {
                let hinted = all
                    .iter()
                    .find(|one| hint.is_some_and(|hint| hint.is(&one.repo)));
                hinted.or(all.first()).cloned()
            }
            Lineage::Unasked | Lineage::Unknown => hint.map(|repo| Project {
                repo: repo.clone(),
                trunk: None,
            }),
        }
    }

    /// Whose pull requests are shown, and where a new one goes. `login` is who is signed in.
    pub fn chosen(&self, forks: &ForkPrefs, login: Option<&str>) -> Option<Project> {
        let own = self.own.as_ref()?;
        let hint = self.upstream.as_ref();
        let project = self.project().filter(|project| {
            let is_told = hint.is_some_and(|hint| hint.is(&project.repo));
            forks.shows(own, login, is_told) == ForkShows::Project
        });
        Some(project.unwrap_or_else(|| Project {
            repo: own.clone(),
            trunk: None,
        }))
    }
}

/// What the remote of the project is called in a fork, by habit.
pub const UPSTREAM: &str = "upstream";

/// `head` as what a pull request on `repo` calls a fork: nothing if it is `repo` itself.
pub fn fork_of(repo: &RepoRef, head: Option<RepoRef>) -> Option<RepoRef> {
    head.filter(|head| !head.is(repo))
}

/// Whether an identity is the one a session already holds.
pub fn same_identity(a: Option<&Identity>, b: &Identity) -> bool {
    a.is_some_and(|a| a.login == b.login)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(name: &str, url: &str) -> Remote {
        Remote {
            name: name.to_owned(),
            fetch_url: url.to_owned(),
            push_url: None,
        }
    }

    #[test]
    fn a_fork_is_told_from_the_project_it_was_forked_from() {
        // Whichever is listed first.
        let remotes = vec![
            remote("upstream", "https://github.com/original/thing.git"),
            remote("origin", "git@github.com:youhide/thing.git"),
        ];
        assert_eq!(detect(&remotes).unwrap().owner, "youhide");

        let none = ForkPrefs::default();
        let shown = |origin: &Origin| origin.chosen(&none, Some("youhide")).unwrap();
        let mut origin = Origin::of(&remotes);
        assert_eq!(shown(&origin).repo.owner, "original");

        let project = |owner: &str, trunk: &str| Project {
            repo: GitHub::detect(&format!("https://github.com/{owner}/thing")).unwrap(),
            trunk: Some(trunk.to_owned()),
        };
        // GitHub knows better than a name.
        origin.lineage = Lineage::From(Vec::new());
        assert_eq!(shown(&origin).repo.owner, "youhide");
        origin.lineage = Lineage::From(vec![project("team", "next")]);
        assert_eq!(shown(&origin), project("team", "next"));
        // A fork of a fork can be for either.
        origin.lineage = Lineage::From(vec![project("team", "next"), project("original", "main")]);
        assert_eq!(shown(&origin), project("original", "main"));

        // Somebody may work inside the fork.
        let mut own = ForkPrefs::default();
        own.choose(origin.own.as_ref().unwrap(), ForkShows::Own);
        let chosen = |login| origin.chosen(&own, login).unwrap().repo.owner;
        assert_eq!(chosen(Some("youhide")), "youhide");
        assert_eq!(chosen(None), "youhide");
    }

    #[test]
    fn a_fork_that_a_team_went_on_with_is_its_own_until_somebody_says_otherwise() {
        let of = |remotes: &[Remote]| {
            let mut origin = Origin::of(remotes);
            let project = GitHub::detect("https://github.com/original/thing").unwrap();
            origin.lineage = Lineage::From(vec![Project {
                repo: project,
                trunk: None,
            }]);
            origin
        };
        let mut remotes = vec![remote("origin", "https://github.com/team/thing.git")];
        let mut forks = ForkPrefs::default();
        let owner = |remotes: &[Remote], forks: &ForkPrefs| {
            of(remotes).chosen(forks, Some("ana")).unwrap().repo.owner
        };
        assert_eq!(owner(&remotes, &forks), "team");
        forks.choose(&of(&remotes).own.unwrap(), ForkShows::Project);
        assert_eq!(owner(&remotes, &forks), "original");
        // Whoever has a remote for the project works for it.
        remotes.push(remote("upstream", "git@github.com:Original/thing.git"));
        assert_eq!(owner(&remotes, &ForkPrefs::default()), "original");
    }

    #[test]
    fn a_remote_called_upstream_is_no_project_if_it_is_the_same_or_the_only_one() {
        let same = [
            remote("origin", "git@github.com:Team/thing.git"),
            remote("upstream", "https://github.com/team/thing"),
        ];
        assert_eq!(Origin::of(&same).project(), None);
        assert_eq!(Origin::of(&same[1..]).project(), None);
        assert_eq!(Origin::of(&[]).chosen(&ForkPrefs::default(), None), None);
    }

    #[test]
    fn upstream_is_used_when_there_is_no_origin() {
        let remotes = vec![remote("upstream", "https://github.com/original/thing.git")];
        assert_eq!(detect(&remotes).unwrap().owner, "original");
    }

    #[test]
    fn a_remote_with_an_unusual_name_is_still_found() {
        let remotes = vec![remote("gh", "https://github.com/team/thing.git")];
        assert_eq!(detect(&remotes).unwrap().owner, "team");
    }

    #[test]
    fn a_repository_with_no_forge_remote_names_none() {
        // Every remote in hideGit's own test suite is a bare repository on a
        // local path, so this is the common case rather than the exotic one.
        let remotes = vec![
            remote("origin", "/srv/git/thing.git"),
            remote("backup", "ssh://someone@example.invalid/srv/thing.git"),
        ];

        assert_eq!(detect(&remotes), None);
    }

    #[test]
    fn a_repository_with_no_remotes_at_all_names_none() {
        assert_eq!(detect(&[]), None);
    }
}
