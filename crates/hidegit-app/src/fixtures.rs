//! Applications in the states tests start from.
//!
//! Shared rather than written twice: what `update` is asserted to do with a
//! conflicted repository and how a view draws one have to be about the same
//! repository. Behind a feature because a view's tests are in the view's crate.

use std::path::PathBuf;
use std::sync::Arc;

use hidegit_core::FakeBackend;
use hidegit_core::model::{
    ChangeStatus, Commit, FileChange, Head, ObjectId, RefKind, RefName, Refs, RepoState, Signature,
    WorktreeStatus,
};
use time::OffsetDateTime;

use crate::app::Hidegit;
use crate::message::{Message, OpenedRepository, RepoMessage};

/// A file with one conflict in it, as Git writes it.
pub const MARKED: &str = "before\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> side\nafter\n";

pub fn commits(count: usize) -> Vec<Commit> {
    let who = Signature {
        name: "test".into(),
        email: "t@example.invalid".into(),
        time: OffsetDateTime::UNIX_EPOCH,
    };
    (0..count)
        .map(|i| Commit {
            id: ObjectId::from_hex(&format!("{i:040x}")).unwrap(),
            parents: if i + 1 < count {
                vec![ObjectId::from_hex(&format!("{:040x}", i + 1)).unwrap()]
            } else {
                Vec::new()
            },
            summary: format!("commit {i}"),
            body: None,
            author: who.clone(),
            committer: who.clone(),
            time: OffsetDateTime::UNIX_EPOCH,
            refs: Vec::new(),
        })
        .collect()
}

pub fn opened(count: usize) -> OpenedRepository {
    let history = commits(count);
    OpenedRepository {
        path: PathBuf::from("/fake"),
        backend: Arc::new(FakeBackend::new().with_commits(history.clone())),
        head: Head::Branch {
            name: RefName {
                kind: RefKind::LocalBranch,
                full: "refs/heads/main".into(),
                short: "main".into(),
            },
            target: history[0].id,
        },
        refs: Refs::default(),
        state: RepoState::Clean,
        status: WorktreeStatus::default(),
        stashes: Vec::new(),
        remotes: Vec::new(),
        submodules: Vec::new(),
        worktrees: Vec::new(),
        needs_lfs: false,
        workspace: None,
        areas: Vec::new(),
        total: count,
        first_page: history,
    }
}

pub fn change(path: &str, status: ChangeStatus) -> FileChange {
    FileChange {
        path: PathBuf::from(path),
        status,
    }
}

/// A working directory with one file in each of the three plain lists.
pub fn dirty() -> WorktreeStatus {
    WorktreeStatus {
        nested: Vec::new(),
        staged: vec![change("staged.txt", ChangeStatus::Added)],
        unstaged: vec![change("changed.txt", ChangeStatus::Modified)],
        untracked: vec![PathBuf::from("new.txt")],
        conflicted: Vec::new(),
        state: RepoState::Clean,
    }
}

pub fn app_with(count: usize) -> Hidegit {
    let mut app = Hidegit::default();
    let _ = app.update(Message::RepositoryOpened(Box::new(Ok(opened(count)))));
    app
}

/// An app on branch `main` with a `feature` branch to drag.
pub fn app_with_branches() -> Hidegit {
    let mut app = app_with(3);
    {
        let repo = app.app.repos.get_mut(0).unwrap();
        repo.head = Head::Branch {
            name: RefName {
                kind: RefKind::LocalBranch,
                full: "refs/heads/main".to_owned(),
                short: "main".to_owned(),
            },
            target: repo.graph.commits[0].id,
        };
    }
    app
}

/// An app with a three-commit plan open, onto `main`.
pub fn app_planning() -> Hidegit {
    let mut app = app_with(3);
    let commits = app.app.active_repo().unwrap().graph.commits.clone();
    // Oldest first, as `rebase_preview` returns them.
    let preview = hidegit_core::ops::RebasePreview {
        commits: commits.into_iter().rev().collect(),
        merges: 0,
    };
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::RebasePlanLoaded(Box::new(Ok(("main".to_owned(), preview)))),
    ));
    app
}

/// A remote that nothing answers at.
pub fn origin() -> hidegit_core::model::Remote {
    hidegit_core::model::Remote {
        name: "origin".into(),
        fetch_url: "https://example.invalid/app.git".into(),
        push_url: None,
    }
}

/// A repository stopped mid-merge with one conflicted path.
pub fn conflicted() -> WorktreeStatus {
    WorktreeStatus {
        nested: Vec::new(),
        staged: Vec::new(),
        unstaged: Vec::new(),
        untracked: Vec::new(),
        conflicted: vec![hidegit_core::model::Conflict {
            path: PathBuf::from("shared.txt"),
            kind: hidegit_core::model::ConflictKind::BothModified,
        }],
        state: RepoState::Merging,
    }
}

/// An app mid-merge with the resolver already open on `shared.txt`.
pub fn app_resolving() -> Hidegit {
    let mut app = app_with(3);
    {
        let repo = app.app.repos.get_mut(0).unwrap();
        *repo.status = conflicted();
        repo.state = RepoState::Merging;
    }
    let file = hidegit_core::conflict::parse(MARKED).expect("the fixture parses");
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::ConflictFileLoaded(Box::new(Ok((PathBuf::from("shared.txt"), file)))),
    ));
    app
}

pub fn resolver_of(app: &Hidegit) -> &crate::state::Resolver {
    app.app.active_repo().unwrap().resolver.as_ref().unwrap()
}

pub fn blame_load(path: &str) -> crate::message::BlameLoad {
    let history = commits(2);
    crate::message::BlameLoad {
        path: PathBuf::from(path),
        at: history[0].id,
        lines: vec![
            hidegit_core::ops::BlameLine {
                commit: history[0].id,
                lineno: 1,
                text: "first".to_owned(),
            },
            hidegit_core::ops::BlameLine {
                commit: history[1].id,
                lineno: 2,
                text: "second".to_owned(),
            },
        ],
        commits: history,
    }
}

/// An app whose detail pane is the staging view, with two changed files and
/// one conflict.
pub fn app_staging() -> Hidegit {
    use hidegit_core::model::{ChangeStatus, Conflict, ConflictKind, FileChange};

    let mut app = app_with(2);
    let repo = app.app.repos.get_mut(0).unwrap();
    let change = |path: &str| FileChange {
        path: std::path::PathBuf::from(path),
        status: ChangeStatus::Modified,
    };

    repo.status.conflicted = vec![Conflict {
        path: std::path::PathBuf::from("both.rs"),
        kind: ConflictKind::BothModified,
    }];
    repo.status.staged = vec![change("staged.rs")];
    repo.status.unstaged = vec![change("changed.rs")];
    repo.status.untracked = vec![std::path::PathBuf::from("new.rs")];
    repo.detail = crate::state::DetailPane::WorkingDirectory {
        staged: Box::default(),
        unstaged: Box::default(),
        selected: None,
        lines: Default::default(),
    };
    app
}

/// A commit touching four files, two of them under `src/`.
pub fn app_showing_a_commit() -> Hidegit {
    use hidegit_core::model::{ChangeStatus, CommitDetail, DiffStats, FileChange};

    let mut app = app_with(2);
    let repo = app.app.repos.get_mut(0).unwrap();
    let change = |path: &str| FileChange {
        path: std::path::PathBuf::from(path),
        status: ChangeStatus::Modified,
    };

    repo.detail = crate::state::DetailPane::Commit {
        detail: Box::new(CommitDetail {
            commit: repo.graph.commits[0].clone(),
            changes: vec![
                change("README.md"),
                change("src/app.rs"),
                change("Cargo.toml"),
                change("src/theme.rs"),
            ],
            stats: DiffStats {
                files_changed: 4,
                insertions: 10,
                deletions: 2,
            },
        }),
        diff: Box::new(hidegit_core::model::Diff::default()),
        file: 0,
    };
    app
}

/// An app with `count` repositories open, each at a distinct path.
pub fn app_with_tabs(count: usize) -> Hidegit {
    let mut app = Hidegit::default();
    for n in 0..count {
        let mut opened = opened(5);
        opened.path = PathBuf::from(format!("/fake/repo-{n}"));
        let _ = app.update(Message::RepositoryOpened(Box::new(Ok(opened))));
    }
    app
}
