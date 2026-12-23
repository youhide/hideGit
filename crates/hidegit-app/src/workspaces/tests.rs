//! What is kept of a workspace while its members are opened, closed and read again.

use super::*;
use crate::fixtures::opened;
use crate::task::Item;

fn summary(changes: usize, apart: Option<(usize, usize)>) -> MemberSummary {
    let head = opened(1).head;
    MemberSummary {
        head,
        state: RepoState::Clean,
        changes,
        has_remote: true,
        upstream: apart.map(|_| "origin/main".to_owned()),
        divergence: apart.map(|(ahead, behind)| hidegit_core::model::Divergence { ahead, behind }),
        fetched: Some(time::OffsetDateTime::UNIX_EPOCH),
        trunk: Some("main".to_owned()),
    }
}

fn opens(app: &mut Hidegit, path: &str) -> Task<Message> {
    let mut opened = opened(2);
    opened.path = path.into();
    app.update(Message::RepositoryOpened(Box::new(Ok(opened))))
}

fn found(app: &mut Hidegit, members: &[&str]) -> bool {
    let workspace = hidegit_core::Workspace {
        root: "/product".into(),
        members: members.iter().map(PathBuf::from).collect(),
        list: Default::default(),
    };
    let path = "/product".into();
    let workspace = Ok(Some(workspace));
    app.update(WorkspaceMessage::Found { path, workspace }.into())
        .into_stream()
        .is_some()
}

fn summed_up(app: &mut Hidegit, path: &str, summary: MemberSummary) {
    let path = path.into();
    let summary = Ok((summary, WorktreeStatus::default()));
    let _ = app.update(WorkspaceMessage::SummedUp { path, summary }.into());
}

fn product() -> Hidegit {
    let mut app = Hidegit::default();
    let mut around = opened(2);
    around.path = "/product".into();
    around.workspace = Some(hidegit_core::Workspace {
        root: "/product".into(),
        members: vec!["/product/api".into(), "/product/site/docs".into()],
        list: Default::default(),
    });
    let _ = app.update(Message::RepositoryOpened(Box::new(Ok(around))));
    assert!(
        app.app.overview_shown().is_some(),
        "it opens on its overview"
    );
    app
}

#[test]
fn a_member_is_called_by_its_place_in_the_workspace() {
    let app = product();
    let workspace = app.app.overview().expect("the outer one is on screen");
    let names = workspace.all().map(|one| workspace.name_of(&one.path));
    let names: Vec<_> = names.collect();
    assert_eq!(names, ["product", "api", "site/docs"]);
}

#[test]
fn what_is_open_is_known_better_than_its_summary() {
    let mut app = product();
    let member = |app: &Hidegit| app.app.workspaces[0].members[0].clone();
    assert_eq!(app.app.summary_of(&member(&app)), None);
    summed_up(&mut app, "/product/api", summary(3, Some((0, 1))));
    let said = app.app.summary_of(&member(&app)).unwrap().unwrap();
    assert_eq!(said.changes, 3);

    let _ = opens(&mut app, "/product/api");
    assert!(app.app.overview().is_none(), "a member is on screen");
    let workspace = app.app.workspace_of(Path::new("/product/api")).unwrap();
    assert_eq!(workspace.name(), "product");
    let said = app.app.summary_of(&member(&app)).unwrap().unwrap();
    assert_eq!(said.changes, 0, "as it is open");
    assert!(said.fetched.is_some(), "only the summary knows");
}

#[test]
fn it_stays_in_the_list_once_nothing_of_it_is_open_until_it_is_taken_off() {
    let mut app = product();
    let _ = opens(&mut app, "/product/api");
    let _ = opens(&mut app, "/elsewhere");
    let _ = app.update(Message::CloseRepository(0));
    assert_eq!(app.app.workspaces.len(), 1, "a member is still open");
    let _ = app.update(Message::CloseRepository(0));
    assert_eq!(app.app.workspaces.len(), 1, "it can be gone back to");
    assert!(!app.app.is_open(&app.app.workspaces[0]));

    let _ = app.update(WorkspaceMessage::Forgotten("/product".into()).into());
    assert!(app.app.workspaces.is_empty());
    assert_eq!(app.app.recents, [PathBuf::from("/elsewhere")]);
}

#[test]
fn one_that_is_open_is_not_taken_off() {
    let mut app = product();
    let _ = app.update(WorkspaceMessage::Forgotten("/product".into()).into());
    assert_eq!(app.app.workspaces.len(), 1);
    assert_eq!(app.app.recents, [PathBuf::from("/product")]);
}

/// What another run knew is in the list as it was then: a workspace, and not some
/// repositories that nothing is said of.
#[test]
fn the_workspaces_of_the_last_time_are_there_without_opening_anything() {
    use hidegit_core::fixture::fixture;
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path();
    let copy = |to: &str| {
        let to = home.join(to);
        let made = fixture().commit("a").build();
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        let cloned = std::process::Command::new("git")
            .args(["clone", "--quiet"])
            .args([made.path(), to.as_path()])
            .status();
        assert!(cloned.unwrap().success());
        to
    };
    let [product, api, app_, games, one, alone] = [
        "product",
        "product/api",
        "product/app",
        "Games",
        "Games/one",
        "alone",
    ]
    .map(copy);

    let mut app = Hidegit::default();
    app.app.recents = vec![
        product.clone(),
        alone.clone(),
        api.clone(),
        games.clone(),
        home.join("gone"),
    ];
    let start = app.look_back(false);
    settle(&mut app, start);
    let names: Vec<_> = app.app.workspaces.iter().map(Workspace::name).collect();
    assert_eq!(
        names,
        ["Games", "product"],
        "by name, whatever was found first"
    );
    let members = |at: usize| app.app.workspaces[at].members.iter().map(|one| &one.path);
    assert!(members(0).eq([&one]) && members(1).eq([&api, &app_]));
    assert!(app.app.workspace_of(&alone).is_none());
    let read = |app: &Hidegit| {
        let all = app.app.workspaces.iter().flat_map(Workspace::all);
        all.filter(|member| member.summary.is_some()).count()
    };
    assert_eq!(read(&app), 0, "nobody is looking at them yet");

    let shown = app.update(WorkspaceMessage::ListShown.into());
    settle(&mut app, shown);
    assert_eq!(read(&app), 5);
    let names: Vec<_> = app.app.workspaces.iter().map(Workspace::name).collect();
    assert_eq!(names, ["Games", "product"], "reading one does not move it");
}

#[test]
fn one_taken_off_while_the_folders_were_looked_at_does_not_come_back() {
    let mut app = Hidegit::default();
    let found = vec![hidegit_core::Workspace {
        root: "/product".into(),
        members: vec!["/product/api".into()],
        list: Default::default(),
    }];
    let _ = app.update(
        WorkspaceMessage::Remembered {
            found,
            is_shown: false,
        }
        .into(),
    );
    assert!(app.app.workspaces.is_empty());
}

#[test]
fn looking_again_keeps_what_was_read_and_drops_what_is_gone() {
    let mut app = product();
    summed_up(&mut app, "/product/api", summary(1, None));
    // The first round is still under way, and has all of them.
    let _ = found(&mut app, &["/product/api"]);
    assert_eq!(app.app.workspaces[0].members.len(), 1);
    assert_eq!(app.app.workspaces.len(), 1);
    assert!(app.app.workspaces[0].members[0].summary.is_some());

    let read = WorkspaceMessage::Read {
        root: "/product".into(),
    };
    let _ = app.update(read.into());
    assert!(found(&mut app, &["/product/api"]), "and it is read again");

    let path = "/product".into();
    let workspace = Ok(None);
    let gone = app.update(WorkspaceMessage::Found { path, workspace }.into());
    assert!(app.app.workspaces.is_empty(), "its members were taken away");
    settle(&mut app, gone);
    let selection = app.app.repos[0].selection.clone();
    assert_eq!(selection, Some(Selection::WorkingDirectory));
}

#[test]
fn the_totals_count_repositories() {
    let mut app = product();
    let totals = |app: &Hidegit| Totals::of(&app.app, &app.app.workspaces[0]);
    assert_eq!(totals(&app).unread, 2);
    summed_up(&mut app, "/product/api", summary(3, Some((2, 1))));
    summed_up(&mut app, "/product/site/docs", summary(0, Some((0, 5))));
    let wanted = Totals {
        to_commit: 1,
        to_push: 1,
        to_pull: 2,
        unread: 0,
    };
    assert_eq!(totals(&app), wanted);

    // Its commits are nowhere but here. Without a remote they have nowhere to go.
    summed_up(&mut app, "/product/site/docs", summary(0, None));
    assert_eq!(totals(&app).to_push, 2);
    let alone = MemberSummary {
        has_remote: false,
        ..summary(0, None)
    };
    summed_up(&mut app, "/product/site/docs", alone);
    assert_eq!(totals(&app).to_push, 1);
}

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
fn the_overview_is_a_key_away_from_any_member() {
    let mut app = product();
    assert!(app.app.front().in_workspace);
    let _ = opens(&mut app, "/product/api");
    let go = app.update(WorkspaceMessage::Overview.into());
    settle(&mut app, go);
    assert_eq!(app.app.active, Some(0));
    assert!(app.app.overview_shown().is_some());

    let mut app = Hidegit::default();
    let _ = opens(&mut app, "/elsewhere");
    assert!(!app.app.front().in_workspace);
    assert!(
        app.update(WorkspaceMessage::Overview.into())
            .into_stream()
            .is_none()
    );
}

#[test]
fn the_table_is_narrowed_until_nothing_is_left_of_it() {
    let mut app = product();
    summed_up(&mut app, "/product/api", summary(3, Some((0, 0))));
    summed_up(&mut app, "/product/site/docs", summary(0, Some((0, 0))));
    let listed = |app: &Hidegit| {
        let workspace = &app.app.workspaces[0];
        let all = workspace.all();
        all.filter(|one| app.app.is_listed(workspace, one)).count()
    };
    assert_eq!(listed(&app), 2);
    let narrow = || Message::from(WorkspaceMessage::Filtered(Some(Need::Commit)));
    let _ = app.update(narrow());
    assert_eq!(listed(&app), 1);
    // Committed meanwhile, and a table without rows would say nothing.
    summed_up(&mut app, "/product/api", summary(0, Some((1, 0))));
    assert_eq!(listed(&app), 2);
    summed_up(&mut app, "/product/api", summary(3, Some((0, 0))));
    let _ = app.update(narrow());
    assert_eq!(listed(&app), 2, "asked for twice, all are there");
}
