//! Every screen worth looking at, in the state it is worth it in. The pictures are drawn
//! from these, and the rules that hold for all screens are tried on them.

use std::fmt::Display;
use std::sync::Arc;

use gpui::{Context, Window};
use hidegit_app::Hidegit;
use hidegit_app::asking::Asking;
use hidegit_app::conflicts::{OnDisk, Version};
use hidegit_app::i18n::Catalogue;
use hidegit_app::message::{Message, RepoMessage, UiError};
use hidegit_app::state::{
    DetailPane, DiffMode, Offer, Operation, PrState, Prompt, PromptField, PromptKind, Selection,
    Toast,
};
use hidegit_app::working::{Kind, Work};
use hidegit_core::ask::{Question, Wanted};
use hidegit_core::conflict::Resolution;
use hidegit_core::model::{ConflictKind, RepoState, Submodule, Worktree};
use hidegit_core::ops::{CancelToken, ProgressUpdate, RebaseAction, SearchField, SearchHit};
use hidegit_core::{AuthError, AuthProblem, GitError, SigningError, SigningProblem};

use crate::bar::Bar;
use crate::sample;

/// The window with one of its layers up.
fn over(message: Message) -> Hidegit {
    let mut state = sample::history(2_000);
    let _ = state.update(message);
    if let Some(palette) = &mut state.app.palette {
        palette.selected = 3;
    }
    let repo = &mut state.app.repos[0];
    if let Some(search) = &mut repo.search {
        "graph".clone_into(&mut search.query);
        let commits = repo.graph.commits.iter().take(9);
        let hits = commits.cloned().map(|commit| SearchHit {
            commit,
            field: SearchField::Summary,
        });
        search.results.hits = hits.collect();
    }
    state
}

/// The same while a merge is not finished, when much of it is off.
fn merging_with(message: Message) -> Hidegit {
    let mut state = sample::history(2_000);
    state.app.repos[0].state = RepoState::Merging;
    let _ = state.update(message);
    state
}

pub fn in_portuguese(mut state: Hidegit) -> Hidegit {
    state.app.text = Catalogue::for_locale("pt-BR");
    state
}

/// With every list the branch selector can have.
fn with_everything() -> Hidegit {
    let mut state = in_portuguese(sample::repository());
    let repo = &mut state.app.repos[0];
    let here = Worktree {
        path: "/home/someone/hideGit".into(),
        head: Some(repo.head.clone()),
        is_current: true,
        is_main: true,
        locked: None,
        prunable: false,
    };
    repo.worktrees = vec![here.clone(), here];
    let commits = &repo.graph.commits;
    let (one, other) = (Some(commits[0].id), Some(commits[1].id));
    let submodule = |name: &str, checked_out| Submodule {
        name: name.to_owned(),
        path: format!("vendor/{name}").into(),
        url: String::new(),
        branch: None,
        recorded: one,
        checked_out,
    };
    repo.submodules = vec![
        submodule("api", None),
        submodule("app", other),
        submodule("docs", one),
    ];
    repo.remotes[0].fetch_url = "https://github.com/youhide/hideGit".to_owned();
    state
}

/// More branches than the selector has room for.
fn with_many_branches() -> Hidegit {
    let mut state = sample::repository();
    let locals = &mut state.app.repos[0].refs.locals;
    let main = locals[1].clone();
    locals.extend((1..=30).map(|at| {
        let mut branch = main.clone();
        branch.name.short = format!("fix/{at}");
        branch.name.full = format!("refs/heads/fix/{at}");
        branch
    }));
    state
}

/// A commit with more to say and more files than there is room for.
fn large() -> Hidegit {
    let mut state = sample::commit();
    if let DetailPane::Commit { detail, .. } = &mut state.app.repos[0].detail {
        let body = detail.commit.body.take().unwrap_or_default();
        detail.commit.body = Some(vec![body; 6].join("\n\n"));
        let file = detail.changes[2].clone();
        detail.changes.extend((1..40).map(|nth| {
            let mut file = file.clone();
            file.path = format!("docs/graph/lanes/{nth}.md").into();
            file
        }));
    }
    state
}

fn failed() -> Hidegit {
    let mut state = sample::commit();
    let details = "fatal: bad object 41c2f0a\nerror: the pack is cut short\n".repeat(30);
    let error = UiError::new("The commit could not be read", details);
    state.app.repos[0].detail = DetailPane::Failed(error);
    state
}

fn whole_picture() -> Hidegit {
    let version = |bytes: &'static [u8]| {
        Some(Version::File {
            bytes: bytes.len() as u64,
            picture: Some(Arc::new(bytes.to_vec())),
        })
    };
    let sides = [
        version(include_bytes!(
            "../../../assets/generated/window-icon-256.png"
        )),
        version(include_bytes!("../../../assets/generated/icon-512.png")),
    ];
    let kind = ConflictKind::BothModified;
    sample::whole("assets/icon.png", kind, sides, OnDisk::Ready)
}

/// In a rebase, where the two sides are not who one would think.
fn whole_deleted() -> Hidegit {
    let theirs = Version::File {
        bytes: 18_400,
        picture: None,
    };
    let kind = ConflictKind::DeletedByUs;
    let sides = [None, Some(theirs)];
    let mut state = sample::whole("docs/plan.pdf", kind, sides, OnDisk::Ready);
    state.app.repos[0].state = RepoState::Rebasing;
    state
}

fn whole_renamed() -> Hidegit {
    let kind = ConflictKind::AddedByUs;
    let sides = [Some(Version::Marked), None];
    sample::whole("src/lanes.rs", kind, sides, OnDisk::Parts)
}

/// The file was edited elsewhere after it was read.
fn changed_on_disk() -> Hidegit {
    let mut state = sample::conflicted();
    if let Some(open) = &mut state.app.repos[0].resolver {
        open.changed = true;
    }
    state
}

/// A rebase with every conflict decided and the last on screen.
fn resolved() -> Hidegit {
    let mut state = sample::conflicted();
    state.app.repos[0].state = RepoState::Rebasing;
    for message in [
        RepoMessage::ConflictResolved(0, Resolution::Theirs),
        RepoMessage::ConflictResolved(1, Resolution::Theirs),
        RepoMessage::ConflictResolved(2, Resolution::Both),
    ] {
        let _ = state.update(Message::Repo(0, message));
    }
    state
}

fn signed_out() -> Hidegit {
    let mut state = sample::repository();
    state.app.repos[0].prs.items.clear();
    state
}

/// The last poll failed.
fn stale() -> Hidegit {
    let mut state = sample::pull_requests();
    let why = "The network is unreachable.".to_owned();
    state.app.repos[0].prs.state = PrState::Stale(why);
    state
}

/// A plan Git would refuse.
fn refused() -> Hidegit {
    let mut state = sample::planning();
    let squash = RepoMessage::PlanActionChosen(0, RebaseAction::Squash);
    let _ = state.update(Message::Repo(0, squash));
    state
}

fn palette() -> Message {
    Message::PaletteRequested
}

fn searching() -> Message {
    Message::Repo(0, RepoMessage::SearchRequested)
}

fn actions() -> Message {
    let commit = sample::history(10).app.repos[0].graph.commits[0].id;
    Message::Repo(0, RepoMessage::CommitActionsRequested(commit))
}

fn dropping() -> Message {
    let [source, target] = ["main", "feature/graph"].map(str::to_owned);
    Message::Repo(0, RepoMessage::BranchDropped { source, target })
}

fn confirming() -> Message {
    let paths = vec!["src/graph.rs".into(), "README.md".into()];
    Message::Repo(0, RepoMessage::DiscardRequested(paths))
}

/// A question about what loses nothing.
fn picking_a_merge() -> Message {
    let merge = sample::history(10).app.repos[0].graph.commits[0].id;
    Message::Repo(0, RepoMessage::CherryPickRequested(merge))
}

/// New files go with it, and Git has none of them.
fn deleting(paths: &[&str]) -> Hidegit {
    let mut state = sample::changed();
    let untracked = &mut state.app.repos[0].status.untracked;
    untracked.insert(0, "docs/drafts/".into());
    let paths = paths.iter().map(Into::into).collect();
    let _ = state.update(Message::Repo(0, RepoMessage::DiscardRequested(paths)));
    state
}

/// The longest question there is: it names files, and some have long names.
fn confirming_files() -> Message {
    let to = sample::history(10).app.repos[0].graph.commits[0].id;
    let files = [
        ".env",
        "config/local/database.production.yml",
        "crates/hidegit-ui/src/a_folder_with_a_long_name/generated_bindings_for_the_platform.rs",
        "notes/2026/december/what to say on Monday.md",
        "target",
        "one more",
        "and another",
    ];
    let files = files.map(Into::into).to_vec();
    Message::Repo(0, RepoMessage::HardResetFound { to, files })
}

/// What there is to say when nothing failed.
fn noting() -> Hidegit {
    let mut state = sample::history(2_000);
    let (title, body) = ("toast.autostash.title", "toast.autostash.body");
    state.app.note(title, body, &[]);
    let (title, body) = ("toast.update.found.title", "toast.update.found.body");
    let values: [(&str, &dyn Display); 2] = [("version", &"1.1.0"), ("current", &"1.0.0")];
    let note = state.app.note(title, body, &values);
    let page = Offer::Page("https://example.invalid".to_owned());
    note.offers = vec![page, Offer::Install];
    state
}

/// A push that failed while a question is up.
fn failed_meanwhile() -> Hidegit {
    let mut state = not_let_in();
    let _ = state.update(confirming());
    state
}

/// An update that did not arrive, with as many buttons as a toast can have.
fn not_updated() -> Hidegit {
    let mut state = in_portuguese(sample::history(2_000));
    let (title, body) = ("toast.update.failed.title", "toast.update.failed.body");
    state.app.complain(title, body, &[]);
    if let Some(toast) = state.app.toasts.last_mut() {
        "the network is unreachable".clone_into(&mut toast.details);
        let page = Offer::Page("https://example.invalid".to_owned());
        toast.offers = vec![page, Offer::Retry];
    }
    state
}

/// What Git or `ssh` wants to know. Nobody waits for the answer.
fn wants_to_know(wanted: Wanted, said: &str, again: bool) -> Message {
    let question = Question {
        wanted,
        said: said.to_owned(),
        again,
    };
    let operation = "Pushing feature/graph to origin".to_owned();
    Message::Asked(Box::new(Asking::new(1, operation, question).0))
}

fn new_server() -> Message {
    let fingerprint = "SHA256:p2QAMXNIC1TJYWeIOttrVc98/R1BUFWu3/LiyKgUfQM".to_owned();
    let said = "The authenticity of host 'git.example.org (203.0.113.7)' can't be established.\n\
                ED25519 key fingerprint is SHA256:p2QAMXNIC1TJYWeIOttrVc98/R1BUFWu3/LiyKgUfQM.\n\
                This key is not known by any other names.\n\
                Are you sure you want to continue connecting (yes/no/[fingerprint])?";
    wants_to_know(Wanted::Trust { fingerprint }, said, false)
}

/// Remotes that let nobody in, and a push that was refused.
fn not_let_in() -> Hidegit {
    let mut state = sample::history(2_000);
    state.app.toast(&UiError::from(GitError::Auth(AuthError {
        problem: AuthProblem::KeyRefused,
        remote: "origin".to_owned(),
        said: "git@example.org: Permission denied (publickey).\n\
               fatal: Could not read from remote repository."
            .to_owned(),
    })));
    state.app.toast(&UiError::from(GitError::LeaseRefused {
        said: "! [rejected] main -> main (stale info)\nerror: failed to push some refs".to_owned(),
    }));
    state
}

/// The key that signs is locked, and is asked about like that of a server.
fn signing_key() -> Message {
    let question = Question {
        wanted: Wanted::Passphrase,
        said: "Enter passphrase for \"/home/ana/.ssh/signing\":".to_owned(),
        again: false,
    };
    Message::Asked(Box::new(
        Asking::new(1, "Committing".to_owned(), question).0,
    ))
}

/// A commit whose message is still in its box, because it could not be signed.
fn not_signed() -> Hidegit {
    let mut state = sample::changed();
    state.app.repos[0].draft.subject = "Reserve a lane for a branch".to_owned();
    state
        .app
        .toast(&UiError::from(GitError::Signing(SigningError {
            problem: SigningProblem::NoKey,
            said: "error: Load key \"/home/ana/.ssh/signing\": No such file or directory\n\
               fatal: failed to write commit object"
                .to_owned(),
        })));
    state
}

fn asking() -> Message {
    let head = "feature/graph".to_owned();
    let base = "main".to_owned();
    Message::PromptRequested(Box::new(Prompt {
        kind: PromptKind::NewPullRequest { head, base },
        title: "Open a pull request from feature/graph into main".to_owned(),
        confirm_label: "Create".to_owned(),
        fields: vec![
            PromptField::prefilled("Title", "Draw merges without crossing lanes"),
            PromptField::new("Description (optional)", "What it changes, and why"),
        ],
    }))
}

/// What is opened from the bar.
pub type Pose = fn(&mut Bar, &mut Window, &mut Context<Bar>);

/// Its name, the repository in it, and what is open.
pub type Screen = (&'static str, Hidegit, Pose);

pub fn all() -> Vec<Screen> {
    let mut pushing = sample::repository();
    pushing.app.repos[0].pending = Some(Operation {
        id: 1,
        label: "Pushing to origin".to_owned(),
        cancel: CancelToken::new(),
        progress: Some(ProgressUpdate {
            phase: "Writing objects".to_owned(),
            done: 6,
            total: Some(10),
        }),
    });
    let mut under_way = sample::repository();
    under_way.app.repos[0].work = Some(Work::noticed(Kind::Write, "Rebasing onto main"));
    let mut switching = sample::repository();
    let work = Work::switching("feature/search", &switching.app.text);
    switching.app.repos[0].work = Some(work);
    let mut committing = sample::changed();
    committing.app.repos[0].draft.subject = "Read the whole answer".to_owned();
    committing.app.repos[0].work = Some(Work::noticed(Kind::Commit, "Committing"));
    let mut history = sample::history(2_000);
    let repo = &mut history.app.repos[0];
    repo.selection = Some(Selection::Commit(repo.graph.commits[3].id));
    let mut deep = sample::history(2_000);
    deep.app.layout.widen_history(true);
    let graph = &mut deep.app.repos[0].graph;
    graph.scroll = 280.5;
    deep.app.repos[0].selection = Some(Selection::Commit(graph.commits[284].id));
    let mut narrow = sample::history(2_000);
    let graph = &mut narrow.app.repos[0].graph;
    graph.scroll = 300.0;
    narrow.app.repos[0].selection = Some(Selection::Commit(graph.commits[302].id));
    let mut wide = sample::history(2_000);
    wide.app.layout.widen_history(true);
    wide.app.text = Catalogue::for_locale("pt-BR");
    let mut merging = sample::changed();
    merging.app.repos[0].state = RepoState::Rebasing;
    merging.app.toasts = vec![Toast {
        id: 1,
        summary: "Push was refused by origin".to_owned(),
        advice: String::new(),
        details: "! [rejected] main -> main (fetch first)\nerror: failed to push some refs"
            .to_owned(),
        is_note: false,
        offers: Vec::new(),
    }];
    let mut welcome = sample::repository();
    welcome.app.repos.clear();
    welcome.app.active = None;
    let mut portuguese = sample::changed();
    portuguese.app.text = Catalogue::for_locale("pt-BR");
    let mut picked = sample::changed();
    if let DetailPane::WorkingDirectory { lines, .. } = &mut picked.app.repos[0].detail {
        lines.extend([(0, 2), (0, 3)]);
    }
    let mut beside = sample::commit();
    beside.app.repos[0].diff_mode = DiffMode::SideBySide;
    let said = "Password for 'https://git.example.org':";
    let password = wants_to_know(Wanted::Password, said, true);
    let mut binary = sample::commit();
    if let DetailPane::Commit { file, .. } = &mut binary.app.repos[0].detail {
        *file = 3;
    }
    vec![
        ("commit", sample::commit(), |_, _, _| {}),
        ("commit-large", large(), |_, _, _| {}),
        ("side-by-side", beside, |_, _, _| {}),
        ("binary", binary, |_, _, _| {}),
        ("untracked", sample::untracked(), |_, _, _| {}),
        ("picture", sample::picture(false), |_, _, _| {}),
        ("picture-added", sample::picture(true), |_, _, _| {}),
        ("picked", picked, |_, _, _| {}),
        ("blame", sample::blamed(), |_, _, _| {}),
        ("pull-request", sample::pull_requests(), |_, _, _| {}),
        (
            "pull-requests",
            sample::pull_requests(),
            |bar, window, cx| {
                bar.open_branches(1, window, cx);
            },
        ),
        ("pull-requests-fork", sample::fork(), |bar, window, cx| {
            bar.open_branches(1, window, cx);
        }),
        ("whitespace", sample::abridged(), |_, _, _| {}),
        ("pull-requests-stale", stale(), |bar, window, cx| {
            bar.open_branches(1, window, cx);
        }),
        ("signed-out", signed_out(), |bar, window, cx| {
            bar.open_branches(1, window, cx);
        }),
        ("switching", switching, |_, _, _| {}),
        ("committing", committing, |_, _, _| {}),
        ("planning", sample::planning(), |_, _, _| {}),
        ("planning-first", refused(), |_, _, _| {}),
        ("resolving", sample::conflicted(), |_, _, _| {}),
        ("resolving-decided", resolved(), |_, _, _| {}),
        ("resolving-changed", changed_on_disk(), |_, _, _| {}),
        ("whole-picture", whole_picture(), |_, _, _| {}),
        ("whole-deleted", whole_deleted(), |_, _, _| {}),
        ("whole-renamed", whole_renamed(), |_, _, _| {}),
        ("confirming", over(confirming()), |_, _, _| {}),
        ("deleting", deleting(&["notes.txt"]), |_, _, _| {}),
        (
            "deleting-some",
            deleting(&["docs/drafts/", "notes.txt", "src/graph.rs"]),
            |_, _, _| {},
        ),
        ("confirming-files", over(confirming_files()), |_, _, _| {}),
        ("confirming-merge", over(picking_a_merge()), |_, _, _| {}),
        ("confirming-failed", failed_meanwhile(), |_, _, _| {}),
        ("noting", noting(), |_, _, _| {}),
        ("not-updated", not_updated(), |_, _, _| {}),
        ("asking", over(asking()), |_, _, _| {}),
        ("password", over(password), |_, _, _| {}),
        ("new-server", over(new_server()), |_, _, _| {}),
        ("not-let-in", not_let_in(), |_, _, _| {}),
        ("signing-key", over(signing_key()), |_, _, _| {}),
        ("not-signed", not_signed(), |_, _, _| {}),
        ("rebasing-now", under_way, |_, _, _| {}),
        ("palette", over(palette()), |_, _, _| {}),
        ("searching", over(searching()), |_, _, _| {}),
        ("reflog", sample::reflog(false), |_, _, _| {}),
        (
            "reflog-lost",
            in_portuguese(sample::reflog(true)),
            |_, _, _| {},
        ),
        ("shortcuts", over(Message::ShortcutsRequested), |_, _, _| {}),
        ("commit-menu", over(actions()), |_, _, _| {}),
        ("commit-menu-off", merging_with(actions()), |_, _, _| {}),
        ("drop-off", merging_with(dropping()), |_, _, _| {}),
        ("branches", sample::repository(), |bar, window, cx| {
            bar.open_branches(0, window, cx);
        }),
        ("branches-many", with_many_branches(), |bar, window, cx| {
            bar.open_branches(0, window, cx);
        }),
        ("submodules", with_everything(), |bar, window, cx| {
            bar.open_branches(6, window, cx);
        }),
        (
            "tags",
            in_portuguese(sample::repository()),
            |bar, window, cx| {
                bar.open_branches(2, window, cx);
            },
        ),
        (
            "stashes",
            in_portuguese(sample::changed()),
            |bar, window, cx| {
                bar.open_branches(3, window, cx);
            },
        ),
        ("remotes", with_everything(), |bar, window, cx| {
            bar.open_branches(4, window, cx);
        }),
        ("failed", failed(), |_, _, _| {}),
        ("repositories", sample::repository(), |bar, window, cx| {
            bar.open_repositories(window, cx);
        }),
        ("sync", portuguese, |bar, window, cx| {
            bar.open_sync(window, cx);
        }),
        ("sync-off", unpublished(), |bar, window, cx| {
            bar.open_sync(window, cx);
        }),
        (
            "branches-busy",
            in_portuguese(sample::conflicted()),
            |bar, window, cx| {
                bar.open_branches(0, window, cx);
            },
        ),
        ("pushing", pushing, |_, _, _| {}),
        ("changes", sample::changed(), |_, _, _| {}),
        ("next", sample::repository(), |_, _, _| {}),
        ("workspace", sample::workspace(), |_, _, _| {}),
        (
            "workspace-pt",
            in_portuguese(sample::workspace()),
            |_, _, _| {},
        ),
        (
            "workspace-pulling",
            sample::workspace_round(false),
            |_, _, _| {},
        ),
        (
            "workspace-pulled",
            sample::workspace_round(true),
            |_, _, _| {},
        ),
        (
            "workspace-pulled-pt",
            in_portuguese(sample::workspace_round(true)),
            |_, _, _| {},
        ),
        ("areas", sample::monorepo(), |_, _, _| {}),
        ("areas-pt", in_portuguese(sample::monorepo()), |_, _, _| {}),
        ("areas-history", sample::area_history(true), |_, _, _| {}),
        ("gathering", sample::gathering(), |_, _, _| {}),
        (
            "gathering-nothing",
            in_portuguese(sample::gathering_nothing()),
            |_, _, _| {},
        ),
        (
            "gathering-pt",
            in_portuguese(sample::gathering()),
            |_, _, _| {},
        ),
        ("arriving", sample::arriving(), |_, _, _| {}),
        ("missing", sample::missing(), |_, _, _| {}),
        ("missing-pt", in_portuguese(sample::missing()), |_, _, _| {}),
        ("cloning", sample::cloning(), |_, _, _| {}),
        ("task", sample::task(), |_, _, _| {}),
        ("task-pt", in_portuguese(sample::task()), |_, _, _| {}),
        ("task-start", sample::task_start(), |_, _, _| {}),
        ("task-commit", sample::task_commit(), |_, _, _| {}),
        ("task-file", sample::task_file(), |_, _, _| {}),
        ("task-pulls", sample::task_pulls(), |_, _, _| {}),
        (
            "task-pulls-pt",
            in_portuguese(sample::task_pulls()),
            |_, _, _| {},
        ),
        ("workspace-list", sample::workspace(), |bar, window, cx| {
            bar.open_repositories(window, cx);
        }),
        ("repositories-many", sample::crowded(), |bar, window, cx| {
            bar.open_repositories(window, cx);
        }),
        (
            "repositories-many-pt",
            in_portuguese(sample::crowded()),
            |bar, window, cx| {
                bar.open_repositories(window, cx);
            },
        ),
        ("committed", sample::committed(), |_, _, _| {}),
        ("history", history, |_, _, _| {}),
        ("history-wide", wide, |_, _, _| {}),
        ("history-deep", deep, |_, _, _| {}),
        ("history-folded", narrow, |_, _, _| {}),
        ("rebasing", merging, |_, _, _| {}),
        ("welcome", welcome, |_, _, _| {}),
    ]
}

/// A branch that no remote has, where the menu says why half of it is off.
fn unpublished() -> Hidegit {
    let mut state = in_portuguese(sample::repository());
    for branch in &mut state.app.repos[0].refs.locals {
        branch.upstream = None;
    }
    state
}

#[cfg(test)]
mod tests;
