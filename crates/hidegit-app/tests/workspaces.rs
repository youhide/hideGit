//! A workspace of real repositories: found, summed up, fetched and pulled.

use std::path::PathBuf;

use futures::StreamExt as _;
use hidegit_app::task::Item;
use hidegit_app::workspaces::rounds::{Action, Step, Tally};
use hidegit_app::workspaces::{Need, Totals, WorkspaceMessage};
use hidegit_app::{Hidegit, Message, Task};
use hidegit_core::fixture::{Fixture, Repo, fixture};
use hidegit_core::ops::{Done, LeftAlone};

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
    assert_eq!(
        (workspace.tally().failed, workspace.is_under_way()),
        (3, false)
    );
}
