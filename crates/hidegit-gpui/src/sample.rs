//! A repository with something of everything in it, for tests and pictures.

use hidegit_app::Hidegit;
use hidegit_app::fixtures::{app_with_branches, change, commits};
use hidegit_app::state::{GraphView, PrState, Selection};
use hidegit_core::graph::{CHECKPOINT_INTERVAL, Checkpoints};
use hidegit_core::model::{
    Branch, ChangeStatus, Divergence, Head, RefKind, RefName, Remote, StashEntry, Tag,
    WorktreeStatus,
};
use hidegit_forge::{CheckState, MergeState, PrRole, PullRequest, RepoRef, ReviewState};
use time::OffsetDateTime;

fn local(name: &str) -> RefName {
    RefName {
        kind: RefKind::LocalBranch,
        full: format!("refs/heads/{name}"),
        short: name.to_owned(),
    }
}

/// On `feature/graph`, two commits ahead of `origin`, with another branch here,
/// one only on the remote, a tag, a stash and two pull requests.
pub fn repository() -> Hidegit {
    let mut app = app_with_branches();
    app.app.recents = ["/work/hideterm", "/work/hidecore"].map(Into::into).into();
    let repo = &mut app.app.repos[0];
    let target = repo.graph.commits[0].id;
    repo.path = "/work/hidegit".into();
    repo.selection = Some(Selection::WorkingDirectory);
    repo.remotes = vec![Remote {
        name: "origin".to_owned(),
        fetch_url: "https://example.invalid/hidegit.git".to_owned(),
        push_url: None,
    }];
    repo.refs.locals = ["feature/graph", "main"]
        .map(|name| Branch {
            name: local(name),
            target,
            upstream: Some(format!("refs/remotes/origin/{name}")),
        })
        .into();
    repo.refs.remotes = ["feature/graph", "fix/windows-paths", "main"]
        .map(|name| Branch {
            name: RefName {
                kind: RefKind::RemoteBranch,
                full: format!("refs/remotes/origin/{name}"),
                short: format!("origin/{name}"),
            },
            target,
            upstream: None,
        })
        .into();
    repo.refs.tags = vec![Tag {
        name: RefName {
            kind: RefKind::Tag,
            full: "refs/tags/v0.0.3".to_owned(),
            short: "v0.0.3".to_owned(),
        },
        target,
        annotated: true,
    }];
    repo.stashes = vec![StashEntry {
        index: 0,
        id: target,
        message: "half of the new parser".to_owned(),
        time: OffsetDateTime::UNIX_EPOCH,
        branch: Some("main".to_owned()),
    }];
    repo.head = Head::Branch {
        name: local("feature/graph"),
        target,
    };
    drift(&mut app, "feature/graph", 2, 0);
    drift(&mut app, "main", 0, 3);

    let prs = &mut app.app.repos[0].prs;
    prs.repo = Some(RepoRef {
        host: "github.com".to_owned(),
        owner: "example".to_owned(),
        name: "hidegit".to_owned(),
    });
    prs.state = PrState::Loaded;
    prs.items = vec![
        pull_request(41, "Draw merges without crossing lanes", PrRole::Author),
        pull_request(38, "Read worktrees on a bare repository", PrRole::Reviewer),
    ];
    app
}

/// The same repository with changes: `README.md` staged, `src/graph.rs` staged in
/// part, and `notes.txt` untracked.
pub fn changed() -> Hidegit {
    let mut app = repository();
    app.app.repos[0].status = WorktreeStatus {
        staged: vec![
            change("README.md", ChangeStatus::Modified),
            change("src/graph.rs", ChangeStatus::Modified),
        ],
        unstaged: vec![change("src/graph.rs", ChangeStatus::Modified)],
        untracked: vec!["notes.txt".into()],
        ..WorktreeStatus::default()
    };
    app
}

/// The same repository with `count` commits of history that branches and merges:
/// one lane that goes on, short branches merged into it, a merge of three, and
/// branches that stay open long enough to run out of room in the column.
pub fn history(count: usize) -> Hidegit {
    const BLOCK: usize = 8;
    let who = ["Ana Reis", "Bruno Costa", "Chen Wei", "Dara Osei"];
    let what = [
        "Merge pull request 88 from feature/graph",
        "feat(gpui): paint the lanes under the nodes",
        "refactor(core): a window of rows resumes from a checkpoint",
        "fix(app): keep the place when a page arrives",
        "test(core): two branches that merge each other",
        "docs: what a boundary commit looks like",
        "wip: a wider history",
        "chore: update the dependencies",
    ];
    let mut commits = commits(count);
    let ids: Vec<_> = commits.iter().map(|commit| commit.id).collect();
    let now = OffsetDateTime::now_utc();
    for (at, commit) in commits.iter_mut().enumerate() {
        let block = at / BLOCK;
        let start = block * BLOCK;
        let next = start + BLOCK;
        let parents: &[usize] = match at - start {
            0 if block.is_multiple_of(5) => &[start + 1, start + 3, start + 6],
            0 => &[start + 1, start + 3],
            1 => &[start + 2],
            3 => &[start + 4],
            4 => &[start + 5],
            6 => &[start + 7],
            // Open for longer in some stretches than in others.
            7 => &[start + BLOCK * (1 + block % 40 / 4)],
            _ => &[next],
        };
        let parents = parents.iter().filter_map(|&parent| ids.get(parent));
        commit.parents = parents.copied().collect();
        commit.summary = what[at - start].to_owned();
        commit.author.name = who[(at * 7 + block) % who.len()].to_owned();
        commit.time = now - time::Duration::minutes(37 * at as i64);
    }

    let mut app = repository();
    let repo = &mut app.app.repos[0];
    let tag = repo.refs.tags[0].name.clone();
    let branches = repo.refs.locals.iter().chain(&repo.refs.remotes);
    let mut names = branches.map(|branch| branch.name.clone());
    for (at, take) in [(0, 1), (3, 1), (6, 3)] {
        if let Some(commit) = commits.get_mut(at) {
            commit.refs = names.by_ref().take(take).collect();
        }
    }
    if let Some(commit) = commits.get_mut(8) {
        commit.refs = vec![tag];
    }
    repo.selection = commits.first().map(|commit| Selection::Commit(commit.id));
    repo.graph = GraphView {
        total: count,
        checkpoints: Some(Checkpoints::build(&commits, CHECKPOINT_INTERVAL)),
        ..GraphView::default()
    };
    repo.graph.append(commits);
    app
}

/// Sets how far `branch` is from its upstream.
pub fn drift(app: &mut Hidegit, branch: &str, ahead: usize, behind: usize) {
    app.app.repos[0]
        .divergence
        .insert(format!("refs/heads/{branch}"), Divergence { ahead, behind });
}

fn pull_request(number: u64, title: &str, role: PrRole) -> PullRequest {
    PullRequest {
        number,
        title: title.to_owned(),
        url: format!("https://example.invalid/pull/{number}"),
        author: "someone".to_owned(),
        head: format!("change-{number}"),
        base: "main".to_owned(),
        draft: false,
        updated: OffsetDateTime::UNIX_EPOCH,
        roles: [role].into(),
        review: ReviewState::Required,
        checks: CheckState::Passing,
        merge: MergeState::Mergeable,
        comments: 0,
    }
}
