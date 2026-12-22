//! What is kept of a workspace while its members are opened, closed and read again.

use hidegit_core::fixture::{Fixture, Repo, fixture};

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
    };
    let path = "/product".into();
    let workspace = Ok(Some(workspace));
    app.update(WorkspaceMessage::Found { path, workspace }.into())
        .into_stream()
        .is_some()
}

fn summed_up(app: &mut Hidegit, path: &str, summary: MemberSummary) {
    let path = path.into();
    let summary = Ok(summary);
    let _ = app.update(WorkspaceMessage::SummedUp { path, summary }.into());
}

fn product() -> Hidegit {
    let mut app = Hidegit::default();
    let _ = opens(&mut app, "/product");
    assert!(found(&mut app, &["/product/api", "/product/site/docs"]));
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
fn it_is_forgotten_with_the_last_of_it_that_is_open() {
    let mut app = product();
    let _ = opens(&mut app, "/product/api");
    let _ = opens(&mut app, "/elsewhere");
    let _ = app.update(Message::CloseRepository(0));
    assert_eq!(app.app.workspaces.len(), 1, "a member is still open");
    let _ = app.update(Message::CloseRepository(0));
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
    let _ = app.update(WorkspaceMessage::Found { path, workspace }.into());
    assert!(app.app.workspaces.is_empty(), "its members were taken away");
}

#[test]
fn the_totals_count_repositories() {
    let mut app = product();
    let totals = |app: &Hidegit| Totals::of(&app.app, &app.app.workspaces[0]);
    assert_eq!(totals(&app).unread, 2);
    summed_up(&mut app, "/product/api", summary(3, Some((2, 1))));
    summed_up(&mut app, "/product/site/docs", summary(0, Some((0, 5))));
    let wanted = Totals {
        changed: 1,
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

#[test]
fn a_real_one_is_found_from_the_outside_and_from_a_member() {
    let around = fixture().edit(".gitignore", "/api/\n/app/\n", "Ignore them");
    let repo: Repo = ["api", "app"]
        .into_iter()
        .fold(around, Fixture::with_member)
        .build();
    std::fs::write(repo.path().join("app/new.txt"), "new\n").unwrap();
    std::fs::write(repo.path().join("api/.git/HEAD"), "nonsense").unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();

    for start in [repo.path().to_path_buf(), repo.path().join("app")] {
        let mut app = Hidegit::default();
        app.app.recents = vec![repo.path().to_path_buf()];
        let mut tasks = vec![app.look_around(start)];
        // `Found` asks for the summaries, and they end in themselves.
        while let Some(task) = tasks.pop() {
            let Some(messages) = task.into_stream() else {
                continue;
            };
            for item in runtime.block_on(messages.collect::<Vec<_>>()) {
                if let Item::Message(message) = item {
                    tasks.push(app.update(message));
                }
            }
        }
        let [workspace] = &app.app.workspaces[..] else {
            panic!("one of them");
        };
        assert!(!workspace.reading);
        let read = |at: usize| workspace.members[at].summary.clone().unwrap();
        assert!(read(0).is_err(), "and says why in its row");
        assert_eq!(read(1).unwrap().changes, 1);
        assert!(matches!(&workspace.root.summary, Some(Ok(_))));
    }
}
