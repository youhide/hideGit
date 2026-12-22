//! A workspace of real repositories: found, summed up, fetched and pulled.

use std::path::PathBuf;

use futures::StreamExt as _;
use hidegit_app::message::RepoMessage;
use hidegit_app::task::Item;
use hidegit_app::workspaces::making::{From, MakingMessage};
use hidegit_app::workspaces::rounds::{Action, Step, Tally};
use hidegit_app::workspaces::tasks::TaskMessage;
use hidegit_app::workspaces::{Need, Totals, WorkspaceMessage};
use hidegit_app::{Hidegit, Message, Task};
use hidegit_core::fixture::{Fixture, Repo, fixture};
use hidegit_core::ops::{Done, LeftAlone};
use hidegit_core::watch::Change;

/// Runs a task and everything that follows from it.
fn settle(app: &mut Hidegit, task: Task<Message>) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut tasks = vec![task];
    while let Some(task) = tasks.pop() {
        let Some(mut messages) = task.into_stream() else {
            continue;
        };
        while let Some(item) = runtime.block_on(messages.next()) {
            if let Item::Message(message) = item {
                tasks.push(app.update(message));
            }
        }
    }
}

#[test]
fn a_real_one_is_found_from_the_outside_and_from_a_member() {
    let around = fixture().edit(".gitignore", "/api/\n/app/\n", "Ignore them");
    let repo: Repo = ["api", "app"]
        .into_iter()
        .fold(around, Fixture::with_member)
        .build();
    std::fs::write(repo.path().join("app/new.txt"), "new\n").unwrap();
    std::fs::write(repo.path().join("api/.git/HEAD"), "nonsense").unwrap();

    for start in [repo.path().to_path_buf(), repo.path().join("app")] {
        let mut app = Hidegit::default();
        app.app.recents = vec![repo.path().to_path_buf()];
        open_for_real(&mut app, start);
        let [workspace] = &app.app.workspaces[..] else {
            panic!("one of them");
        };
        let read = |at: usize| workspace.members[at].summary.clone().unwrap();
        assert!(read(0).is_err(), "and says why in its row");
        assert_eq!(read(1).unwrap().changes, 1);
        assert!(matches!(&workspace.root.summary, Some(Ok(_))));
    }
}

/// A product whose members follow a remote each, which is a commit ahead of `api`
/// and `app`. `app` has a change of its own.
fn followed() -> Repo {
    let around = fixture().edit(".gitignore", "/api/\n/app/\n/docs/\n", "Ignore them");
    let all = ["api", "app", "docs"].into_iter();
    let repo = all.fold(around, Fixture::with_member).build();
    for name in ["api", "app", "docs"] {
        let member = repo.path().join(name);
        let remote = repo.path().join(format!(".git/{name}.git"));
        let (from, to) = (member.to_str().unwrap(), remote.to_str().unwrap());
        Repo::git_in(repo.path(), ["clone", "--quiet", "--bare", from, to]);
        Repo::git_in(&member, ["remote", "add", "origin", to]);
        Repo::git_in(&member, ["fetch", "--quiet", "origin"]);
        Repo::git_in(
            &member,
            ["branch", "--quiet", "--set-upstream-to=origin/main"],
        );
        if name != "docs" {
            let ahead = ["commit", "--quiet", "--allow-empty", "--message", "Theirs"];
            Repo::git_in(&member, ahead);
            Repo::git_in(&member, ["push", "--quiet", "origin", "main"]);
            Repo::git_in(&member, ["reset", "--quiet", "--hard", "HEAD~1"]);
            Repo::git_in(&member, ["update-ref", "refs/remotes/origin/main", "HEAD"]);
        }
    }
    std::fs::write(repo.path().join("app/new.txt"), "new\n").unwrap();
    repo
}

fn open_for_real(app: &mut Hidegit, path: PathBuf) {
    let open = app.update(Message::OpenRepository(path));
    settle(app, open);
    assert!(app.app.toasts.is_empty(), "{:?}", app.app.toasts);
}

#[test]
fn all_are_pulled_and_what_is_not_simple_is_left_with_the_reason() {
    let repo = followed();
    let mut app = Hidegit::default();
    open_for_real(&mut app, repo.path().join("api"));
    open_for_real(&mut app, repo.path().to_path_buf());
    let index = app.app.active;
    assert!(
        app.app.overview_shown().is_some(),
        "it opens on its overview"
    );

    let task = app.update(WorkspaceMessage::Begun(Action::Fetch).into());
    let api = &app.app.repos[0];
    assert!(api.pending.is_some(), "nothing else can be begun in it");
    settle(&mut app, task);
    let count = |app: &Hidegit, need| Totals::of(&app.app, &app.app.workspaces[0]).count(need);
    assert_eq!(count(&app, Need::Pull), 2);

    let task = app.update(WorkspaceMessage::Begun(Action::Pull).into());
    settle(&mut app, task);
    let workspace = &app.app.workspaces[0];
    let steps: Vec<_> = workspace
        .members
        .iter()
        .map(|one| one.step.clone())
        .collect();
    let ended = |done| Some(Step::Ended(Ok(done)));
    let left = Done::Left(LeftAlone::Changed(1));
    assert_eq!(
        steps,
        [ended(Done::Pulled(1)), ended(left), ended(Done::UpToDate)]
    );
    assert_eq!(workspace.root.step, None, "it has no remote");
    let wanted = Tally {
        all: 3,
        over: 3,
        done: 1,
        left: 1,
        failed: 0,
        ..Tally::default()
    };
    assert_eq!(workspace.tally(), wanted);
    assert_eq!(count(&app, Need::Pull), 1, "read again, open or not");
    assert!(app.app.repos[0].pending.is_none() && app.app.active == index);

    let _ = app.update(WorkspaceMessage::Dismissed.into());
    assert!(app.app.workspaces[0].round.is_none());
}

#[test]
fn one_that_is_busy_or_fails_or_waits_does_not_hold_the_others_up() {
    let repo = followed();
    let mut app = Hidegit::default();
    open_for_real(&mut app, repo.path().join("api"));
    open_for_real(&mut app, repo.path().to_path_buf());
    let id = 1_000;
    app.app.repos[0].pending = Some(hidegit_app::state::Operation {
        id,
        label: "Pushing".to_owned(),
        cancel: Default::default(),
        progress: None,
    });
    std::fs::remove_dir_all(repo.path().join(".git/app.git")).unwrap();
    let task = app.update(WorkspaceMessage::Begun(Action::Fetch).into());
    settle(&mut app, task);
    let workspace = &app.app.workspaces[0];
    let step = |at: usize| workspace.members[at].step.clone().unwrap();
    assert_eq!(step(0), Step::Busy);
    assert_eq!(app.app.repos[0].pending.as_ref().unwrap().id, id);
    assert!(matches!(step(1), Step::Ended(Err(_))));
    let fetched = Done::Fetched;
    assert_eq!(step(2), Step::Ended(Ok(fetched)));
    assert!(app.app.toasts.is_empty(), "its row says it");

    // Stopped before any had its turn.
    app.app.repos[0].pending = None;
    let task = app.update(WorkspaceMessage::Begun(Action::Fetch).into());
    let _ = app.update(WorkspaceMessage::Stopped.into());
    settle(&mut app, task);
    let workspace = &app.app.workspaces[0];
    let tally = workspace.tally();
    assert_eq!((tally.cancelled, tally.failed), (3, 0));
    assert!(!workspace.is_under_way());
}

fn say(app: &mut Hidegit, message: MakingMessage) {
    let task = app.update(message.into());
    settle(app, task);
}

fn typed(app: &mut Hidegit, from: &std::path::Path) {
    let url = from.display().to_string();
    say(app, MakingMessage::Typed(url));
    say(app, MakingMessage::Added);
}

/// A repository in a folder of that name.
fn named(folder: &std::path::Path, name: &str) -> PathBuf {
    let from = fixture().commit("a").build();
    let from = from.path().to_str().unwrap();
    Repo::git_in(folder, ["clone", "--quiet", from, name]);
    // Where it comes from is gone in a moment.
    Repo::git_in(&folder.join(name), ["remote", "remove", "origin"]);
    folder.join(name)
}

#[test]
fn a_workspace_is_made_from_what_the_dialog_says() {
    let folder = tempfile::tempdir().unwrap();
    // As it is found on the disk, which a link can lead to.
    let work = folder.path().canonicalize().unwrap();
    let work = hidegit_core::gather::look(&named(&work, "api"))
        .unwrap()
        .path;
    let work = work.parent().unwrap().to_path_buf();
    let (app_at, docs_at) = (named(&work, "app"), named(&work, "docs"));
    std::fs::write(app_at.join("new.txt"), "new\n").unwrap();
    std::fs::write(docs_at.join("new.txt"), "new\n").unwrap();

    let mut app = Hidegit::default();
    open_for_real(&mut app, docs_at.clone());
    say(&mut app, MakingMessage::Asked { is_new: true });
    let folder = app.app.gathering.as_ref().unwrap().folder.clone();
    assert_eq!(folder.as_deref(), Some(&*work), "beside the last one");
    say(&mut app, MakingMessage::Named("product".to_owned()));
    typed(&mut app, &work.join("api"));
    typed(&mut app, &work.join("api"));
    for picked in [&app_at, &docs_at, &app_at] {
        say(&mut app, MakingMessage::DiskPicked(Some(picked.clone())));
    }
    say(&mut app, MakingMessage::Moved(3, true));
    let gathering = app.app.gathering.as_ref().unwrap();
    let names: Vec<_> = gathering
        .members
        .iter()
        .map(|one| one.place.as_str())
        .collect();
    assert_eq!(names, ["api", "api-2", "app", "docs"], "nothing twice");
    assert!(matches!(
        gathering.members[2].from,
        From::Disk {
            is_moved: false,
            ..
        }
    ));
    say(&mut app, MakingMessage::Accepted);

    assert!(app.app.gathering.is_none() && app.app.toasts.is_empty());
    let root = work.join("product");
    assert_eq!(app.app.repos.len(), 1, "the one that moved was closed");
    assert_eq!(app.app.active_repo().unwrap().path, root);
    let workspace = app.app.overview_shown().expect("it opens on its overview");
    assert_eq!(workspace.coming, []);
    assert_eq!(workspace.members.len(), 4);
    let arrived = |step: &Option<Step>| *step == Some(Step::Ended(Ok(Done::Arrived)));
    assert!(workspace.members.iter().all(|one| arrived(&one.step)));

    assert!(app_at.is_dir() && !docs_at.exists());
    assert!(root.join("docs/new.txt").is_file() && !root.join("app/new.txt").exists());
    let ignored = std::fs::read_to_string(root.join(".gitignore")).unwrap();
    assert_eq!(ignored, "/api/\n/api-2/\n/app/\n/docs/\n");
    let readme = std::fs::read_to_string(root.join("README.md")).unwrap();
    assert!(readme.starts_with("# product\n") && readme.ends_with("- docs\n"));
    let status = &app.app.active_repo().unwrap().status;
    assert_eq!(status.untracked.len(), 2, "the first commit is not made");
}

#[test]
fn one_that_fails_keeps_its_row_and_can_be_tried_again() {
    let repo = followed();
    let elsewhere = tempfile::tempdir().unwrap();
    let mut app = Hidegit::default();
    open_for_real(&mut app, repo.path().to_path_buf());
    say(&mut app, MakingMessage::Asked { is_new: false });
    typed(&mut app, &elsewhere.path().join("web"));
    // What is typed counts, with or without the button beside it.
    let tool = named(elsewhere.path(), "tool").display().to_string();
    say(&mut app, MakingMessage::Typed(tool));
    say(&mut app, MakingMessage::Accepted);

    let workspace = &app.app.workspaces[0];
    assert_eq!(workspace.members.len(), 4);
    let [web] = &workspace.coming[..] else {
        panic!("{:?}", workspace.coming);
    };
    assert!(matches!(web.step, Some(Step::Ended(Err(_)))));
    let (web, tally) = (web.pick(), workspace.tally());
    assert_eq!((tally.done, tally.failed), (1, 1));
    assert!(app.app.toasts.is_empty(), "its row says it");

    named(elsewhere.path(), "web");
    say(&mut app, MakingMessage::Brought(vec![web]));
    let workspace = &app.app.workspaces[0];
    assert_eq!((workspace.members.len(), workspace.coming.len()), (5, 0));
    let ignored = std::fs::read_to_string(repo.path().join(".gitignore")).unwrap();
    assert!(ignored.starts_with("/api/\n/app/\n/docs/\n"), "{ignored}");
    assert_eq!(ignored.matches("/web/").count(), 1, "{ignored}");
}

#[test]
fn a_name_that_is_taken_leaves_the_dialog_as_it_was() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir(folder.path().join("product")).unwrap();
    std::fs::write(folder.path().join("product/mine.txt"), "mine\n").unwrap();
    let mut app = Hidegit::default();
    say(&mut app, MakingMessage::Asked { is_new: true });
    let picked = Some(folder.path().to_path_buf());
    say(&mut app, MakingMessage::FolderPicked(picked));
    typed(&mut app, &folder.path().join("api"));
    for bad in ["", "a/b", "..", ".git"] {
        say(&mut app, MakingMessage::Named(bad.to_owned()));
        assert!(!app.app.gathering.as_ref().unwrap().is_ready(), "{bad:?}");
    }
    say(&mut app, MakingMessage::Named("product".to_owned()));
    say(&mut app, MakingMessage::Accepted);
    let gathering = app.app.gathering.as_ref().expect("to choose another name");
    assert!(gathering.is_ready() && gathering.members.len() == 1);
    assert!(app.app.toasts[0].summary.ends_with("is there already"));
    assert!(app.app.repos.is_empty() && app.app.workspaces.is_empty());
}

#[cfg(unix)]
#[path = "../../hidegit-core/tests/servers/mod.rs"]
mod servers;

/// The list that a stranger wrote, and only what somebody presses is done with it.
#[cfg(unix)]
#[test]
fn what_the_list_has_is_cloned_once_somebody_saw_the_addresses() {
    let far = servers::Place::new();
    let http = servers::Http::serving(far.path());
    let entry = |path: &str, url: &str| format!("[[repository]]\npath = '{path}'\nurl = '{url}'\n");
    let good = http.url("open");
    let list =
        entry("api", &good) + &entry("site/docs", &good) + &entry("web", &http.url("refuses"));
    let repo = fixture()
        .edit(
            "workspace.toml",
            &(list.clone() + &entry("../up", &good)),
            "List",
        )
        .build();

    let mut app = Hidegit::default();
    open_for_real(&mut app, repo.path().to_path_buf());
    let workspace = app.app.overview_shown().expect("a fresh clone is one");
    assert_eq!(
        (workspace.coming.len(), workspace.list.refused.len()),
        (3, 1)
    );
    assert!(http.seen.lock().unwrap().is_empty(), "nothing by itself");

    say(&mut app, MakingMessage::AllAsked);
    let asked = app.app.cloning.clone().unwrap();
    let text = &app.app.text;
    assert_eq!((asked.len(), asked[0].1.said(text)), (3, good.clone()));
    say(&mut app, MakingMessage::AllDismissed);
    say(&mut app, MakingMessage::AllAccepted);
    assert!(http.seen.lock().unwrap().is_empty(), "it was not agreed to");

    // While it is on screen the list changes: what was agreed to is not there any more.
    say(&mut app, MakingMessage::AllAsked);
    let other = list
        .replace("'web'", "'app'")
        .replacen(&good, &http.url("hangs"), 1);
    std::fs::write(repo.path().join("workspace.toml"), other).unwrap();
    look_again(&mut app);
    say(&mut app, MakingMessage::AllAccepted);
    let seen = |what: &str| {
        let seen = http.seen.lock().unwrap();
        seen.iter().any(|one| one.line.contains(what))
    };
    assert!(seen("/open/") && !seen("/hangs/") && !seen("/refuses/"));
    let there = |name: &str| repo.path().join(name).join(".git").is_dir();
    assert!(there("site/docs") && !there("api") && !there("app"));

    std::fs::write(repo.path().join("workspace.toml"), &list).unwrap();
    look_again(&mut app);
    say(&mut app, MakingMessage::AllAsked);
    say(&mut app, MakingMessage::AllAccepted);
    let workspace = &app.app.workspaces[0];
    assert_eq!(workspace.members.len(), 2);
    let [web] = &workspace.coming[..] else {
        panic!("{:?}", workspace.coming);
    };
    assert!(web.is_listed() && matches!(web.step, Some(Step::Ended(Err(_)))));
    look_again(&mut app);
    let web = &app.app.workspaces[0].coming[0];
    assert!(web.step.is_some(), "why it failed stays");
}

#[cfg(unix)]
fn look_again(app: &mut Hidegit) {
    let task = app.update(Message::WindowFocused(true));
    settle(app, task);
}

#[test]
fn the_list_is_written_when_somebody_asks() {
    let repo = followed();
    let api = repo.path().join("api");
    let url = "https://ana:pw@git.example.invalid/api.git";
    Repo::git_in(&api, ["config", "remote.origin.url", url]);
    let file = repo.path().join("workspace.toml");
    let mut app = Hidegit::default();
    open_for_real(&mut app, repo.path().to_path_buf());
    assert!(!file.exists() && !app.app.workspaces[0].is_listed());

    say(&mut app, MakingMessage::ListAsked);
    let said = std::fs::read_to_string(&file).unwrap();
    assert!(said.contains("https://git.example.invalid/api.git") && !said.contains("pw"));
    let note = &app.app.toasts[0];
    assert!(
        note.is_note && note.advice.ends_with("app, docs"),
        "{note:?}"
    );
    assert!(app.app.workspaces[0].list.has("api"));
    let status = &app.app.active_repo().unwrap().status;
    assert_eq!(status.untracked.len(), 1, "it is for the person to commit");
}

fn tell(app: &mut Hidegit, message: TaskMessage) {
    let task = app.update(message.into());
    settle(app, task);
}

/// Begins one called `login` in the members with these names.
fn begun(app: &mut Hidegit, repo: &Repo, names: &[&str]) {
    tell(app, TaskMessage::StartAsked);
    tell(app, TaskMessage::Named("login".to_owned()));
    let rows = app.app.starting.clone().unwrap().rows;
    for name in names {
        let path = repo.path().join(name);
        let at = rows.iter().position(|row| row.path == path).unwrap();
        tell(app, TaskMessage::Joined(at, true));
    }
    tell(app, TaskMessage::StartAccepted);
}

fn step_of(app: &Hidegit, name: &str) -> Option<Step> {
    let workspace = &app.app.workspaces[0];
    let mut all = workspace.all();
    let member = all.find(|one| workspace.name_of(&one.path) == name);
    member.unwrap().step.clone()
}

#[test]
fn a_task_goes_from_a_branch_to_a_push_in_each_repository_by_itself() {
    let repo = followed();
    let at = |name: &str| repo.path().join(name);
    let mut app = Hidegit::default();
    // One of them is open, and the others are not.
    open_for_real(&mut app, at("api"));
    open_for_real(&mut app, repo.path().to_path_buf());
    let root = app.app.active;
    assert!(app.app.task(&app.app.workspaces[0]).is_none());

    begun(&mut app, &repo, &["api", "app"]);
    let branched = Some(Step::Ended(Ok(Done::Branched { is_new: true })));
    assert_eq!(
        (step_of(&app, "api"), step_of(&app, "app")),
        (branched.clone(), branched)
    );
    let names = |app: &Hidegit| -> Vec<String> {
        let workspace = &app.app.workspaces[0];
        let task = app.app.task(workspace).expect("they are on one branch");
        assert_eq!(task.branch, "login");
        let members = task.members.iter();
        members.map(|one| workspace.name_of(&one.path)).collect()
    };
    assert_eq!(names(&app), ["api", "app"]);

    // A file of one that is not open.
    let shown = app.app.workspaces[0].members[1].status.clone().unwrap();
    let file = &hidegit_app::changes::ChangedFile::all(&shown)[0];
    tell(&mut app, TaskMessage::FileOpened(at("app"), file.row));
    let open = app.app.workspaces[0].doing.open.clone().unwrap();
    let diff = open.diff.unwrap().unwrap().expect("it has lines");
    assert_eq!(diff.path, PathBuf::from("new.txt"));
    assert_eq!(
        (app.app.repos.len(), app.app.active),
        (2, root),
        "nothing was opened"
    );

    // One message, and what goes where before anything does.
    std::fs::write(at("api").join("a.txt"), "changed\n").unwrap();
    // Of one that is open its watcher says so.
    let changed = RepoMessage::RepositoryChanged(Change::Repository);
    let task = app.update(Message::Repo(0, changed));
    settle(&mut app, task);
    tell(&mut app, TaskMessage::CommitAsked);
    assert!(app.app.committing.is_none(), "there is no message yet");
    tell(&mut app, TaskMessage::SubjectChanged("Sign in".to_owned()));
    tell(&mut app, TaskMessage::CommitAsked);
    let plan = app.app.committing.clone().unwrap();
    let parts = plan
        .parts
        .iter()
        .map(|part| (&*part.name, part.what.paths.len()));
    assert_eq!(parts.collect::<Vec<_>>(), [("api", 1), ("app", 1)]);
    let head = |name: &str| Repo::git_in(&at(name), ["log", "-1", "--format=%s"]);
    assert_ne!(head("app"), "Sign in");
    tell(&mut app, TaskMessage::CommitAccepted);
    assert_eq!(
        (head("api"), head("app")),
        ("Sign in".into(), "Sign in".into())
    );
    let doing = &app.app.workspaces[0].doing;
    assert!(doing.draft.subject.is_empty() && doing.open.is_none());

    tell(&mut app, TaskMessage::PushAsked);
    let pushed = Some(Step::Ended(Ok(Done::Pushed)));
    assert_eq!(
        (step_of(&app, "api"), step_of(&app, "app")),
        (pushed.clone(), pushed)
    );
    assert_eq!(step_of(&app, "docs"), None, "it has no part in this");
    for name in ["api", "app"] {
        let far = repo.path().join(format!(".git/{name}.git"));
        assert_eq!(
            Repo::git_in(&far, ["log", "-1", "--format=%s", "login"]),
            "Sign in"
        );
    }
    assert!(app.app.toasts.is_empty(), "the rows say it");
}

#[cfg(unix)]
#[test]
fn when_one_refuses_the_others_stay_and_only_that_one_is_left_to_do() {
    use std::os::unix::fs::PermissionsExt as _;

    let repo = followed();
    let at = |name: &str| repo.path().join(name);
    let hook = at("app").join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho too long >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(at("docs").join("page.txt"), "page\n").unwrap();

    let mut app = Hidegit::default();
    open_for_real(&mut app, repo.path().to_path_buf());
    begun(&mut app, &repo, &["app", "docs"]);
    tell(&mut app, TaskMessage::SubjectChanged("Sign in".to_owned()));
    tell(&mut app, TaskMessage::CommitAsked);
    tell(&mut app, TaskMessage::CommitAccepted);

    let Some(Step::Ended(Err(refused))) = step_of(&app, "app") else {
        panic!("the hook runs");
    };
    assert!(refused.details.contains("too long"), "{refused:?}");
    let made = step_of(&app, "docs");
    assert!(matches!(made, Some(Step::Ended(Ok(Done::Committed(_))))));
    let workspace = &app.app.workspaces[0];
    assert_eq!(
        workspace.doing.draft.subject, "Sign in",
        "it is still needed"
    );

    std::fs::remove_file(&hook).unwrap();
    tell(&mut app, TaskMessage::CommitAsked);
    let plan = app.app.committing.clone().unwrap();
    let left: Vec<_> = plan.parts.iter().map(|part| &*part.name).collect();
    assert_eq!(left, ["app"]);
    // Meanwhile somebody saves another file.
    std::fs::write(at("app").join("late.txt"), "late\n").unwrap();
    tell(&mut app, TaskMessage::CommitAccepted);
    let left = Some(Step::Ended(Ok(Done::Left(LeftAlone::NotAsShown))));
    assert_eq!(step_of(&app, "app"), left);
    tell(&mut app, TaskMessage::CommitAsked);
    tell(&mut app, TaskMessage::CommitAccepted);
    assert!(app.app.workspaces[0].doing.draft.subject.is_empty());
}

#[test]
fn a_task_is_only_begun_with_a_name_and_a_place_to_start_from() {
    let repo = followed();
    let mut app = Hidegit::default();
    open_for_real(&mut app, repo.path().to_path_buf());
    tell(&mut app, TaskMessage::StartAsked);
    let is_ready = |app: &Hidegit| app.app.starting.as_ref().unwrap().is_ready();
    let rows = app.app.starting.clone().unwrap().rows;
    assert_eq!(rows.len(), 4, "the outer one can take part");
    assert_eq!(rows[0].base.as_deref(), Some("origin/main"));
    assert_eq!(rows[3].base.as_deref(), Some("main"), "it has no remote");
    tell(&mut app, TaskMessage::Named("login".to_owned()));
    assert!(!is_ready(&app), "nothing takes part");
    tell(&mut app, TaskMessage::Joined(0, true));
    assert!(is_ready(&app));
    for bad in ["", "-x", "a b", "a..b", "HEAD"] {
        tell(&mut app, TaskMessage::Named(bad.to_owned()));
        assert!(!is_ready(&app), "{bad:?}");
    }
    tell(&mut app, TaskMessage::StartAccepted);
    assert!(app.app.starting.is_some(), "nothing began");
}

/// Git makes the folder of a clone first, with a `HEAD` that nobody can read.
#[cfg(unix)]
#[test]
fn what_is_being_cloned_is_no_member_before_it_is_over() {
    let far = servers::Place::new();
    let http = servers::Http::serving(far.path());
    let repo = followed();
    let mut app = Hidegit::default();
    open_for_real(&mut app, repo.path().to_path_buf());
    say(&mut app, MakingMessage::Asked { is_new: false });
    say(&mut app, MakingMessage::Typed(http.url("hangs")));
    let bring = app.update(MakingMessage::Accepted.into());

    // As far as the server lets it, which is not far.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut messages = bring.into_stream().unwrap();
    let git = repo.path().join("far/.git/HEAD");
    let long = std::time::Duration::from_secs(20);
    let began = std::time::Instant::now();
    while !git.exists() {
        assert!(began.elapsed() < long, "the clone does not begin");
        let short = std::time::Duration::from_millis(50);
        let next = async { tokio::time::timeout(short, messages.next()).await };
        if let Ok(Some(Item::Message(message))) = runtime.block_on(next) {
            // What follows from these is not needed.
            let _ = app.update(message);
        }
    }
    look_again(&mut app);
    let workspace = &app.app.workspaces[0];
    let names = workspace
        .members
        .iter()
        .map(|one| workspace.name_of(&one.path));
    assert_eq!(names.collect::<Vec<_>>(), ["api", "app", "docs"]);
    assert_eq!(workspace.coming.len(), 1);
    assert!(workspace.is_under_way());

    let stop = app.update(WorkspaceMessage::Stopped.into());
    settle(&mut app, stop);
    while let Some(item) = runtime.block_on(messages.next()) {
        if let Item::Message(message) = item {
            let task = app.update(message);
            settle(&mut app, task);
        }
    }
    let workspace = &app.app.workspaces[0];
    let tally = workspace.tally();
    assert_eq!((tally.cancelled, tally.failed), (1, 0), "nothing failed");
    assert_eq!((workspace.members.len(), workspace.coming.len()), (3, 1));
    assert!(!repo.path().join("far").exists());
}
