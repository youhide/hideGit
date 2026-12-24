//! Pull requests of a task, with a GitHub that is on this machine.

use std::path::Path;
use std::sync::Arc;

use futures::StreamExt as _;
use hidegit_app::task::Item;
use hidegit_app::workspaces::pulls::{PullsMessage, State};
use hidegit_app::{Hidegit, Message, RepoMessage, Task};
use hidegit_core::fixture::{Fixture, Repo, fixture};
use hidegit_forge::{CheckState, Endpoint, GitHub, MemoryStore, SecretString};
use hidegit_forge::{StoredToken, TokenStore as _};
use serde_json::{Value, json};
use tokio::runtime::Runtime;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// Runs a task and everything that follows from it. Gives back the addresses that would
/// have been opened, because none is.
fn settle(app: &mut Hidegit, runtime: &Runtime, message: Message) -> Vec<String> {
    let mut tasks: Vec<Task<Message>> = vec![app.update(message)];
    let mut opened = Vec::new();
    while let Some(task) = tasks.pop() {
        let Some(mut messages) = task.into_stream() else {
            continue;
        };
        while let Some(item) = runtime.block_on(messages.next()) {
            match item {
                Item::Message(Message::OpenUrl(url)) => opened.push(url),
                Item::Message(message) => tasks.push(app.update(message)),
                Item::Request(_) => {}
            }
        }
    }
    opened
}

/// Members on the branch `login`, which each has on GitHub but for `docs`.
fn product(names: &[&str]) -> Repo {
    let rules: String = names.iter().map(|name| format!("/{name}/\n")).collect();
    let around = fixture().edit(".gitignore", &rules, "Ignore them");
    let repo = names
        .iter()
        .copied()
        .fold(around, Fixture::with_member)
        .build();
    for name in names {
        let at = repo.path().join(name);
        let url = format!("https://github.com/team/{name}.git");
        Repo::git_in(&at, ["remote", "add", "origin", &url]);
        Repo::git_in(&at, ["update-ref", "refs/remotes/origin/main", "HEAD"]);
        Repo::git_in(&at, ["switch", "--quiet", "--create", "login"]);
        if *name != "docs" {
            Repo::git_in(&at, ["update-ref", "refs/remotes/origin/login", "HEAD"]);
        }
    }
    repo
}

fn pull(repo: &str, number: u64) -> Value {
    json!({
        "url": format!("https://api.github.com/repos/team/{repo}/pulls/{number}"),
        "html_url": format!("https://github.com/team/{repo}/pull/{number}"),
        "id": number,
        "number": number,
        "title": "Sign in",
        "head": { "ref": "login", "sha": "0" },
        "base": { "ref": "main", "sha": "0" },
    })
}

fn node(repo: &str, number: u64, body: &str) -> Value {
    json!({
        "number": number,
        "title": "Sign in",
        "url": format!("https://github.com/team/{repo}/pull/{number}"),
        "isDraft": false,
        "updatedAt": "2026-07-30T12:00:00Z",
        "author": { "login": "ana" },
        "headRefName": "login",
        "isCrossRepository": false,
        "headRepository": { "nameWithOwner": format!("team/{repo}") },
        "baseRefName": "main",
        "mergeable": "MERGEABLE",
        "reviewDecision": "APPROVED",
        "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS" } } }] },
        "body": body,
    })
}

/// `web` has a pull request from the branch, `tool` may not have one opened, and `api` and
/// `app` can.
async fn github(server: &MockServer) -> Arc<GitHub> {
    let answer = |request: &Request| {
        let asked: Value = serde_json::from_slice(&request.body).unwrap();
        let name = asked["variables"]["name"].as_str().unwrap().to_owned();
        let texts = [
            ("web", 5, "Theirs."),
            ("api", 11, "Why."),
            ("app", 12, "Why."),
        ];
        let known = texts.iter().find(|(of, ..)| *of == name);
        let repository = match (asked["variables"]["number"].as_u64(), known) {
            (Some(_), Some((of, number, body))) => {
                json!({ "pullRequest": node(of, *number, body) })
            }
            (None, Some(("web", number, body))) => {
                json!({ "pullRequests": { "nodes": [node("web", *number, body)] } })
            }
            _ => json!({ "pullRequests": { "nodes": [] } }),
        };
        let data = json!({ "viewer": { "login": "ana" }, "repository": repository });
        ResponseTemplate::new(200).set_body_json(json!({ "data": data }))
    };
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(answer)
        .mount(server)
        .await;
    for (name, number) in [("api", 11), ("app", 12)] {
        Mock::given(method("POST"))
            .and(path(format!("/repos/team/{name}/pulls")))
            .and(body_string_contains("Sign in"))
            .respond_with(ResponseTemplate::new(201).set_body_json(pull(name, number)))
            .expect(0..=1)
            .mount(server)
            .await;
    }
    let refused = json!({ "message": "Resource not accessible by integration" });
    Mock::given(method("POST"))
        .and(path("/repos/team/tool/pulls"))
        .respond_with(ResponseTemplate::new(403).set_body_json(refused))
        .mount(server)
        .await;
    Mock::given(method("PATCH"))
        .respond_with(ResponseTemplate::new(200).set_body_json(pull("any", 1)))
        .mount(server)
        .await;

    let store = Arc::new(MemoryStore::default());
    let token = StoredToken::permanent("ana", SecretString::new("not-a-real-token"));
    store.save("github.com", &token).unwrap();
    let github = GitHub::new(Endpoint::testing(&server.uri()), "id", store);
    github.resume().await.unwrap();
    Arc::new(github)
}

fn opened(runtime: &Runtime, root: &Path) -> Hidegit {
    let mut app = Hidegit::default();
    settle(
        &mut app,
        runtime,
        Message::OpenRepository(root.to_path_buf()),
    );
    app
}

fn signed_in(app: &mut Hidegit, client: Arc<GitHub>) {
    app.app.forge.client = Some(client);
    app.app.forge.identity = Some(hidegit_forge::Identity {
        login: "ana".to_owned(),
        name: None,
        avatar_url: None,
    });
}

#[test]
fn each_gets_a_pull_request_of_its_own_and_then_links_to_the_others() {
    let runtime = Runtime::new().unwrap();
    let server = runtime.block_on(MockServer::start());
    let client = runtime.block_on(github(&server));
    let repo = product(&["api", "app", "docs", "tool", "web"]);
    let mut app = opened(&runtime, repo.path());
    signed_in(&mut app, client);

    settle(&mut app, &runtime, PullsMessage::Asked.into());
    let rows = |app: &Hidegit| app.app.proposing.clone().unwrap().rows;
    let states: Vec<_> = rows(&app).into_iter().map(|row| row.state).collect();
    assert!(
        matches!(
            &states[..],
            [
                State::Ready,
                State::Ready,
                State::NotPushed,
                State::Ready,
                State::There(_)
            ]
        ),
        "{states:?}"
    );
    assert!(
        !app.app.proposing.as_ref().unwrap().is_ready(),
        "it has no title"
    );
    settle(
        &mut app,
        &runtime,
        PullsMessage::Titled("Sign in".to_owned()).into(),
    );
    settle(
        &mut app,
        &runtime,
        PullsMessage::Described("Why.".to_owned()).into(),
    );
    assert_eq!(app.app.proposing.as_ref().unwrap().count(), 3);
    let windows = settle(&mut app, &runtime, PullsMessage::Accepted.into());
    assert!(windows.is_empty(), "not one for each at once");

    let now = rows(&app);
    let numbers: Vec<_> = now
        .iter()
        .map(|row| row.pull().map(|pull| pull.number))
        .collect();
    assert_eq!(numbers, [Some(11), Some(12), None, None, Some(5)]);
    assert!(matches!(&now[3].state, State::InBrowser(said) if said.contains("not accessible")));
    let is_linked: Vec<_> = now.iter().map(|row| row.links == Some(Ok(()))).collect();
    assert_eq!(is_linked, [true, true, false, false, true]);

    let sent = runtime.block_on(server.received_requests()).unwrap();
    let text_of = |name: &str| {
        let mut all = sent.iter().filter(|one| one.method.as_str() == "PATCH");
        let of = all.find(|one| one.url.path().contains(&format!("/team/{name}/")));
        let body: Value = serde_json::from_slice(&of.expect(name).body).unwrap();
        body["body"].as_str().unwrap().to_owned()
    };
    let api = text_of("api");
    assert!(api.starts_with("Why.\n\n") && api.contains("team/app#12"));
    assert!(api.contains("team/web#5") && !api.contains("team/api#"));
    assert!(
        text_of("web").starts_with("Theirs.\n\n"),
        "what somebody wrote stays"
    );

    // The one that hideGit may not open is a press away, with all there is to say.
    let page = settle(&mut app, &runtime, PullsMessage::PageOpened(3).into());
    let [page] = &page[..] else {
        panic!("{page:?}");
    };
    assert!(page.starts_with("https://github.com/team/tool/compare/main...login?expand=1"));
    assert!(page.contains("title=Sign%20in") && page.contains("team%2Fapi%2311"));

    // Where they are is with the task, for a repository that is not open.
    let workspace = &app.app.workspaces[0];
    let web = app
        .app
        .pull_of(workspace, &repo.path().join("web"), "login");
    assert_eq!(web.map(|pull| pull.checks), Some(CheckState::Passing));
    // Going ahead again opens none twice: the server expects one of each at the most.
    settle(&mut app, &runtime, PullsMessage::Accepted.into());
}

#[test]
fn without_links_nobody_is_named() {
    let runtime = Runtime::new().unwrap();
    let server = runtime.block_on(MockServer::start());
    let client = runtime.block_on(github(&server));
    let repo = product(&["api", "app"]);
    let mut app = opened(&runtime, repo.path());
    signed_in(&mut app, client);
    settle(&mut app, &runtime, PullsMessage::Asked.into());
    settle(
        &mut app,
        &runtime,
        PullsMessage::Titled("Sign in".to_owned()).into(),
    );
    settle(&mut app, &runtime, PullsMessage::Linked(false).into());
    settle(&mut app, &runtime, PullsMessage::Accepted.into());
    let sent = runtime.block_on(server.received_requests()).unwrap();
    assert!(sent.iter().all(|one| one.method.as_str() != "PATCH"));
    let named = sent
        .iter()
        .any(|one| String::from_utf8_lossy(&one.body).contains("team/app#"));
    assert!(!named);
}

#[test]
fn whoever_is_not_signed_in_gets_a_page_for_each() {
    let runtime = Runtime::new().unwrap();
    let repo = product(&["api", "app"]);
    let mut app = opened(&runtime, repo.path());
    let store = Arc::new(MemoryStore::default());
    let client = runtime.block_on(async { GitHub::public(store) });
    app.app.forge.client = Some(Arc::new(client));
    settle(&mut app, &runtime, PullsMessage::Asked.into());
    settle(
        &mut app,
        &runtime,
        PullsMessage::Titled("Sign in".to_owned()).into(),
    );
    let rows = &app.app.proposing.as_ref().unwrap().rows;
    assert!(
        rows.iter()
            .all(|row| matches!(row.state, State::InBrowser(_)))
    );
    let page = settle(&mut app, &runtime, PullsMessage::PageOpened(1).into());
    assert!(page[0].starts_with("https://github.com/team/app/compare/main...login"));
}

/// What GitHub answers when it is asked for the pull requests from `login` on `api`.
async fn api_has(server: &MockServer, nodes: Vec<Value>) {
    let repository = json!({ "pullRequests": { "nodes": nodes } });
    let data = json!({ "viewer": { "login": "ana" }, "repository": repository });
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_string_contains("\"name\":\"api\""))
        .and(body_string_contains("pullRequests("))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": data })))
        .mount(server)
        .await;
}

fn from_fork(number: u64, owner: Option<&str>) -> Value {
    let mut node = node("api", number, "Not yours.");
    node["isCrossRepository"] = json!(true);
    node["headRepository"] = owner.map_or(
        Value::Null,
        |owner| json!({ "nameWithOwner": format!("{owner}/api") }),
    );
    node
}

/// The numbers of the pull requests of `team/api` whose text was changed.
fn changed(runtime: &Runtime, server: &MockServer) -> Vec<String> {
    let sent = runtime.block_on(server.received_requests()).unwrap();
    let patches = sent.iter().filter(|one| one.method.as_str() == "PATCH");
    let paths = patches.map(|one| one.url.path().to_owned());
    let numbers =
        paths.filter_map(|path| path.strip_prefix("/repos/team/api/pulls/")?.parse().ok());
    numbers.collect()
}

#[test]
fn a_pull_request_from_somebody_elses_fork_is_left_alone() {
    let runtime = Runtime::new().unwrap();
    let server = runtime.block_on(MockServer::start());
    let theirs = vec![from_fork(90, Some("somebody")), from_fork(91, None)];
    runtime.block_on(api_has(&server, theirs));
    let client = runtime.block_on(github(&server));
    let repo = product(&["api", "app"]);
    let mut app = opened(&runtime, repo.path());
    signed_in(&mut app, client.clone());

    // Also where they come from the polling, as in a repository that is open.
    let api = repo.path().join("api");
    settle(&mut app, &runtime, Message::OpenRepository(api.clone()));
    let at = app
        .app
        .repos
        .iter()
        .position(|one| one.path == api)
        .unwrap();
    let polled = {
        use hidegit_forge::Forge as _;
        let team = app.app.repos[at].prs.repo.clone().unwrap();
        runtime.block_on(client.pull_requests(&team, None)).unwrap()
    };
    app.app.repos[at].prs.items = polled.data.unwrap();
    assert_eq!(app.app.repos[at].prs.items.len(), 2);
    assert_eq!(app.app.pull_of(&app.app.workspaces[0], &api, "login"), None);

    settle(&mut app, &runtime, PullsMessage::Asked.into());
    let row = |app: &Hidegit| app.app.proposing.as_ref().unwrap().rows[0].clone();
    assert_eq!(row(&app).state, State::Ready, "there is none of ours");
    settle(
        &mut app,
        &runtime,
        PullsMessage::Titled("Sign in".to_owned()).into(),
    );
    settle(&mut app, &runtime, PullsMessage::Accepted.into());
    assert_eq!(row(&app).pull().map(|pull| pull.number), Some(11));
    assert_eq!(row(&app).links, Some(Ok(())));
    assert_eq!(changed(&runtime, &server), ["11"], "ours, and no other");
}

/// Members where `api` is pushed to the fork of whoever works here.
fn with_a_fork() -> Repo {
    let repo = product(&["api", "app"]);
    let api = repo.path().join("api");
    let url = "git@github.com:Ana/api.git";
    Repo::git_in(&api, ["remote", "add", "me/fork", url]);
    Repo::git_in(&api, ["config", "remote.pushDefault", "me/fork"]);
    repo
}

#[test]
fn a_branch_in_our_own_fork_is_ours() {
    let runtime = Runtime::new().unwrap();
    let server = runtime.block_on(MockServer::start());
    let both = vec![from_fork(90, Some("somebody")), from_fork(92, Some("ana"))];
    runtime.block_on(api_has(&server, both));
    let client = runtime.block_on(github(&server));
    let repo = with_a_fork();
    let api = repo.path().join("api");
    let mut app = opened(&runtime, repo.path());
    signed_in(&mut app, client);
    let state = |app: &mut Hidegit| {
        settle(app, &runtime, PullsMessage::Asked.into());
        app.app.proposing.as_ref().unwrap().rows[0].state.clone()
    };
    // The other remote has the branch, and that is not where this one goes.
    assert_eq!(state(&mut app), State::NotPushed);
    Repo::git_in(&api, ["update-ref", "refs/remotes/me/fork/login", "HEAD"]);
    let found = state(&mut app);
    assert!(
        matches!(&found, State::There(pull) if pull.number == 92),
        "{found:?}"
    );
}

#[test]
fn one_from_our_own_fork_is_opened_with_its_owner() {
    let runtime = Runtime::new().unwrap();
    let server = runtime.block_on(MockServer::start());
    runtime.block_on(api_has(&server, vec![from_fork(90, Some("somebody"))]));
    let client = runtime.block_on(github(&server));
    let repo = with_a_fork();
    let api = repo.path().join("api");
    Repo::git_in(&api, ["update-ref", "refs/remotes/me/fork/login", "HEAD"]);
    let mut app = opened(&runtime, repo.path());
    signed_in(&mut app, client);
    settle(&mut app, &runtime, PullsMessage::Asked.into());
    let page = settle(&mut app, &runtime, PullsMessage::PageOpened(0).into());
    assert!(page[0].starts_with("https://github.com/team/api/compare/main...Ana:login"));
    settle(
        &mut app,
        &runtime,
        PullsMessage::Titled("Sign in".to_owned()).into(),
    );
    settle(&mut app, &runtime, PullsMessage::Accepted.into());
    let sent = runtime.block_on(server.received_requests()).unwrap();
    let mut opened = sent
        .iter()
        .filter(|one| one.url.path() == "/repos/team/api/pulls");
    let body: Value = serde_json::from_slice(&opened.next().unwrap().body).unwrap();
    assert_eq!(body["head"], "Ana:login");
    assert_eq!(changed(&runtime, &server), ["11"]);
}

/// Opened by somebody between looking and going ahead.
#[test]
fn one_that_is_there_after_all_gets_its_links_and_is_not_opened_twice() {
    let runtime = Runtime::new().unwrap();
    let server = runtime.block_on(MockServer::start());
    let why = json!({ "message": "A pull request already exists for team:login." });
    let refused = json!({ "message": "Validation Failed", "errors": [why] });
    runtime.block_on(
        Mock::given(method("POST"))
            .and(path("/repos/team/web/pulls"))
            .respond_with(ResponseTemplate::new(422).set_body_json(refused))
            .expect(1)
            .mount(&server),
    );
    let client = runtime.block_on(github(&server));
    let repo = product(&["app", "web"]);
    let mut app = opened(&runtime, repo.path());
    signed_in(&mut app, client);
    settle(&mut app, &runtime, PullsMessage::Asked.into());
    let row = |app: &Hidegit| app.app.proposing.as_ref().unwrap().rows[1].clone();
    assert!(matches!(row(&app).state, State::There(_)));
    app.app.proposing.as_mut().unwrap().rows[1].state = State::Ready;
    settle(
        &mut app,
        &runtime,
        PullsMessage::Titled("Sign in".to_owned()).into(),
    );
    settle(&mut app, &runtime, PullsMessage::Accepted.into());
    let now = row(&app);
    assert!(
        matches!(&now.state, State::There(pull) if pull.number == 5),
        "{now:?}"
    );
    assert_eq!(now.links, Some(Ok(())));
}

/// `ana/api`, which GitHub knows as a fork of `team/api`. Each has a pull request.
async fn forked(server: &MockServer) -> Arc<GitHub> {
    let answer = |request: &Request| {
        let asked: Value = serde_json::from_slice(&request.body).unwrap();
        let owner = asked["variables"]["owner"].as_str().unwrap();
        let repository = match (asked["query"].as_str().unwrap().contains("parent"), owner) {
            (true, "ana") => json!({ "parent": {
                "nameWithOwner": "team/api",
                "defaultBranchRef": { "name": "next" },
                "parent": null,
            } }),
            (true, _) => json!({ "parent": null }),
            (false, owner) => {
                let mut one = node("api", if owner == "ana" { 3 } else { 7 }, "");
                one["headRefName"] = json!("other");
                json!({ "pullRequests": { "nodes": [one] } })
            }
        };
        let data = json!({ "viewer": { "login": "ana" }, "repository": repository });
        ResponseTemplate::new(200).set_body_json(json!({ "data": data }))
    };
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(answer)
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/repos/team/api/pulls"))
        .and(body_string_contains("\"head\":\"ana:login\""))
        .and(body_string_contains("\"base\":\"next\""))
        .respond_with(ResponseTemplate::new(201).set_body_json(pull("api", 8)))
        .expect(1)
        .mount(server)
        .await;
    github(server).await
}

/// How often it was asked what a repository was forked from.
fn asked_for_parents(runtime: &Runtime, server: &MockServer) -> usize {
    let sent = runtime.block_on(server.received_requests()).unwrap();
    let is_that = |one: &&Request| String::from_utf8_lossy(&one.body).contains("parent {");
    sent.iter().filter(is_that).count()
}

fn in_a_fork() -> Repo {
    let repo = product(&["api", "app"]);
    let api = repo.path().join("api");
    let url = "git@github.com:ana/api.git";
    Repo::git_in(&api, ["remote", "set-url", "origin", url]);
    Repo::git_in(&api, ["config", "branch.login.remote", "origin"]);
    Repo::git_in(&api, ["config", "branch.login.merge", "refs/heads/login"]);
    repo
}

#[test]
fn a_fork_shows_the_pull_requests_of_the_project_until_its_own_are_chosen() {
    let runtime = Runtime::new().unwrap();
    let server = runtime.block_on(MockServer::start());
    let client = runtime.block_on(forked(&server));
    let repo = in_a_fork();
    let mut app = opened(&runtime, &repo.path().join("api"));
    signed_in(&mut app, client);
    let at = app.app.active.unwrap();
    let tell = |app: &mut Hidegit, message| {
        settle(app, &runtime, Message::Repo(at, message));
        let prs = &app.app.repos[at].prs;
        let numbers: Vec<_> = prs.items.iter().map(|pull| pull.number).collect();
        (prs.repo.as_ref().unwrap().to_string(), numbers)
    };
    let project = ("team/api".to_owned(), vec![7]);
    assert_eq!(tell(&mut app, RepoMessage::PrsRefreshRequested), project);
    assert_eq!(tell(&mut app, RepoMessage::PrsRefreshRequested), project);
    assert_eq!(asked_for_parents(&runtime, &server), 1);

    // It goes into the branch that the project says, from the fork.
    let open = hidegit_app::next::pull_request_to_open(&app.app.repos[at]);
    assert_eq!(open, Some(("login".to_owned(), "next".to_owned())));
    let create = RepoMessage::PrCreateRequested {
        head: "login".to_owned(),
        base: "next".to_owned(),
        title: "Sign in".to_owned(),
        body: String::new(),
    };
    assert_eq!(tell(&mut app, create).1, [8, 7]);
    let open = hidegit_app::next::pull_request_to_open(&app.app.repos[at]);
    assert_eq!(open, None, "there is one now");

    let choice = app.app.repos[at].prs.fork().unwrap();
    assert!(!choice.shows_own);
    let said = "Of team/api, which this is a fork of";
    assert_eq!(choice.said(&app.app.text), said);
    assert_eq!(choice.offer(&app.app.text), "Show those of ana/api");
    let own = ("ana/api".to_owned(), vec![3]);
    assert_eq!(tell(&mut app, choice.other()), own);
    // The one that was open has a number of the project.
    let selection = app.app.repos[at].selection.clone();
    assert_eq!(
        selection,
        Some(hidegit_app::state::Selection::WorkingDirectory)
    );
    let choice = app.app.repos[at].prs.fork().unwrap();
    assert!(choice.shows_own);
    assert_eq!(tell(&mut app, choice.other()), project);
    assert_eq!(asked_for_parents(&runtime, &server), 1, "that is known");
}

#[test]
fn the_pull_request_of_a_task_goes_from_a_fork_to_the_project() {
    let runtime = Runtime::new().unwrap();
    let server = runtime.block_on(MockServer::start());
    let client = runtime.block_on(forked(&server));
    let repo = in_a_fork();
    let mut app = opened(&runtime, repo.path());
    signed_in(&mut app, client);
    settle(&mut app, &runtime, PullsMessage::Asked.into());
    let row = app.app.proposing.as_ref().unwrap().rows[0].clone();
    let names = [row.repo, row.fork].map(|repo| repo.unwrap().to_string());
    assert_eq!(names, ["team/api", "ana/api"]);
    assert_eq!(
        (row.into.as_deref(), row.state),
        (Some("next"), State::Ready)
    );
    let title = PullsMessage::Titled("Sign in".to_owned());
    settle(&mut app, &runtime, title.into());
    app.app.proposing.as_mut().unwrap().rows[1].is_chosen = false;
    settle(&mut app, &runtime, PullsMessage::Accepted.into());
    let made = app.app.proposing.as_ref().unwrap().rows[0].pull().cloned();
    assert_eq!(made.map(|pull| pull.number), Some(8));
}
