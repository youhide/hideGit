//! A repository with something of everything in it, for tests and pictures.

use std::collections::BTreeSet;
use std::path::PathBuf;

use hidegit_app::Hidegit;
use hidegit_app::conflicts::{self, OnDisk, Whole};
use hidegit_app::fixtures::{app_with_branches, change, commits};
use hidegit_app::message::{Message, RepoMessage};
use hidegit_app::preview::{self, Content, Preview};
use hidegit_app::reflog::Reflog;
use hidegit_app::state::{
    BlameView, DetailPane, Draft, GraphView, LastCommit, PrState, Resolver, Section, Selection,
    StagingRow,
};
use hidegit_core::graph::{CHECKPOINT_INTERVAL, Checkpoints};
use hidegit_core::model::{
    Branch, ChangeStatus, CommitDetail, Conflict, ConflictKind, Diff, DiffLine, DiffStats,
    Divergence, FileDiff, FileDiffContent, Head, Hunk, LineKind, RefKind, RefName, ReflogEntry,
    Remote, RepoState, Signature, StashEntry, Tag, WorktreeStatus,
};
use hidegit_core::ops::BlameLine;
use hidegit_core::ops::{RebaseAction, RebasePreview};
use hidegit_core::program::{Git, Origin};
use hidegit_forge::{
    CheckState, Identity, Lifecycle, MergeState, PrRole, PullRequest, PullRequestDetail, RepoRef,
    Review, ReviewState, ReviewVerdict,
};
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
    app.app.recents = ["/work/website", "/work/notes"].map(Into::into).into();
    app.app.installed = hidegit_app::tools::Installed::stand_in();
    app.app.git = hidegit_app::git::Choice {
        reserve: Some("/Applications/hideGit.app/Contents/Resources/git/aarch64".into()),
        used: Some(Git {
            origin: Origin::Installed,
            version: hidegit_core::Version::new(2, 50, 1),
        }),
        ..Default::default()
    };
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
            push: Default::default(),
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
            push: Default::default(),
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
/// part and open, and `notes.txt` untracked.
pub fn changed() -> Hidegit {
    let mut app = repository();
    let repo = &mut app.app.repos[0];
    let modified = |path| change(path, ChangeStatus::Modified);
    *repo.status = WorktreeStatus {
        nested: Vec::new(),
        staged: vec![modified("README.md"), modified("src/graph.rs")],
        unstaged: vec![modified("src/graph.rs")],
        untracked: vec!["notes.txt".into()],
        ..WorktreeStatus::default()
    };
    let staged = Diff {
        files: vec![
            diff_of("README.md", ChangeStatus::Modified, README),
            diff_of("src/graph.rs", ChangeStatus::Modified, GRAPH_STAGED),
        ],
        ..Diff::default()
    };
    let unstaged = Diff {
        files: vec![diff_of("src/graph.rs", ChangeStatus::Modified, GRAPH)],
        ..Diff::default()
    };
    repo.detail = DetailPane::WorkingDirectory {
        staged: Box::new(staged),
        unstaged: Box::new(unstaged),
        selected: Some(StagingRow {
            section: Section::Unstaged,
            index: 0,
        }),
        lines: BTreeSet::new(),
    };
    app
}

/// The same, with the untracked file open.
pub fn untracked() -> Hidegit {
    let mut app = changed();
    let repo = &mut app.app.repos[0];
    if let DetailPane::WorkingDirectory { selected, .. } = &mut repo.detail {
        *selected = Some(StagingRow {
            section: Section::Untracked,
            index: 0,
        });
    }
    let file = diff_of("notes.txt", ChangeStatus::Added, NEW);
    repo.preview = preview::wanted(repo).map(|of| Preview {
        of,
        content: Some(Content::Added(file)),
    });
    app
}

/// A commit whose open file is a picture: changed, or only added.
pub fn picture(added: bool) -> Hidegit {
    let mut app = commit();
    let repo = &mut app.app.repos[0];
    if let DetailPane::Commit { file, diff, .. } = &mut repo.detail {
        *file = 3;
        if !added {
            diff.files[3].status = ChangeStatus::Modified;
        }
    }
    let old = include_bytes!("../../../assets/generated/window-icon-256.png").to_vec();
    let new = include_bytes!("../../../assets/generated/icon-512.png").to_vec();
    repo.preview = preview::wanted(repo).map(|of| Preview {
        of,
        content: Some(Content::Picture {
            old: (!added).then(|| old.into()),
            new: Some(new.into()),
        }),
    });
    app
}

/// A repository whose last commit was just made here.
pub fn committed() -> Hidegit {
    let mut app = changed();
    let repo = &mut app.app.repos[0];
    let draft = Draft {
        subject: "Draw merges without crossing lanes".to_owned(),
        ..Draft::default()
    };
    if let Some(id) = repo.head.target() {
        repo.last_commit = Some(LastCommit { id, draft });
    }
    // Or it would have been pushed already.
    repo.refs.remotes.clear();
    app
}

/// The same repository with its last commit open: a message with a body, applied
/// by somebody else than its author, and four files.
pub fn commit() -> Hidegit {
    let mut app = repository();
    let repo = &mut app.app.repos[0];
    let mut commit = repo.graph.commits[0].clone();
    commit.summary = "Draw merges without crossing lanes".to_owned();
    commit.body = Some(
        "A merge used to take the first free lane, which sent its edge across every branch\n\
         that was open. It now takes the lane of the parent that ends there.\n\n\
         Closes 41."
            .to_owned(),
    );
    commit.author.name = "Ana Reis".to_owned();
    commit.committer.name = "Bruno Costa".to_owned();
    let renamed = ChangeStatus::Renamed {
        from: "src/lane.rs".into(),
    };
    let files = vec![
        diff_of("src/graph.rs", ChangeStatus::Modified, GRAPH),
        diff_of("src/graph/lanes.rs", renamed, GRAPH_STAGED),
        diff_of("docs/graph/merges.md", ChangeStatus::Added, NEW),
        FileDiff {
            content: FileDiffContent::Binary,
            ..diff_of("docs/graph/merges.png", ChangeStatus::Added, "")
        },
    ];
    let stats = DiffStats {
        files_changed: files.len(),
        insertions: 14,
        deletions: 6,
    };
    repo.selection = Some(Selection::Commit(commit.id));
    repo.detail = DetailPane::Commit {
        detail: Box::new(CommitDetail {
            commit,
            changes: files
                .iter()
                .map(|file| change(&file.path.to_string_lossy(), file.status.clone()))
                .collect(),
            stats,
        }),
        diff: Box::new(Diff { files, stats }),
        file: 0,
    };
    app
}

/// The same commit with the blame of its first file open: three commits, one of
/// which comes back further down.
pub fn blamed() -> Hidegit {
    let mut app = commit();
    let repo = &mut app.app.repos[0];
    let ids: Vec<_> = repo.graph.commits.iter().map(|c| c.id).collect();
    let touched = |line: usize| match line {
        0..=2 => 1,
        3..=4 => 0,
        5..=8 => 1,
        _ => 2,
    };
    let lines = BLAMED.lines().enumerate().map(|(at, text)| BlameLine {
        commit: ids[touched(at) % ids.len()],
        lineno: at as u32 + 1,
        text: text.to_owned(),
    });
    repo.blame = Some(BlameView {
        path: "src/graph.rs".into(),
        at: ids[0],
        lines: lines.collect(),
        commits: repo
            .graph
            .commits
            .iter()
            .map(|commit| (commit.id, commit.clone()))
            .collect(),
    });
    app
}

const BLAMED: &str = "\
impl Lanes {
    /// The lane a commit is drawn in.
    pub fn place(&mut self, commit: &Commit) -> usize {
        let lane = self.reserved(commit.id).unwrap_or_else(|| self.next());
        for parent in &commit.parents {
            self.edges.push(Edge { from: lane, to: *parent });
        }
        lane
    }

    fn close(&mut self, lane: usize) {
        self.open.remove(&lane);
        self.count = self.open.len();
    }
}
";

const README: &str = "\
@@ -1,4 +1,5 @@
 # hideGit
 
-A Git client.
+A simple, native Git client.
+It starts before you let go of the mouse.
 ";

const GRAPH: &str = "\
@@ -18,9 +18,10 @@ impl Lanes {
     /// The lane a commit is drawn in.
     pub fn place(&mut self, commit: &Commit) -> usize {
-        let lane = self.free.pop().unwrap_or(self.count);
+        let lane = self.reserved(commit.id).unwrap_or_else(|| self.next());
         for parent in &commit.parents {
-            self.edges.push((lane, *parent));
+            // An edge ends in the lane its parent is drawn in, however far.
+            self.edges.push(Edge { from: lane, to: *parent });
         }
         lane
     }
@@ -52,6 +53,4 @@ impl Lanes {
     fn close(&mut self, lane: usize) {
         self.open.remove(&lane);
-        if self.open.is_empty() {
-            self.count = 0;
-        }
+        self.count = self.open.len();
     }
";

const GRAPH_STAGED: &str = "\
@@ -1,4 +1,5 @@
 //! Which lane each commit is drawn in.
 
+use std::collections::BTreeMap;
 use crate::model::Commit;
 ";

const NEW: &str = "\
@@ -0,0 +1,3 @@
+# Merges
+
+A merge takes the lane of the parent that ends there.
";

/// A file's diff, from the hunks as Git prints them.
pub fn diff_of(path: &str, status: ChangeStatus, hunks: &str) -> FileDiff {
    let mut parsed: Vec<Hunk> = Vec::new();
    let (mut old, mut new) = (0, 0);
    for line in hunks.lines() {
        if let Some(ranges) = line.strip_prefix("@@ -") {
            let mut numbers = ranges
                .split([',', ' ', '+'])
                .filter_map(|number| number.parse().ok());
            let mut next = || numbers.next().unwrap_or_default();
            let (old_start, old_lines, new_start, new_lines) = (next(), next(), next(), next());
            (old, new) = (old_start, new_start);
            parsed.push(Hunk {
                old_start,
                old_lines,
                new_start,
                new_lines,
                header: line.to_owned(),
                lines: Vec::new(),
            });
            continue;
        }
        let kind = match line.as_bytes().first() {
            Some(b'+') => LineKind::Added,
            Some(b'-') => LineKind::Removed,
            _ => LineKind::Context,
        };
        let number = |count: &mut u32, absent| {
            (kind != absent).then(|| {
                *count += 1;
                *count - 1
            })
        };
        let line = DiffLine {
            kind,
            old_lineno: number(&mut old, LineKind::Added),
            new_lineno: number(&mut new, LineKind::Removed),
            text: line.get(1..).unwrap_or_default().to_owned(),
            bytes: None,
            no_newline: false,
        };
        if let Some(hunk) = parsed.last_mut() {
            hunk.lines.push(line);
        }
    }
    FileDiff {
        modes: Default::default(),
        path: path.into(),
        status,
        content: FileDiffContent::Text { hunks: parsed },
    }
}

/// A merge stopped by two files, with the first open in the resolver. It has
/// three conflicts: an ordinary one, one a side deleted, and one with a long
/// line.
pub fn conflicted() -> Hidegit {
    const FILE: &str = "\
//! Lanes.
<<<<<<< HEAD
pub fn lanes(commits: &[Commit]) -> Vec<Lane> {
    let mut free = Vec::new();
    for commit in commits {
        place(commit, &mut free);
    }
=======
pub fn lanes(commits: &[Commit], from: Checkpoint) -> Vec<Lane> {
    let mut free = from.free;
    for commit in &commits[from.row..] {
        place(commit, &mut free);
    }
>>>>>>> main
    free
}
<<<<<<< HEAD
=======

/// The lanes a merge opens.
fn opened(commit: &Commit) -> usize {
    commit.parents.len().saturating_sub(1)
}
>>>>>>> main
<<<<<<< HEAD
const COLORS: usize = 6;
=======
const COLORS: usize = 8; // As many as the theme has, so that no two lanes side by side are the same
>>>>>>> main
";
    let mut app = changed();
    let repo = &mut app.app.repos[0];
    repo.state = RepoState::Merging;
    repo.status.state = RepoState::Merging;
    repo.status.conflicted = ["src/lanes.rs", "Cargo.lock"]
        .map(|path| Conflict {
            path: path.into(),
            kind: ConflictKind::BothModified,
        })
        .into();
    let file = hidegit_core::conflict::parse(FILE).expect("it is well formed");
    if let DetailPane::WorkingDirectory { selected, .. } = &mut repo.detail {
        *selected = Some(StagingRow {
            section: Section::Conflicted,
            index: 0,
        });
    }
    repo.resolver = Some(Resolver::new("src/lanes.rs".into(), file));
    app
}

/// A merge stopped by a path that is settled as a whole.
pub fn whole(
    path: &str,
    kind: ConflictKind,
    sides: [Option<conflicts::Version>; 2],
    disk: OnDisk,
) -> Hidegit {
    let mut app = conflicted();
    let repo = &mut app.app.repos[0];
    repo.resolver = None;
    repo.status.conflicted[0] = Conflict {
        path: path.into(),
        kind,
    };
    let [ours, theirs] = sides;
    repo.whole = Some(Whole {
        path: path.into(),
        kind,
        ours,
        theirs,
        disk,
    });
    app
}

/// A rebase of eight commits being planned: one to reword, one folded into it,
/// and one left out.
pub fn planning() -> Hidegit {
    let mut app = history(200);
    let commits = &app.app.repos[0].graph.commits;
    let mut commits: Vec<_> = commits.iter().filter(|c| !c.is_merge()).take(8).collect();
    commits.reverse();
    let preview = RebasePreview {
        commits: commits.into_iter().cloned().collect(),
        merges: 1,
    };
    let loaded = Ok(("origin/main".to_owned(), preview));
    let loaded = RepoMessage::RebasePlanLoaded(Box::new(loaded));
    let _ = app.update(Message::Repo(0, loaded));
    for (at, action) in [
        (5, RebaseAction::Drop),
        (3, RebaseAction::Fixup),
        (2, RebaseAction::Reword),
    ] {
        let _ = app.update(Message::Repo(0, RepoMessage::PlanActionChosen(at, action)));
    }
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

/// The reflog, after a reset that left two commits behind and one Git cleaned away.
pub fn reflog(lost_only: bool) -> Hidegit {
    let mut app = commit();
    let now = OffsetDateTime::now_utc();
    let repo = &mut app.app.repos[0];
    let open = match &repo.selection {
        Some(Selection::Commit(id)) => *id,
        _ => unreachable!("a commit is open"),
    };
    let known = commits(24);
    let entry = |index: usize, id, message: &str, summary: Option<&str>, is_lost| ReflogEntry {
        index,
        old_id: id,
        new_id: id,
        who: Signature {
            name: "Ana Reis".to_owned(),
            email: "ana@example.com".to_owned(),
            time: now - time::Duration::minutes(3 + 41 * index as i64),
        },
        message: message.to_owned(),
        summary: summary.map(str::to_owned),
        is_lost,
    };
    let lanes = "feat(ui): keep the lanes in place while a page arrives";
    let wip = "wip: try a shorter window of rows";
    let base = "docs: what a boundary commit looks like";
    let mut entries = vec![
        entry(0, known[2].id, "reset: moving to HEAD~2", Some(base), false),
        entry(1, open, &format!("commit: {lanes}"), Some(lanes), true),
        entry(2, known[20].id, &format!("commit: {wip}"), Some(wip), true),
        entry(
            3,
            known[2].id,
            "checkout: moving from main to feature/graph",
            Some(base),
            false,
        ),
        entry(
            4,
            known[21].id,
            "rebase (finish): returning to refs/heads/main",
            None,
            false,
        ),
    ];
    entries.extend((5..24).map(|at| {
        let summary = &known[at % 7].summary;
        entry(
            at,
            known[at % 7].id,
            &format!("commit: {summary}"),
            Some(summary),
            false,
        )
    }));
    repo.reflog = Some(Reflog {
        entries: Some(entries),
        chosen: Some(1),
        lost_only,
    });
    app
}

/// Signed in, with one pull request of every kind in the list and the first of
/// them open.
pub fn pull_requests() -> Hidegit {
    let mut app = repository();
    app.app.forge.identity = Some(Identity {
        login: "ana-reis".to_owned(),
        name: None,
        avatar_url: None,
    });
    let repo = &mut app.app.repos[0];
    let mut draft = pull_request(43, "Try a wider history", PrRole::Author);
    draft.draft = true;
    draft.checks = CheckState::Pending;
    draft.review = ReviewState::NotRequired;
    let mut assigned = pull_request(29, "Update the dependencies", PrRole::Assignee);
    assigned.checks = CheckState::None;
    assigned.review = ReviewState::Approved;
    assigned.merge = MergeState::Unknown;
    let items = &mut repo.prs.items;
    items[0].checks = CheckState::Failing;
    items[0].review = ReviewState::ChangesRequested;
    items[0].merge = MergeState::Conflicting;
    items[0].comments = 4;
    items[0].updated = OffsetDateTime::now_utc() - time::Duration::hours(3);
    items.extend([draft, assigned]);
    let review = |author: &str, verdict, days| Review {
        author: author.to_owned(),
        verdict,
        submitted: OffsetDateTime::now_utc() - time::Duration::days(days),
    };
    let detail = PullRequestDetail {
        pr: items[0].clone(),
        lifecycle: Lifecycle::Open,
        body: "A merge used to take the first free lane, which sent its edge across every \
               branch that was open.\r\n\r\nIt now takes the lane of the parent that ends \
               there.\r\n\r\n- [x] both themes\r\n- [ ] measured on a Mac"
            .to_owned(),
        reviews: vec![
            review("bruno-costa", ReviewVerdict::ChangesRequested, 1),
            review("chen-wei", ReviewVerdict::Approved, 2),
            review("dara-osei", ReviewVerdict::Commented, 5),
        ],
        commits: 3,
        changed_files: 5,
        additions: 214,
        deletions: 37,
    };
    repo.selection = Some(Selection::PullRequest(41));
    repo.detail = DetailPane::PullRequest(Box::new(detail));
    app
}

/// The same in a fork of `team/hidegit`, whose pull requests are the ones shown.
pub fn fork() -> Hidegit {
    use hidegit_app::forge::{Lineage, Origin as Remotes};
    use hidegit_forge::Project;

    let mut app = pull_requests();
    let prs = &mut app.app.repos[0].prs;
    let own = prs.repo.clone().expect("the sample is on GitHub");
    let project = RepoRef {
        owner: "team".to_owned(),
        ..own.clone()
    };
    prs.repo = Some(project.clone());
    prs.origin = Remotes {
        own: Some(own),
        upstream: None,
        lineage: Lineage::From(vec![Project {
            repo: project,
            trunk: Some("main".to_owned()),
        }]),
    };
    app
}

/// A commit whose first file is shown without its changes of whitespace.
pub fn abridged() -> Hidegit {
    use hidegit_app::message::{Message, RepoMessage};

    let mut app = commit();
    let DetailPane::Commit { diff, .. } = &app.app.repos[0].detail else {
        unreachable!("the sample is a commit")
    };
    let mut hidden = Diff::clone(diff);
    for file in &mut hidden.files {
        let hunks = file.content.hunks();
        if !hunks.is_empty() {
            file.content = FileDiffContent::Abridged {
                hunks: hunks[..1].to_vec(),
                before: std::collections::BTreeMap::new(),
            };
        }
    }
    let _ = app.update(Message::Repo(0, RepoMessage::WhitespaceToggled));
    let read = RepoMessage::WhitespaceRead(1, Box::new(Ok(hidden)));
    let _ = app.update(Message::Repo(0, read));
    app
}

/// The repository around `api`, `app` and others, each in a state of its own.
pub fn workspace() -> Hidegit {
    use hidegit_app::message::UiError;
    use hidegit_app::workspaces::Workspace;
    use hidegit_core::GitError;
    use hidegit_core::model::MemberSummary;

    let mut app = repository();
    let repo = &mut app.app.repos[0];
    let target = repo.graph.commits[0].id;
    repo.path = "/work/product".into();
    repo.head = Head::Branch {
        name: local("main"),
        target,
    };
    repo.prs.items.clear();
    drift(&mut app, "main", 0, 0);

    let now = OffsetDateTime::now_utc();
    let on = |branch: &str, changes, apart: Option<(usize, usize)>, hours| MemberSummary {
        head: Head::Branch {
            name: local(branch),
            target,
        },
        state: RepoState::Clean,
        changes,
        has_remote: true,
        upstream: apart.map(|_| format!("origin/{branch}")),
        divergence: apart.map(|(ahead, behind)| Divergence { ahead, behind }),
        fetched: Some(now - time::Duration::hours(hours)),
        trunk: Some("main".to_owned()),
    };
    let rebasing = MemberSummary {
        state: RepoState::Rebasing,
        ..on("main", 1, Some((0, 0)), 30)
    };
    let gone = MemberSummary {
        divergence: None,
        fetched: None,
        ..on("fix/old-links", 0, Some((0, 0)), 0)
    };
    let not_owned = GitError::NotOwned("/work/product/tools".into());
    let read = [
        ("api", Some(Ok(on("feature/login", 3, Some((2, 0)), 1)))),
        ("app", Some(Ok(on("main", 0, Some((0, 4)), 1)))),
        ("docs", Some(Ok(on("main", 0, Some((0, 0)), 1)))),
        ("infra", Some(Ok(rebasing))),
        ("site", Some(Ok(gone))),
        ("site-search", Some(Ok(on("feature/facets", 12, None, 200)))),
        ("tools", Some(Err(UiError::from(not_owned)))),
        ("worker", None),
    ];
    let folder = |name: &str| PathBuf::from("/work/product").join(name);
    let members = read.iter().map(|(name, _)| folder(name)).collect();
    let mut found = Workspace::new("/work/product".into(), members);
    for (member, (_, summary)) in found.members.iter_mut().zip(read) {
        member.summary = summary;
    }
    found.root.summary = Some(Ok(on("main", 0, Some((0, 0)), 1)));
    app.app.workspaces = vec![found];
    app.app.repos[0].selection = Some(Selection::Overview);
    app
}

/// Two workspaces and a repository in neither, with the first one on screen.
pub fn crowded() -> Hidegit {
    use hidegit_app::workspaces::Workspace;
    let mut state = workspace();
    let members = ["one", "two"].map(|name| format!("/work/games/{name}").into());
    let mut games = Workspace::new("/work/games".into(), members.to_vec());
    games.members[1].summary = state.app.workspaces[0].members[0].summary.clone();
    state.app.workspaces.push(games);
    let mut other = repository().app.repos.remove(0);
    other.path = "/src/notes".into();
    state.app.repos.push(other);
    state
}

/// The same while all of them are pulled, or once they were.
pub fn workspace_round(is_over: bool) -> Hidegit {
    use hidegit_app::message::UiError;
    use hidegit_app::workspaces::rounds::{Action, Round, Step};
    use hidegit_core::ops::{Done, LeftAlone, ProgressUpdate};
    use hidegit_core::{AuthError, AuthProblem, GitError};

    let mut app = workspace();
    let workspace = &mut app.app.workspaces[0];
    workspace.round = Some(Round::new(1, Action::Pull));
    let left = |why| Some(Step::Ended(Ok(Done::Left(why))));
    let receiving = ProgressUpdate {
        phase: "Receiving objects".to_owned(),
        done: 420,
        total: Some(1_000),
    };
    let refused = GitError::Auth(AuthError {
        problem: AuthProblem::KeyRefused,
        remote: "origin".to_owned(),
        said: "git@example.invalid: Permission denied (publickey).\n\
               fatal: Could not read from remote repository."
            .to_owned(),
    });
    let steps = if is_over {
        [
            left(LeftAlone::Changed(3)),
            Some(Step::Ended(Ok(Done::Pulled(4)))),
            Some(Step::Ended(Ok(Done::UpToDate))),
            left(LeftAlone::InProgress(RepoState::Rebasing)),
            left(LeftAlone::UpstreamGone),
            left(LeftAlone::Changed(12)),
            None,
            Some(Step::Ended(Err(UiError::from(refused)))),
        ]
    } else {
        [
            left(LeftAlone::Changed(3)),
            Some(Step::UnderWay(Some(receiving))),
            Some(Step::UnderWay(None)),
            left(LeftAlone::InProgress(RepoState::Rebasing)),
            Some(Step::Waiting),
            Some(Step::Waiting),
            None,
            Some(Step::Waiting),
        ]
    };
    for (member, step) in workspace.members.iter_mut().zip(steps) {
        member.step = step;
    }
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
        head_repo: None,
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

/// Several packages in one repository, with changes in three of them and beside them.
pub fn monorepo() -> Hidegit {
    let mut app = repository();
    let repo = &mut app.app.repos[0];
    let folders = ["apps/admin", "apps/web", "packages/api", "packages/ui"];
    *repo.areas = folders.map(PathBuf::from).to_vec();
    let change = |path: &str| change(path, ChangeStatus::Modified);
    repo.status.staged = vec![
        change("apps/web/src/login.ts"),
        change("packages/api/src/session.ts"),
    ];
    repo.status.unstaged = vec![
        change("README.md"),
        change("apps/web/src/nav.ts"),
        change("packages/ui/src/button.ts"),
    ];
    repo.status.untracked = vec!["packages/api/src/token.ts".into()];
    repo.selection = Some(Selection::WorkingDirectory);
    app
}

/// The same in the history of one package.
pub fn area_history(is_reading: bool) -> Hidegit {
    let mut app = monorepo();
    let commits = app.app.repos[0].graph.commits.clone();
    let area = Some(PathBuf::from("packages/api"));
    let _ = app.update(Message::Repo(0, RepoMessage::HistoryNarrowed(area)));
    let below = app.app.repos[0].below.as_mut().expect("it was asked for");
    below.view.commits = commits.into_iter().step_by(2).collect();
    below.view.total = below.view.commits.len();
    below.view.loading_more = is_reading;
    (below.read, below.total) = (16_384, 100_003);
    let first = below.view.commits[0].id;
    app.app.repos[0].selection = Some(Selection::Commit(first));
    app
}

/// The same dialog, before anything is in it.
pub fn gathering_nothing() -> Hidegit {
    let mut app = gathering();
    if let Some(gathering) = &mut app.app.gathering {
        gathering.members.clear();
        gathering.url.clear();
    }
    app
}

/// The dialog for a new workspace, with one to clone and two from this machine.
pub fn gathering() -> Hidegit {
    use hidegit_app::workspaces::making::{From, Gathering, Wanted};
    use hidegit_core::gather::{OnDisk, Place, Unmovable};

    let mut app = workspace();
    let summary = app.app.workspaces[0].members[0].summary.clone();
    let summary = summary.and_then(Result::ok).expect("it was read");
    app.app.repos[0].path = "/work/hidegit".into();
    app.app.workspaces.clear();
    app.app.repos[0].selection = Some(Selection::WorkingDirectory);
    let disk = |name: &str, unmovable, is_moved| Wanted {
        place: Place::new(name).expect("a plain name"),
        from: From::Disk {
            found: Box::new(OnDisk {
                path: PathBuf::from("/work").join(name),
                summary: summary.clone(),
                url: Some(format!("git@example.invalid:team/{name}.git")),
                unmovable,
            }),
            is_moved,
        },
    };
    let url = "https://example.invalid/team/api.git";
    app.app.gathering = Some(Gathering {
        name: "product".to_owned(),
        folder: Some("/work".into()),
        members: vec![
            Wanted {
                place: Place::new("api").expect("a plain name"),
                from: From::Url(url.to_owned()),
            },
            disk("app", None, false),
            disk("docs", Some(Unmovable::HasWorktrees), false),
            disk("infra", None, true),
        ],
        ..Gathering::default()
    });
    app
}

/// A workspace that was just made, with one that arrived, one that failed and two on
/// their way.
pub fn arriving() -> Hidegit {
    use hidegit_app::message::UiError;
    use hidegit_app::workspaces::making::{Coming, Source};
    use hidegit_app::workspaces::rounds::{Action, Round, Step};
    use hidegit_core::gather::Place;
    use hidegit_core::ops::{Done, ProgressUpdate};
    use hidegit_core::{AuthError, AuthProblem, GitError};

    let mut app = workspace();
    let workspace = &mut app.app.workspaces[0];
    workspace.members.truncate(1);
    workspace.members[0].step = Some(Step::Ended(Ok(Done::Arrived)));
    workspace.round = Some(Round::new(1, Action::Bring));
    let refused = GitError::Auth(AuthError {
        problem: AuthProblem::NoCredentials,
        remote: "https://example.invalid/team/docs.git".to_owned(),
        said: "fatal: could not read Username".to_owned(),
    });
    let receiving = ProgressUpdate {
        phase: "Receiving objects".to_owned(),
        done: 420,
        total: Some(1_000),
    };
    let steps = [
        ("app", Step::UnderWay(Some(receiving))),
        ("docs", Step::Ended(Err(UiError::from(refused)))),
        ("infra", Step::Waiting),
    ];
    workspace.coming = steps
        .map(|(name, step)| Coming {
            place: Place::new(name).expect("a plain name"),
            source: Source::Clone {
                url: format!("https://example.invalid/team/{name}.git"),
            },
            step: Some(step),
        })
        .to_vec();
    app.app.repos[0].head = Head::Unborn {
        name: local("main"),
    };
    app.app.repos[0].status.untracked = vec![".gitignore".into(), "README.md".into()];
    app
}

/// What the list of a workspace says.
fn listed(entries: &[(&str, &str, Option<&str>)]) -> hidegit_core::listed::List {
    let mut said = String::new();
    for (path, url, branch) in entries {
        said += &format!("[[repository]]\npath = '{path}'\nurl = '{url}'\n");
        if let Some(branch) = branch {
            said += &format!("branch = '{branch}'\n");
        }
    }
    hidegit_core::listed::List::parse(&said)
}

/// A workspace as it is right after it was cloned: a list, and none of what is in it.
pub fn missing() -> Hidegit {
    use hidegit_app::workspaces::WorkspaceMessage;

    let mut app = workspace();
    let root = PathBuf::from("/work/product");
    app.app.workspaces.clear();
    let found = hidegit_core::Workspace {
        root: root.clone(),
        members: Vec::new(),
        list: listed(&[
            ("api", "https://git.example.invalid/team/api.git", None),
            ("app", "https://git.example.invalid/team/app.git", None),
            (
                "site/docs",
                "git@git.example.invalid:team/docs.git",
                Some("next"),
            ),
            (
                "../infra",
                "https://git.example.invalid/team/infra.git",
                None,
            ),
            ("tools", "ext::sh -c tools", None),
        ]),
    };
    let found = WorkspaceMessage::Found {
        path: root,
        workspace: Ok(Some(found)),
    };
    let _ = app.update(found.into());
    app
}

/// The addresses, before all of them are cloned.
pub fn cloning() -> Hidegit {
    use hidegit_app::workspaces::making::MakingMessage;

    let mut app = missing();
    let _ = app.update(MakingMessage::AllAsked.into());
    app
}

/// Three repositories of a product on the same branch, with something changed in each.
pub fn task() -> Hidegit {
    let mut app = workspace();
    let target = app.app.repos[0].graph.commits[0].id;
    let change = |path: &str, status| hidegit_core::model::FileChange {
        path: path.into(),
        status,
    };
    let edited = |path: &str| change(path, ChangeStatus::Modified);
    let on_it = [
        (
            "api",
            WorktreeStatus {
                unstaged: vec![edited("src/session.rs"), edited("src/token.rs")],
                untracked: vec!["tests/login.rs".into()],
                ..WorktreeStatus::default()
            },
        ),
        (
            "app",
            WorktreeStatus {
                staged: vec![edited("src/screens/login.tsx")],
                unstaged: vec![edited("package.json")],
                ..WorktreeStatus::default()
            },
        ),
        ("docs", WorktreeStatus::default()),
    ];
    let workspace = &mut app.app.workspaces[0];
    for (name, status) in on_it {
        let path = PathBuf::from("/work/product").join(name);
        let member = workspace.members.iter_mut().find(|one| one.path == path);
        let member = member.expect("it is one of them");
        if let Some(Ok(summary)) = &mut member.summary {
            summary.head = Head::Branch {
                name: local("feature/login"),
                target,
            };
            summary.changes = status.change_count();
        }
        member.status = Some(status);
    }
    let doing = &mut workspace.doing;
    doing.draft.subject = "Sign in with a passkey".to_owned();
    let mut pull = pull_requests().app.repos[0].prs.items[0].clone();
    pull.head = "feature/login".to_owned();
    pull.number = 31;
    doing.pulls.insert("/work/product/docs".into(), pull);
    app
}

/// What a commit in two of them comes to.
pub fn task_commit() -> Hidegit {
    use hidegit_app::workspaces::tasks::TaskMessage;

    let mut app = task();
    let _ = app.update(TaskMessage::CommitAsked.into());
    app
}

/// The dialog that begins a task.
pub fn task_start() -> Hidegit {
    use hidegit_app::workspaces::tasks::TaskMessage;
    use hidegit_core::backend::Bases;

    let mut app = workspace();
    let _ = app.update(TaskMessage::StartAsked.into());
    let _ = app.update(TaskMessage::Named("feature/login".to_owned()).into());
    for name in [
        "api",
        "app",
        "docs",
        "infra",
        "site",
        "site-search",
        "worker",
        "",
    ] {
        let path = PathBuf::from("/work/product").join(name);
        let path = path.components().collect();
        let mut remotes = vec!["origin/main".to_owned(), "origin/next".to_owned()];
        if name == "api" {
            remotes.push("origin/feature/login".to_owned());
        }
        let bases = Bases {
            usual: Some("origin/main".to_owned()),
            locals: vec!["main".to_owned()],
            remotes,
        };
        let _ = app.update(TaskMessage::BasesRead(path, Ok(bases)).into());
    }
    for at in [0, 1] {
        let _ = app.update(TaskMessage::Joined(at, true).into());
    }
    app
}

/// A file of one of them, in place of the table.
pub fn task_file() -> Hidegit {
    use hidegit_app::state::{Section, StagingRow};
    use hidegit_app::workspaces::tasks::OpenFile;

    let mut app = task();
    let changed = changed();
    let file = match &changed.app.repos[0].detail {
        DetailPane::WorkingDirectory { unstaged, .. } => unstaged.files[0].clone(),
        other => panic!("the sample has its changes open: {other:?}"),
    };
    app.app.workspaces[0].doing.open = Some(OpenFile {
        member: "/work/product/api".into(),
        file: "src/session.rs".into(),
        row: StagingRow {
            section: Section::Unstaged,
            index: 0,
        },
        diff: Some(Ok(Some(file))),
    });
    app
}

/// Pull requests of a task: one there, one that can be opened, one that hideGit may not
/// open, and one that failed.
pub fn task_pulls() -> Hidegit {
    use hidegit_app::message::UiError;
    use hidegit_app::workspaces::pulls::{Proposal, Proposed, State};

    let mut app = task();
    app.app.forge.identity = pull_requests().app.forge.identity;
    let there = app.app.workspaces[0].doing.pulls.values().next();
    let there = there.expect("docs has one").clone();
    let row = |name: &str, state, ahead| Proposed {
        path: PathBuf::from("/work/product").join(name),
        name: name.to_owned(),
        is_chosen: true,
        repo: Some(RepoRef {
            host: "github.com".to_owned(),
            owner: "team".to_owned(),
            name: name.to_owned(),
        }),
        fork: None,
        into: Some("main".to_owned()),
        ahead,
        state,
        links: None,
    };
    let refused = "Resource not accessible by integration".to_owned();
    let taken = UiError::new("422: Validation failed", String::new());
    app.app.proposing = Some(Proposal {
        branch: "feature/login".to_owned(),
        title: "Sign in with a passkey".to_owned(),
        body: String::new(),
        is_linked: true,
        rows: vec![
            row("api", State::Ready, 1),
            row("app", State::InBrowser(refused), 0),
            row("docs", State::There(there), 0),
            row("worker", State::Failed(taken), 0),
        ],
    });
    app
}

/// What GitHub gives to type on its page.
pub fn device_code() -> hidegit_forge::DeviceCode {
    hidegit_forge::DeviceCode {
        user_code: "WDJB-MJHT".to_owned(),
        verification_uri: "https://github.com/login/device".to_owned(),
        expires_in: std::time::Duration::from_secs(900),
    }
}
