//! What there is to do next: the one thing the bar's sync cell offers, and the
//! suggestions an empty working directory shows.
//!
//! Decided here rather than in a view, so that each state has a test and the bar
//! and the empty state cannot come to disagree about the same repository.

use hidegit_core::model::Head;
use hidegit_core::ops::ForceMode;
use hidegit_forge::{PrRole, PullRequest};

use crate::i18n::Catalogue;
use crate::message::RepoMessage;
use crate::state::{OpenRepo, PrState};

/// What the sync cell offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sync {
    /// There is nowhere to fetch from or push to.
    NoRemote,
    /// Level with the remote as far as anybody here knows, which is what a fetch
    /// finds out. Also the answer when no branch is checked out.
    Fetch,
    Pull {
        behind: usize,
        /// Commits still to push once the pull is in.
        ahead: usize,
    },
    Push {
        ahead: usize,
    },
    /// The branch exists only here.
    Publish,
}

impl Sync {
    /// The next thing for the branch that is checked out.
    ///
    /// Behind comes before ahead: a push from a branch that is both is refused,
    /// so offering it would be offering an error.
    pub fn of(repo: &OpenRepo) -> Self {
        if repo.default_remote().is_none() {
            return Self::NoRemote;
        }
        let Head::Branch { name, .. } = &repo.head else {
            return Self::Fetch;
        };
        if repo.push_target().is_some_and(|target| target.set_upstream) {
            return Self::Publish;
        }

        // Absent while it is being counted, and for a branch whose upstream was
        // deleted. A fetch is right in both.
        let drift = repo.divergence_of(&name.full).unwrap_or_default();
        match (drift.behind, drift.ahead) {
            (0, 0) => Self::Fetch,
            (0, ahead) => Self::Push { ahead },
            (behind, ahead) => Self::Pull { behind, ahead },
        }
    }

    /// What doing it sends, or `None` when there is nothing to do.
    pub fn message(self) -> Option<RepoMessage> {
        Some(match self {
            Self::NoRemote => return None,
            Self::Fetch => RepoMessage::FetchRequested,
            Self::Pull { .. } => RepoMessage::PullRequested,
            Self::Push { .. } | Self::Publish => RepoMessage::PushRequested {
                force: ForceMode::None,
            },
        })
    }

    pub fn label(self, text: &Catalogue) -> String {
        match self {
            Self::NoRemote => text.get("remote.add").to_owned(),
            Self::Fetch => text.get("sync.fetch").to_owned(),
            Self::Pull { behind, .. } => text
                .plural(behind, "sync.pull.one", "sync.pull.other")
                .replace("{count}", &behind.to_string()),
            Self::Push { ahead } => text
                .plural(ahead, "sync.push.one", "sync.push.other")
                .replace("{count}", &ahead.to_string()),
            Self::Publish => text.get("sync.publish").to_owned(),
        }
    }
}

/// Something worth doing when there is nothing to commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Suggestion {
    Publish,
    Pull {
        behind: usize,
    },
    Push {
        ahead: usize,
    },
    /// Open a pull request from this branch into `base`.
    PullRequest {
        head: String,
        base: String,
    },
    /// Somebody asked for this review.
    Review {
        number: u64,
        title: String,
    },
}

/// The most that are shown. More than this is a menu, not a suggestion.
pub const MOST_SUGGESTIONS: usize = 4;

impl Suggestion {
    /// What applies to `repo`, the strongest first.
    pub fn of(repo: &OpenRepo) -> Vec<Self> {
        let mut found = Vec::new();

        let sync = Sync::of(repo);
        match sync {
            Sync::Publish => found.push(Self::Publish),
            Sync::Pull { behind, .. } => found.push(Self::Pull { behind }),
            Sync::Push { ahead } => found.push(Self::Push { ahead }),
            Sync::NoRemote | Sync::Fetch => {}
        }

        // Only once the branch is on the remote as it is here, or the pull
        // request would open without the commits it is about. And only once the
        // open ones are known, or it would offer a second for the same branch.
        if sync == Sync::Fetch
            && repo.prs.state == PrState::Loaded
            && let Some((head, base)) = pull_request_to_open(repo)
        {
            found.push(Self::PullRequest { head, base });
        }

        found.extend(
            repo.prs
                .items
                .iter()
                .filter(|pr| pr.primary_role() == Some(PrRole::Reviewer))
                .map(|pr| Self::Review {
                    number: pr.number,
                    title: pr.title.clone(),
                }),
        );

        found.truncate(MOST_SUGGESTIONS);
        found
    }

    /// Whether it does what the bar's sync cell does, which waits for what runs.
    pub fn is_sync(&self) -> bool {
        matches!(self, Self::Publish | Self::Pull { .. } | Self::Push { .. })
    }
}

/// What runs in `repo` now, by its name, once that is worth saying. Until it is over nothing is synced beside it.
pub fn under_way(repo: &OpenRepo) -> Option<&str> {
    let pending = repo.pending.as_ref();
    pending
        .map(|operation| operation.label.as_str())
        .or_else(|| repo.working().map(|work| work.what.as_str()))
}

/// The branch checked out, and the one a pull request from it would go into.
/// Nothing when there is one open already, when the branch is what others are
/// merged into, or when the remote does not have it.
pub fn pull_request_to_open(repo: &OpenRepo) -> Option<(String, String)> {
    let Head::Branch { name, .. } = &repo.head else {
        return None;
    };
    // It can have another name there.
    let head = repo
        .push_target()
        .map_or_else(|| name.short.clone(), |target| target.on_remote);
    let published = !matches!(Sync::of(repo), Sync::Publish | Sync::NoRemote);
    let from = repo.pushes_to();
    let is_ours = |pr: &PullRequest| from.as_ref().is_some_and(|from| pr.is_from(from, &head));
    let open = repo.prs.items.iter().any(is_ours);
    if !published || open || DEFAULT_BRANCHES.contains(&head.as_str()) {
        return None;
    }
    Some((head, default_branch(repo)?))
}

/// The names a branch that others are merged into goes by, the likeliest first.
const DEFAULT_BRANCHES: [&str; 4] = ["main", "master", "trunk", "develop"];

/// The branch a pull request would go into.
///
/// Of a project that this is a fork of GitHub says it. Otherwise by name, and a repository
/// whose default branch is called something else gets no suggestion.
fn default_branch(repo: &OpenRepo) -> Option<String> {
    if let Some(trunk) = repo.prs.trunk() {
        return Some(trunk);
    }
    let remote = match repo.prs.project_shown() {
        Some(_) => crate::forge::UPSTREAM.to_owned(),
        None => repo.default_remote()?,
    };
    DEFAULT_BRANCHES
        .iter()
        .find(|name| {
            let full = format!("refs/remotes/{remote}/{name}");
            repo.refs
                .remotes
                .iter()
                .any(|branch| branch.name.full == full)
        })
        .map(|name| (*name).to_owned())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use hidegit_core::model::{Branch, Divergence, ObjectId, RefKind, RefName, Remote};
    use hidegit_forge::{CheckState, MergeState, RepoRef, ReviewState};
    use time::OffsetDateTime;

    use super::*;
    use crate::app::Hidegit;
    use crate::fixtures::app_with;

    /// A repository on `branch`, which tracks `origin` when `tracked`.
    fn on(branch: &str, tracked: bool) -> Hidegit {
        let mut app = app_with(2);
        let repo = app.app.repos.get_mut(0).unwrap();
        let name = RefName {
            kind: RefKind::LocalBranch,
            full: format!("refs/heads/{branch}"),
            short: branch.to_owned(),
        };
        let target = repo.graph.commits[0].id;
        repo.remotes = vec![Remote {
            name: "origin".to_owned(),
            fetch_url: "https://github.com/team/r.git".to_owned(),
            push_url: None,
        }];
        repo.refs.locals = vec![Branch {
            push: Default::default(),
            name: name.clone(),
            target,
            upstream: tracked.then(|| format!("refs/remotes/origin/{branch}")),
        }];
        repo.refs.remotes = vec![Branch {
            name: RefName {
                kind: RefKind::RemoteBranch,
                full: "refs/remotes/origin/main".to_owned(),
                short: "origin/main".to_owned(),
            },
            target,
            upstream: None,
            push: Default::default(),
        }];
        repo.head = Head::Branch { name, target };
        app
    }

    fn drift(app: &mut Hidegit, ahead: usize, behind: usize) {
        let repo = app.app.repos.get_mut(0).unwrap();
        let full = repo.refs.locals[0].name.full.clone();
        repo.divergence.insert(full, Divergence { ahead, behind });
    }

    fn sync(app: &Hidegit) -> Sync {
        Sync::of(app.app.active_repo().unwrap())
    }

    fn suggestions(app: &Hidegit) -> Vec<Suggestion> {
        Suggestion::of(app.app.active_repo().unwrap())
    }

    fn repo_of(owner: &str) -> RepoRef {
        RepoRef {
            host: "github.com".to_owned(),
            owner: owner.to_owned(),
            name: "r".to_owned(),
        }
    }

    fn pull_request(number: u64, head: &str, role: PrRole) -> PullRequest {
        PullRequest {
            number,
            title: format!("Change {number}"),
            url: String::new(),
            author: "someone".to_owned(),
            head: head.to_owned(),
            head_repo: Some(repo_of("team")),
            base: "main".to_owned(),
            draft: false,
            updated: OffsetDateTime::UNIX_EPOCH,
            roles: BTreeSet::from([role]),
            review: ReviewState::NotRequired,
            checks: CheckState::None,
            merge: MergeState::Unknown,
            comments: 0,
        }
    }

    #[test]
    fn a_repository_with_no_remote_has_nothing_to_sync() {
        let app = app_with(2);
        assert_eq!(sync(&app), Sync::NoRemote);
        assert!(Sync::NoRemote.message().is_none());
    }

    #[test]
    fn a_branch_level_with_its_upstream_fetches() {
        let mut app = on("main", true);
        assert_eq!(sync(&app), Sync::Fetch, "before it has been counted");
        drift(&mut app, 0, 0);
        assert_eq!(sync(&app), Sync::Fetch);
    }

    #[test]
    fn commits_on_one_side_say_which_way_they_go() {
        let mut app = on("main", true);
        drift(&mut app, 2, 0);
        assert_eq!(sync(&app), Sync::Push { ahead: 2 });
        drift(&mut app, 0, 3);
        assert_eq!(
            sync(&app),
            Sync::Pull {
                behind: 3,
                ahead: 0
            }
        );
    }

    /// The push would be refused, so it is not what is offered.
    #[test]
    fn a_branch_that_diverged_pulls_before_it_pushes() {
        let mut app = on("main", true);
        drift(&mut app, 2, 1);
        assert!(matches!(sync(&app), Sync::Pull { .. }));
        assert!(matches!(
            sync(&app).message(),
            Some(RepoMessage::PullRequested)
        ));
    }

    #[test]
    fn a_branch_nobody_else_has_is_published() {
        let app = on("feature", false);
        assert_eq!(sync(&app), Sync::Publish);
    }

    #[test]
    fn a_detached_head_can_still_fetch() {
        let mut app = on("main", true);
        app.app.repos[0].head = Head::Detached {
            target: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
        };
        assert_eq!(sync(&app), Sync::Fetch);
    }

    /// Nothing the cell does on one press may rewrite what is on the remote.
    #[test]
    fn the_cell_never_forces_a_push() {
        for push in [Sync::Push { ahead: 1 }, Sync::Publish] {
            assert!(matches!(
                push.message(),
                Some(RepoMessage::PushRequested {
                    force: ForceMode::None
                })
            ));
        }
    }

    #[test]
    fn the_label_counts_in_the_language_of_the_catalogue() {
        let english = Catalogue::default();
        assert_eq!(Sync::NoRemote.label(&english), "Add a remote…");
        assert_eq!(Sync::Push { ahead: 1 }.label(&english), "Push 1 commit");
        assert_eq!(Sync::Push { ahead: 2 }.label(&english), "Push 2 commits");
        let portuguese = Catalogue::for_locale("pt-BR");
        assert_eq!(
            Sync::Push { ahead: 2 }.label(&portuguese),
            "Push de 2 commits"
        );
    }

    #[test]
    fn a_pushed_branch_with_no_pull_request_suggests_one() {
        let mut app = on("feature", true);
        assert_eq!(suggestions(&app), [], "nobody has asked the forge yet");

        app.app.repos[0].prs.state = PrState::Loaded;
        assert_eq!(
            suggestions(&app),
            [Suggestion::PullRequest {
                head: "feature".to_owned(),
                base: "main".to_owned()
            }]
        );

        app.app.repos[0].prs.items = vec![pull_request(1, "feature", PrRole::Author)];
        assert_eq!(suggestions(&app), [], "it has one");
    }

    #[test]
    fn somebody_elses_branch_of_the_same_name_is_not_this_one() {
        let mut app = on("feature", true);
        app.app.repos[0].prs.state = PrState::Loaded;
        let mut theirs = pull_request(1, "feature", PrRole::Assignee);
        theirs.head_repo = Some(repo_of("somebody"));
        app.app.repos[0].prs.items = vec![theirs];
        let wanted = Suggestion::PullRequest {
            head: "feature".to_owned(),
            base: "main".to_owned(),
        };
        assert_eq!(suggestions(&app), [wanted]);

        // It is, once that is where this one is pushed to.
        let repo = &mut app.app.repos[0];
        repo.remotes.push(Remote {
            name: "fork".to_owned(),
            fetch_url: "git@github.com:Somebody/r.git".to_owned(),
            push_url: None,
        });
        repo.refs.locals[0].push.remote = Some("fork".to_owned());
        assert_eq!(repo.pushes_to().unwrap().owner, "Somebody");
        assert_eq!(suggestions(&app), [], "it has one");
        app.app.repos[0].prs.items[0].head_repo = None;
        assert_eq!(
            suggestions(&app).len(),
            1,
            "a fork that is gone is nobody's"
        );
    }

    #[test]
    fn with_no_branch_to_merge_into_no_pull_request_is_suggested() {
        let mut app = on("feature", true);
        app.app.repos[0].prs.state = PrState::Loaded;
        app.app.repos[0].refs.remotes.clear();
        assert_eq!(suggestions(&app), []);
    }

    #[test]
    fn a_branch_with_commits_to_push_pushes_before_it_opens_a_pull_request() {
        let mut app = on("feature", true);
        app.app.repos[0].prs.state = PrState::Loaded;
        drift(&mut app, 1, 0);
        assert_eq!(suggestions(&app), [Suggestion::Push { ahead: 1 }]);
    }

    #[test]
    fn the_main_branch_does_not_suggest_a_pull_request_from_itself() {
        let mut app = on("main", true);
        app.app.repos[0].prs.state = PrState::Loaded;
        assert_eq!(suggestions(&app), []);
    }

    #[test]
    fn reviews_asked_of_you_are_suggested_and_there_are_never_more_than_four() {
        let mut app = on("main", true);
        app.app.repos[0].prs.state = PrState::Loaded;
        app.app.repos[0].prs.items = (1..=9)
            .map(|n| pull_request(n, "theirs", PrRole::Reviewer))
            .collect();
        drift(&mut app, 1, 0);

        let found = suggestions(&app);
        assert_eq!(found.len(), MOST_SUGGESTIONS);
        assert_eq!(
            found[0],
            Suggestion::Push { ahead: 1 },
            "the strongest first"
        );
        assert!(matches!(found[1], Suggestion::Review { number: 1, .. }));
    }
}
