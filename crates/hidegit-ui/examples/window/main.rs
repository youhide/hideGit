//! The window over a made-up repository, for looking at a screen without Git.
//!
//! `cargo run -p hidegit-ui --features fixtures --example window` opens it.
//! Adding `-- --shot <folder>` writes a picture of each state in each theme
//! instead, or only of the states named after the folder, such as `history`.
//! `--try` draws one with the pointer and the keyboard at it, see `hands.rs`.

mod hands;

use std::ffi::OsString;
use std::fmt::Display;
use std::sync::Arc;

use gpui::{
    AnyWindowHandle, App, Bounds, Context, Entity, HeadlessAppContext, TitlebarOptions, Window,
    WindowBounds, WindowOptions, point, prelude::*, px, size,
};
use hidegit_app::Hidegit;
use hidegit_app::asking::Asking;
use hidegit_app::conflicts::{OnDisk, Version};
use hidegit_app::i18n::Catalogue;
use hidegit_app::keymap::Keymap;
use hidegit_app::message::{Message, RepoMessage, UiError};
use hidegit_app::state::{
    DetailPane, DiffMode, Offer, Operation, PrState, Prompt, PromptField, PromptKind, Selection,
    Toast,
};
use hidegit_core::ask::{Question, Wanted};
use hidegit_core::conflict::Resolution;
use hidegit_core::model::{ConflictKind, RepoState, Submodule, Worktree};
use hidegit_core::ops::CancelToken;
use hidegit_core::ops::ProgressUpdate;
use hidegit_core::ops::RebaseAction;
use hidegit_core::ops::{SearchField, SearchHit};
use hidegit_core::{AuthError, AuthProblem, GitError, SigningError, SigningProblem};
use hidegit_forge::DeviceCode;
use hidegit_ui::about::{self, About};
use hidegit_ui::bar::Bar;
use hidegit_ui::icons::Assets;
use hidegit_ui::keys;
use hidegit_ui::layers::settings::Settings;
use hidegit_ui::model::Model;
use hidegit_ui::sample;
use hidegit_ui::shell::Shell;
use hidegit_ui::theme::{Palette, Theme};

fn shell(state: Hidegit, window: &mut Window, cx: &mut App) -> Entity<Shell> {
    let model = cx.new(|cx| Model::fixed(state, cx));
    cx.new(|cx| Shell::new(model, window, cx))
}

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

fn in_portuguese(mut state: Hidegit) -> Hidegit {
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
    repo.submodules = vec![Submodule {
        name: "thing".to_owned(),
        path: "vendor/thing".into(),
        url: String::new(),
        branch: None,
        recorded: None,
        checked_out: None,
    }];
    repo.remotes[0].fetch_url = "https://github.com/youhide/hideGit".to_owned();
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
            "../../../../assets/generated/window-icon-256.png"
        )),
        version(include_bytes!("../../../../assets/generated/icon-512.png")),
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

/// A rebase with the first conflict decided and the last on screen.
fn resolved() -> Hidegit {
    let mut state = sample::conflicted();
    state.app.repos[0].state = RepoState::Rebasing;
    for message in [
        RepoMessage::ConflictResolved(0, Resolution::Theirs),
        RepoMessage::ConflictStepped(2),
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

fn confirming() -> Message {
    let paths = vec!["src/graph.rs".into(), "README.md".into()];
    Message::Repo(0, RepoMessage::DiscardRequested(paths))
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

fn signing_in() -> Message {
    Message::DeviceCodeIssued(Box::new(DeviceCode {
        user_code: "WDJB-MJHT".to_owned(),
        verification_uri: "https://github.com/login/device".to_owned(),
        expires_in: std::time::Duration::from_secs(900),
    }))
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
            PromptField::new("Description", "What it changes, and why"),
        ],
    }))
}

type Pose = fn(&mut Bar, &mut Window, &mut Context<Bar>);

/// Each state worth a picture: its name, the repository, and what is open.
fn states() -> Vec<(&'static str, Hidegit, Pose)> {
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
    under_way.app.repos[0].working = Some("Rebasing onto main".to_owned());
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
        ("pull-requests-stale", stale(), |bar, window, cx| {
            bar.open_branches(1, window, cx);
        }),
        ("signed-out", signed_out(), |bar, window, cx| {
            bar.open_branches(1, window, cx);
        }),
        ("planning", sample::planning(), |_, _, _| {}),
        ("planning-first", refused(), |_, _, _| {}),
        ("resolving", sample::conflicted(), |_, _, _| {}),
        ("resolving-decided", resolved(), |_, _, _| {}),
        ("resolving-changed", changed_on_disk(), |_, _, _| {}),
        ("whole-picture", whole_picture(), |_, _, _| {}),
        ("whole-deleted", whole_deleted(), |_, _, _| {}),
        ("whole-renamed", whole_renamed(), |_, _, _| {}),
        ("confirming", over(confirming()), |_, _, _| {}),
        ("confirming-files", over(confirming_files()), |_, _, _| {}),
        ("noting", noting(), |_, _, _| {}),
        ("not-updated", not_updated(), |_, _, _| {}),
        ("asking", over(asking()), |_, _, _| {}),
        ("password", over(password), |_, _, _| {}),
        ("new-server", over(new_server()), |_, _, _| {}),
        ("not-let-in", not_let_in(), |_, _, _| {}),
        ("signing-key", over(signing_key()), |_, _, _| {}),
        ("not-signed", not_signed(), |_, _, _| {}),
        ("rebasing-now", under_way, |_, _, _| {}),
        ("signing-in", over(signing_in()), |_, _, _| {}),
        ("palette", over(palette()), |_, _, _| {}),
        ("searching", over(searching()), |_, _, _| {}),
        ("shortcuts", over(Message::ShortcutsRequested), |_, _, _| {}),
        ("commit-menu", over(actions()), |_, _, _| {}),
        ("branches", sample::repository(), |bar, window, cx| {
            bar.open_branches(0, window, cx);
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

fn headless(palette: &Palette) -> HeadlessAppContext {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_platform::current_platform(true).text_system(),
        Arc::new(Assets),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        hidegit_ui::init(cx);
        cx.set_global(Theme::new(palette));
    });
    cx
}

fn shoot(folder: &std::path::Path, only: &[OsString]) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(folder)?;
    let wanted = |name: &str| only.is_empty() || only.iter().any(|one| one == name);
    for (theme, palette) in [
        ("dracula", &Palette::DRACULA),
        ("alucard", &Palette::ALUCARD),
    ] {
        for (name, state, pose) in states() {
            if !wanted(name) {
                continue;
            }
            let mut cx = headless(palette);
            let window = cx.open_window(size(px(1100.), px(560.)), |window, cx| {
                let shell = shell(state, window, cx);
                let bar = shell.read(cx).bar().clone();
                bar.update(cx, |bar, cx| pose(bar, window, cx));
                shell
            })?;
            cx.run_until_parked();
            cx.capture_screenshot(window.into())?
                .save(folder.join(format!("window-{name}-{theme}.png")))?;
        }
        for (section, name) in ["appearance", "tools", "window", "alerts", "diagnostics"]
            .into_iter()
            .enumerate()
        {
            if !wanted(name) {
                continue;
            }
            let mut cx = headless(palette);
            let window = cx.open_window(size(px(760.), px(560.)), |window, cx| {
                let mut state = sample::changed();
                state.app.alerts.quiet_hours.enabled = true;
                let model = cx.new(|cx| Model::fixed(state, cx));
                cx.new(|cx| {
                    let mut settings = Settings::new(model, window, cx);
                    settings.show(section, cx);
                    settings
                })
            })?;
            cx.run_until_parked();
            cx.capture_screenshot(window.into())?
                .save(folder.join(format!("settings-{name}-{theme}.png")))?;
        }
        for (name, state) in [
            ("about", sample::changed()),
            ("about-pt", in_portuguese(sample::changed())),
        ] {
            if !wanted(name) {
                continue;
            }
            let mut cx = headless(palette);
            let (width, height) = about::SIZE;
            let window = cx.open_window(size(px(width), px(height)), |window, cx| {
                let model = cx.new(|cx| Model::fixed(state, cx));
                let licences = Some("LICENSES.txt".to_owned());
                cx.new(|cx| About::new(model, licences, window, cx))
            })?;
            cx.run_until_parked();
            cx.capture_screenshot(window.into())?
                .save(folder.join(format!("window-{name}-{theme}.png")))?;
        }
    }
    Ok(())
}

/// One state in one theme, with the steps of `hands.rs`.
fn touch(asked: impl Iterator<Item = String>) -> Result<(), Box<dyn std::error::Error>> {
    let mut asked: Vec<String> = asked.collect();
    if asked.len() < 2 {
        let names: Vec<_> = states().into_iter().map(|(name, ..)| name).collect();
        println!("{}\nsettings-0 … settings-4\nabout", names.join("\n"));
        return Ok(());
    }
    let (folder, name) = (asked.remove(0), asked.remove(0));
    std::fs::create_dir_all(&folder)?;
    let settings = hands::Settings::take(&mut asked)?;
    let palette = match settings.theme.as_str() {
        "alucard" => &Palette::ALUCARD,
        _ => &Palette::DRACULA,
    };
    let mut cx = headless(palette);
    cx.update(|cx| keys::bind(&Keymap::default(), cx));
    let (width, height) = settings.size;
    let size = size(px(width), px(height));
    let window: AnyWindowHandle = if let Some(section) = name.strip_prefix("settings-") {
        let section = section.parse()?;
        let mut state = sample::changed();
        state.app.alerts.quiet_hours.enabled = true;
        settings.apply(&mut state);
        let open = cx.open_window(size, |window, cx| {
            let model = cx.new(|cx| Model::fixed(state, cx));
            cx.new(|cx| {
                let mut settings = Settings::new(model, window, cx);
                settings.show(section, cx);
                settings
            })
        });
        open?.into()
    } else if name == "about" {
        let mut state = sample::changed();
        settings.apply(&mut state);
        let open = cx.open_window(size, |window, cx| {
            let model = cx.new(|cx| Model::fixed(state, cx));
            let licences = Some("LICENSES.txt".to_owned());
            cx.new(|cx| About::new(model, licences, window, cx))
        });
        open?.into()
    } else {
        let mut all = states().into_iter();
        let found = all.find(|(one, ..)| *one == name);
        let (_, mut state, pose) = found.ok_or("there is no such state")?;
        settings.apply(&mut state);
        let open = cx.open_window(size, |window, cx| {
            let shell = shell(state, window, cx);
            let bar = shell.read(cx).bar().clone();
            bar.update(cx, |bar, cx| pose(bar, window, cx));
            shell
        });
        open?.into()
    };
    let mut hands = hands::Hands {
        cx: &mut cx,
        window,
        folder: folder.as_ref(),
    };
    hands.follow(&settings, &asked)
}

fn main() {
    let mut args = std::env::args_os().skip(1).peekable();
    if args.next_if(|arg| arg == "--try").is_some() {
        let asked = args.map(|arg| arg.to_string_lossy().into_owned());
        if let Err(error) = touch(asked) {
            eprintln!("could not try it: {error}");
            std::process::exit(1);
        }
        return;
    }
    if args.next().is_some_and(|arg| arg == "--shot") {
        let folder = args.next().unwrap_or_else(|| ".".into());
        if let Err(error) = shoot(folder.as_ref(), &args.collect::<Vec<_>>()) {
            eprintln!("could not draw the window: {error}");
            std::process::exit(1);
        }
        return;
    }

    gpui_platform::application()
        .with_assets(Assets)
        .run(|cx: &mut App| {
            hidegit_ui::init(cx);
            cx.set_reduce_motion(false);
            cx.set_global(Theme::new(&Palette::DRACULA));
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            let bounds = Bounds::centered(None, size(px(1100.), px(720.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("hideGit".into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(18.), px(19.))),
                    }),
                    ..Default::default()
                },
                |window, cx| shell(sample::changed(), window, cx),
            )
            .detach();
            cx.activate(true);
        });
}
