//! HTTP is mocked. No test here touches the network or needs a real token.

use std::sync::Arc;

use serde_json::{Value, json};
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use super::*;
use crate::model::{CheckState, MergeState, PrRole, ReviewState};
use crate::token::MemoryStore;
use crate::{DeviceFlowError, SecretString};

/// A client pointed at a mock server instead of GitHub, already holding a token.
async fn client(server: &MockServer) -> GitHub {
    let store = Arc::new(MemoryStore::default());
    store
        .save(
            PUBLIC_HOST,
            &StoredToken::permanent("youhide", SecretString::new("not-a-real-token")),
        )
        .expect("an in-memory store always saves");

    let github = GitHub::new(Endpoint::testing(&server.uri()), auth::CLIENT_ID, store);
    github.resume().await.expect("the stored token loads");
    github
}

/// A client with no token yet.
fn signed_out(server: &MockServer, store: Arc<MemoryStore>) -> GitHub {
    GitHub::new(Endpoint::testing(&server.uri()), auth::CLIENT_ID, store)
}

fn repo() -> RepoRef {
    RepoRef {
        host: PUBLIC_HOST.to_owned(),
        owner: "youhide".to_owned(),
        name: "hideGit".to_owned(),
    }
}

async fn responding(body: Value) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;
    server
}

fn rate_limit(remaining: u32) -> Value {
    json!({
        "limit": 5000,
        "cost": 9,
        "remaining": remaining,
        "resetAt": "2026-07-30T13:00:00Z",
    })
}

/// One pull request, in the shape the poll query asks for.
fn node(number: u64, author: &str) -> Value {
    json!({
        "number": number,
        "title": "feat: hunk staging",
        "url": format!("https://github.com/youhide/hideGit/pull/{number}"),
        "isDraft": false,
        "updatedAt": "2026-07-30T12:00:00Z",
        "author": { "login": author },
        "headRefName": "feat/graph",
        "isCrossRepository": false,
        "headRepository": { "nameWithOwner": "youhide/hideGit" },
        "baseRefName": "main",
        "mergeable": "MERGEABLE",
        "reviewDecision": "REVIEW_REQUIRED",
        "comments": { "totalCount": 2 },
        "reviewThreads": { "totalCount": 1 },
        "reviewRequests": { "nodes": [] },
        "assignees": { "nodes": [] },
        "latestReviews": { "nodes": [] },
        "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS" } } }] },
    })
}

fn poll_body(nodes: Vec<Value>) -> Value {
    json!({
        "data": {
            "viewer": { "login": "youhide" },
            "repository": { "pullRequests": { "nodes": nodes } },
            "rateLimit": rate_limit(4_991),
        }
    })
}

#[tokio::test]
async fn a_poll_returns_pull_requests_graded_against_the_viewer() {
    let server = responding(poll_body(vec![node(47, "youhide"), node(45, "someone")])).await;
    let github = client(&server).await;

    let result = github.pull_requests(&repo(), None).await.unwrap();
    let prs = result.data.expect("a successful poll carries data");

    assert_eq!(prs.len(), 2);
    assert_eq!(prs[0].number, 47);
    assert_eq!(prs[0].primary_role(), Some(PrRole::Author));
    assert_eq!(prs[0].checks, CheckState::Passing);
    assert_eq!(prs[0].merge, MergeState::Mergeable);
    assert_eq!(prs[0].review, ReviewState::Required);
    assert_eq!(prs[0].comments, 3, "issue comments plus review threads");

    assert_eq!(
        prs[1].primary_role(),
        None,
        "somebody else's pull request that does not involve you has no role"
    );
}

#[tokio::test]
async fn the_budget_rides_on_the_result_rather_than_costing_a_second_call() {
    let server = responding(poll_body(vec![])).await;
    let github = client(&server).await;

    let result = github.pull_requests(&repo(), None).await.unwrap();

    assert_eq!(result.budget.limit, 5_000);
    assert_eq!(result.budget.remaining, 4_991);
    assert!(result.budget.fraction_remaining() > 0.99);
}

#[tokio::test]
async fn graphql_polls_carry_no_cursor_because_there_is_nothing_conditional_to_carry() {
    let server = responding(poll_body(vec![])).await;
    let github = client(&server).await;

    let result = github.pull_requests(&repo(), None).await.unwrap();
    assert_eq!(result.cursor, PollCursor::none());
}

#[tokio::test]
async fn a_repository_the_token_cannot_see_is_not_a_repository_with_no_pull_requests() {
    // The case the whole NotInstalled variant exists for: GitHub answers a
    // repository the App is not installed on with a null repository and an
    // error beside it, and an empty sidebar would say the opposite of the truth.
    let server = responding(json!({
        "data": { "viewer": { "login": "youhide" }, "repository": null, "rateLimit": rate_limit(4_999) },
        "errors": [{ "type": "NOT_FOUND", "message": "Could not resolve to a Repository" }],
    }))
    .await;
    let github = client(&server).await;

    match github.pull_requests(&repo(), None).await {
        Err(ForgeError::NotInstalled { repo, install_url }) => {
            assert_eq!(repo.to_string(), "youhide/hideGit");
            assert_eq!(
                install_url,
                "https://github.com/apps/hidegit-github/installations/new"
            );
        }
        other => panic!("expected NotInstalled, got {other:?}"),
    }
}

#[tokio::test]
async fn a_partial_result_is_kept_rather_than_thrown_away() {
    // GitHub returns data *and* errors when one field of many was refused.
    // Discarding the response would drop every pull request over one
    // unreadable nested field.
    let server = responding(json!({
        "data": {
            "viewer": { "login": "youhide" },
            "repository": { "pullRequests": { "nodes": [node(47, "youhide")] } },
            "rateLimit": rate_limit(4_990),
        },
        "errors": [{ "message": "Although you appear to have the correct authorization credentials, the organisation has enabled OAuth App access restrictions" }],
    }))
    .await;
    let github = client(&server).await;

    let result = github.pull_requests(&repo(), None).await.unwrap();
    assert_eq!(result.data.expect("partial data survives").len(), 1);
}

#[tokio::test]
async fn a_null_node_beside_readable_ones_costs_only_itself() {
    let server = responding(json!({
        "data": {
            "viewer": { "login": "youhide" },
            "repository": { "pullRequests": { "nodes": [node(47, "youhide"), null] } },
            "rateLimit": rate_limit(4_990),
        }
    }))
    .await;
    let github = client(&server).await;

    let prs = github
        .pull_requests(&repo(), None)
        .await
        .unwrap()
        .data
        .unwrap();
    assert_eq!(prs.len(), 1);
}

#[tokio::test]
async fn an_expired_or_revoked_token_is_reported_as_not_signed_in() {
    // Distinguishable from every other failure because it is the one with an
    // obvious next action, and it is not "retry".
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "message": "Bad credentials",
            "documentation_url": "https://docs.github.com/graphql",
        })))
        .mount(&server)
        .await;
    let github = client(&server).await;

    assert!(matches!(
        github.pull_requests(&repo(), None).await,
        Err(ForgeError::NotAuthenticated(ForgeId::GitHub))
    ));
}

#[tokio::test]
async fn the_poll_asks_for_the_page_sizes_the_cost_was_reasoned_about_with() {
    // ADR-0006 prices the query on these numbers. A change here is a
    // rate-limit change, so it should fail a test rather than pass quietly.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(move |request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let variables = &body["variables"];

            assert_eq!(variables["page"], 50);
            assert_eq!(variables["nested"], 5);
            assert_eq!(variables["owner"], "youhide");
            assert_eq!(variables["name"], "hideGit");

            ResponseTemplate::new(200).set_body_json(poll_body(vec![]))
        })
        .mount(&server)
        .await;

    client(&server)
        .await
        .pull_requests(&repo(), None)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_detail_load_carries_the_body_and_the_reviews() {
    let mut node = node(47, "youhide");
    node["body"] = json!("Stages one hunk at a time.");
    node["additions"] = json!(48);
    node["deletions"] = json!(12);
    node["changedFiles"] = json!(2);
    node["commits"] = json!({
        "totalCount": 4,
        "nodes": [{ "commit": { "statusCheckRollup": { "state": "FAILURE" } } }],
    });
    node["latestReviews"] = json!({
        "nodes": [{
            "author": { "login": "someone" },
            "state": "CHANGES_REQUESTED",
            "submittedAt": "2026-07-30T11:00:00Z",
        }],
    });

    let server = responding(json!({
        "data": {
            "viewer": { "login": "youhide" },
            "repository": { "pullRequest": node },
            "rateLimit": rate_limit(4_995),
        }
    }))
    .await;

    let detail = client(&server)
        .await
        .pull_request(&repo(), 47)
        .await
        .unwrap();

    assert_eq!(detail.body, "Stages one hunk at a time.");
    assert_eq!(detail.additions, 48);
    assert_eq!(detail.deletions, 12);
    assert_eq!(detail.changed_files, 2);
    assert_eq!(detail.commits, 4);
    assert_eq!(detail.pr.checks, CheckState::Failing);
    assert_eq!(detail.reviews.len(), 1);
    assert_eq!(detail.reviews[0].author, "someone");
}

#[tokio::test]
async fn a_pull_request_number_that_does_not_exist_says_so() {
    let server = responding(json!({
        "data": {
            "viewer": { "login": "youhide" },
            "repository": { "pullRequest": null },
            "rateLimit": rate_limit(4_999),
        }
    }))
    .await;

    match client(&server).await.pull_request(&repo(), 9_999).await {
        Err(ForgeError::Api { status: 404, .. }) => {}
        other => panic!("expected a 404, got {other:?}"),
    }
}

#[tokio::test]
async fn the_current_user_is_read_from_the_token_rather_than_configured() {
    let server = responding(json!({
        "data": { "viewer": { "login": "youhide", "name": "Youri", "avatarUrl": "https://example.invalid/a.png" } }
    }))
    .await;

    let identity = client(&server).await.current_user().await.unwrap();
    assert_eq!(identity.login, "youhide");
    assert_eq!(identity.name.as_deref(), Some("Youri"));
}

#[test]
fn detection_claims_only_the_host_it_can_be_sure_of() {
    // A self-hosted instance lives on an arbitrary domain and no static method
    // can recognise one; claiming `github.example.com` would be a guess that
    // sends a token to whoever owns it.
    assert!(GitHub::detect("git@github.com:youhide/hideGit.git").is_some());
    assert!(GitHub::detect("https://github.com/youhide/hideGit").is_some());
    assert!(GitHub::detect("https://gitlab.com/youhide/hideGit").is_none());
    assert!(GitHub::detect("https://github.example.com/youhide/hideGit").is_none());
    assert!(GitHub::detect("/srv/git/hideGit.git").is_none());
}

#[tokio::test]
async fn every_web_target_builds_a_url_on_the_configured_host() {
    let server = MockServer::start().await;
    let github = client(&server).await;
    let repo = repo();

    assert_eq!(
        github.web_url(&repo, WebTarget::Repository),
        "https://github.com/youhide/hideGit"
    );
    assert_eq!(
        github.web_url(&repo, WebTarget::PullRequest(47)),
        "https://github.com/youhide/hideGit/pull/47"
    );
    assert_eq!(
        github.web_url(
            &repo,
            WebTarget::NewPullRequest {
                head: "feat/graph".to_owned(),
                fork: None,
                base: Some("main".to_owned()),
                title: String::new(),
                body: String::new(),
            }
        ),
        "https://github.com/youhide/hideGit/compare/main...feat/graph?expand=1"
    );
    // Pinned in full, because this one is not derivable from anything in the
    // repository: GitHub generated the slug at registration and it does not
    // match the project's name. The first version of this line guessed
    // `hidegit` and led to a 404.
    assert_eq!(
        github.web_url(&repo, WebTarget::Install),
        "https://github.com/apps/hidegit-github/installations/new"
    );
}

#[tokio::test]
async fn another_host_produces_urls_on_that_host() {
    let server = MockServer::start().await;
    let endpoint = Endpoint {
        host: "github.example.com".to_owned(),
        api: server.uri(),
        oauth: server.uri(),
    };
    let github = GitHub::new(endpoint, auth::CLIENT_ID, Arc::new(MemoryStore::default()));

    let repo = RepoRef {
        host: "github.example.com".to_owned(),
        owner: "team".to_owned(),
        name: "thing".to_owned(),
    };

    assert_eq!(
        github.web_url(&repo, WebTarget::PullRequest(3)),
        "https://github.example.com/team/thing/pull/3"
    );
}

// ---- authentication ------------------------------------------------------

/// Answers `/user`-shaped GraphQL viewer queries with `login`.
async fn viewer_server(login: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "viewer": { "login": login, "name": null, "avatarUrl": null } }
        })))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn a_personal_access_token_is_proved_before_it_is_stored() {
    // Reading the login is the first request the new credential makes, which
    // is also what tells a user their pasted token actually works.
    let server = viewer_server("youhide").await;
    let store = Arc::new(MemoryStore::default());
    let github = signed_out(&server, store.clone());

    let identity = github
        .authenticate(AuthFlow::Token(SecretString::new("ghp_pasted")))
        .await
        .unwrap();

    assert_eq!(identity.login, "youhide");

    let stored = store.load(PUBLIC_HOST).unwrap().expect("it was saved");
    assert_eq!(stored.login, "youhide");
    assert_eq!(stored.access.expose(), "ghp_pasted");
    assert_eq!(
        stored.expires_at, None,
        "a personal access token has no expiry hideGit can see, and none is invented"
    );
}

#[tokio::test]
async fn a_token_that_cannot_name_its_owner_is_neither_kept_nor_stored() {
    // Holding on to it would make every later call fail identically, with no
    // sign of why.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(
            ResponseTemplate::new(401).set_body_json(json!({ "message": "Bad credentials" })),
        )
        .mount(&server)
        .await;

    let store = Arc::new(MemoryStore::default());
    let github = signed_out(&server, store.clone());

    let outcome = github
        .authenticate(AuthFlow::Token(SecretString::new("ghp_wrong")))
        .await;

    assert!(matches!(
        outcome,
        Err(ForgeError::NotAuthenticated(ForgeId::GitHub))
    ));
    assert_eq!(store.load(PUBLIC_HOST).unwrap(), None, "nothing is stored");
}

#[tokio::test]
async fn the_device_flow_shows_a_code_before_it_starts_waiting_for_it() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/login/device/code"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "device_code": "d-code",
            "user_code": "WDJB-MJHT",
            "verification_uri": "https://github.com/login/device",
            "expires_in": 900,
            "interval": 1,
        })))
        .mount(&server)
        .await;

    // Pending once, then issued: the ordinary shape of the flow, and the reason
    // a code has to be on screen before polling begins.
    Mock::given(method("POST"))
        .and(path("/login/oauth/access_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "error": "authorization_pending",
            "error_description": "The authorization request is still pending",
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/login/oauth/access_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "ghu_issued",
            "token_type": "bearer",
            "expires_in": 28_800,
            "refresh_token": "ghr_issued",
            "refresh_token_expires_in": 15_811_200,
        })))
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "viewer": { "login": "youhide", "name": null, "avatarUrl": null } }
        })))
        .mount(&server)
        .await;

    let store = Arc::new(MemoryStore::default());
    let github = signed_out(&server, store.clone());

    let seen = Arc::new(std::sync::Mutex::new(None));
    let recorder = seen.clone();

    let identity = github
        .authenticate(AuthFlow::Device(Box::new(move |code| {
            *recorder.lock().unwrap() = Some(code);
        })))
        .await
        .unwrap();

    let code = seen.lock().unwrap().clone().expect("a code was announced");
    assert_eq!(code.user_code, "WDJB-MJHT");
    assert_eq!(code.verification_uri, "https://github.com/login/device");

    assert_eq!(identity.login, "youhide");
    let stored = store.load(PUBLIC_HOST).unwrap().unwrap();
    assert_eq!(stored.access.expose(), "ghu_issued");
    assert!(
        stored.refresh.is_some(),
        "a GitHub App's user token expires, so the refresh token is kept with it"
    );
    assert!(stored.expires_at.is_some());
}

#[tokio::test]
async fn each_way_the_device_flow_can_end_is_reported_as_itself() {
    // Each of these is a different sentence to show somebody staring at a code
    // they just typed. "Authorisation failed" would throw away the useful part.
    for (error, expected) in [
        ("expired_token", DeviceFlowError::Expired),
        ("access_denied", DeviceFlowError::Denied),
        ("device_flow_disabled", DeviceFlowError::Disabled),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/login/device/code"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "device_code": "d-code",
                "user_code": "WDJB-MJHT",
                "verification_uri": "https://github.com/login/device",
                "expires_in": 900,
                "interval": 1,
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/login/oauth/access_token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "error": error })))
            .mount(&server)
            .await;

        let github = signed_out(&server, Arc::new(MemoryStore::default()));
        let outcome = github
            .authenticate(AuthFlow::Device(Box::new(|_| {})))
            .await;

        match outcome {
            Err(ForgeError::DeviceFlow(got)) => assert_eq!(got, expected, "for {error}"),
            other => panic!("expected {expected:?} for {error}, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_session_resumes_from_the_keychain_without_asking_github_who_you_are() {
    // A restart should not cost a request, and it should not cost the user a
    // sign-in.
    let server = MockServer::start().await;
    let store = Arc::new(MemoryStore::default());
    store
        .save(
            PUBLIC_HOST,
            &StoredToken::permanent("youhide", SecretString::new("ghp_stored")),
        )
        .unwrap();

    let identity = signed_out(&server, store)
        .resume()
        .await
        .unwrap()
        .expect("a stored session resumes");

    assert_eq!(identity.login, "youhide");
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        0,
        "resuming spends no request"
    );
}

#[tokio::test]
async fn a_first_run_resumes_to_nothing_rather_than_to_an_error() {
    let server = MockServer::start().await;
    let github = signed_out(&server, Arc::new(MemoryStore::default()));

    assert_eq!(github.resume().await.unwrap(), None);
}

#[tokio::test]
async fn an_expiring_token_is_refreshed_on_the_way_back_in() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login/oauth/access_token"))
        .and(body_string_contains("refresh_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "ghu_fresh",
            "token_type": "bearer",
            "expires_in": 28_800,
            "refresh_token": "ghr_fresh",
        })))
        .mount(&server)
        .await;

    let store = Arc::new(MemoryStore::default());
    store
        .save(
            PUBLIC_HOST,
            &StoredToken {
                login: "youhide".to_owned(),
                access: SecretString::new("ghu_stale"),
                // Already past. The margin means even a token a minute from
                // expiry is refreshed rather than raced.
                expires_at: Some(crate::token::to_unix(
                    time::OffsetDateTime::now_utc() - time::Duration::minutes(5),
                )),
                refresh: Some(SecretString::new("ghr_stale")),
                refresh_expires_at: None,
            },
        )
        .unwrap();

    let identity = signed_out(&server, store.clone())
        .resume()
        .await
        .unwrap()
        .expect("a refreshable session resumes");

    assert_eq!(identity.login, "youhide");

    let stored = store.load(PUBLIC_HOST).unwrap().unwrap();
    assert_eq!(stored.access.expose(), "ghu_fresh");
    assert_eq!(
        stored.login, "youhide",
        "the login survives a refresh rather than costing a request to relearn"
    );
}

#[tokio::test]
async fn a_refresh_token_github_will_not_honour_ends_the_session() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login/oauth/access_token"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "error": "bad_refresh_token" })),
        )
        .mount(&server)
        .await;

    let store = Arc::new(MemoryStore::default());
    store
        .save(
            PUBLIC_HOST,
            &StoredToken {
                login: "youhide".to_owned(),
                access: SecretString::new("ghu_stale"),
                expires_at: Some(crate::token::to_unix(
                    time::OffsetDateTime::now_utc() - time::Duration::minutes(5),
                )),
                refresh: Some(SecretString::new("ghr_revoked")),
                refresh_expires_at: None,
            },
        )
        .unwrap();

    assert!(matches!(
        signed_out(&server, store).resume().await,
        Err(ForgeError::NotAuthenticated(ForgeId::GitHub))
    ));
}

#[tokio::test]
async fn signing_out_forgets_the_token_here_and_in_the_keychain() {
    let server = viewer_server("youhide").await;
    let store = Arc::new(MemoryStore::default());
    let github = signed_out(&server, store.clone());

    github
        .authenticate(AuthFlow::Token(SecretString::new("ghp_pasted")))
        .await
        .unwrap();
    assert!(store.load(PUBLIC_HOST).unwrap().is_some());

    github.sign_out().await.unwrap();
    assert_eq!(store.load(PUBLIC_HOST).unwrap(), None);
    assert_eq!(github.resume().await.unwrap(), None);
}

// ---- creating a pull request ------------------------------------------
//
// The write half of the forge layer, and the only method here that had no
// test at all.

fn draft_pr() -> NewPullRequest {
    NewPullRequest {
        title: "Lane colours".to_owned(),
        body: "Fixes the stain on light backgrounds.".to_owned(),
        head: "feat/lanes".to_owned(),
        fork: None,
        base: "main".to_owned(),
        draft: false,
    }
}

/// The `user` object as the REST schema actually shapes it.
///
/// Every URL field is required and typed, so a two-key stand-in does not
/// deserialise — which is worth knowing rather than working around, since it is
/// the same shape a real response carries.
fn author_json(login: &str) -> Value {
    let root = format!("https://github.com/{login}");
    json!({
        "login": login,
        "id": 7,
        "node_id": "U_kgDOAA",
        "avatar_url": format!("{root}.png"),
        "gravatar_id": "",
        "url": format!("https://api.github.com/users/{login}"),
        "html_url": root,
        "followers_url": format!("https://api.github.com/users/{login}/followers"),
        "following_url": format!("https://api.github.com/users/{login}/following"),
        "gists_url": format!("https://api.github.com/users/{login}/gists"),
        "starred_url": format!("https://api.github.com/users/{login}/starred"),
        "subscriptions_url": format!("https://api.github.com/users/{login}/subscriptions"),
        "organizations_url": format!("https://api.github.com/users/{login}/orgs"),
        "repos_url": format!("https://api.github.com/users/{login}/repos"),
        "events_url": format!("https://api.github.com/users/{login}/events"),
        "received_events_url": format!("https://api.github.com/users/{login}/received_events"),
        "type": "User",
        "site_admin": false,
    })
}

/// A mock server answering the REST endpoint pull requests are created on.
async fn creating(body: Value) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/repos/youhide/hideGit/pulls"))
        .respond_with(ResponseTemplate::new(201).set_body_json(body))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn a_created_pull_request_answers_with_what_the_forge_made() {
    // The forge decides the number and the URL, and may normalise the title.
    // Echoing the draft back would show the user what they asked for rather
    // than what exists.
    let server = creating(json!({
        "id": 1,
        "number": 42,
        "url": "https://api.github.com/repos/youhide/hideGit/pulls/42",
        "head": { "ref": "feat/lanes", "sha": "a3f9c21" },
        "base": { "ref": "main", "sha": "b7e2d10" },
        "title": "Lane colours (normalised)",
        "html_url": "https://github.com/youhide/hideGit/pull/42",
        "user": author_json("youhide"),
        "draft": true,
    }))
    .await;
    let github = client(&server).await;

    let created = github
        .create_pull_request(&repo(), draft_pr())
        .await
        .expect("the mock answers");

    assert_eq!(created.number, 42);
    assert_eq!(created.title, "Lane colours (normalised)");
    assert_eq!(created.url, "https://github.com/youhide/hideGit/pull/42");
    assert_eq!(created.author, "youhide");
    // Asked for false, and the forge said true — the forge wins.
    assert!(created.draft);
    // Branches come from the draft: they are what was asked for, and the
    // response describes them in a shape this layer does not read.
    assert_eq!(created.head, "feat/lanes");
    assert_eq!(created.base, "main");
}

#[tokio::test]
async fn a_new_pull_request_invents_no_review_or_check_state() {
    // A pull request one second old has no review decision and no checks that
    // have reported. Guessing here would show a green tick before anything had
    // run, and the poll that follows is what fills these in.
    let server = creating(json!({
        "id": 1,
        "number": 42,
        "url": "https://api.github.com/repos/youhide/hideGit/pulls/42",
        "head": { "ref": "feat/lanes", "sha": "a3f9c21" },
        "base": { "ref": "main", "sha": "b7e2d10" },
        "title": "Lane colours",
        "html_url": "https://github.com/youhide/hideGit/pull/42",
        "user": author_json("youhide"),
        "draft": false,
    }))
    .await;
    let github = client(&server).await;

    let created = github
        .create_pull_request(&repo(), draft_pr())
        .await
        .expect("the mock answers");

    assert_eq!(created.review, ReviewState::NotRequired);
    assert_eq!(created.checks, CheckState::None);
    assert_eq!(created.merge, MergeState::Unknown);
    assert_eq!(created.comments, 0);
    // You opened it, so you are its author and it belongs in your panel.
    assert!(created.roles.contains(&PrRole::Author));
}

#[tokio::test]
async fn a_response_missing_the_optional_fields_falls_back_rather_than_failing() {
    // `title`, `html_url`, `user` and `draft` are all optional in the REST
    // schema, and the fallbacks for them are defensive code no test had run.
    let server = creating(json!({
        "id": 1,
        "number": 42,
        "url": "https://api.github.com/repos/youhide/hideGit/pulls/42",
        "head": { "ref": "feat/lanes", "sha": "a3f9c21" },
        "base": { "ref": "main", "sha": "b7e2d10" },
    }))
    .await;
    let github = client(&server).await;

    let created = github
        .create_pull_request(&repo(), draft_pr())
        .await
        .expect("a sparse response is still a created pull request");

    assert_eq!(created.number, 42);
    // No title from the forge, so the one that was asked for.
    assert_eq!(created.title, "Lane colours");
    // No URL, so the repository page — which at least lands somewhere useful.
    assert_eq!(created.url, "https://github.com/youhide/hideGit");
    assert_eq!(created.author, "ghost");
    assert!(
        !created.draft,
        "and the draft flag falls back to what was asked"
    );
}

#[tokio::test]
async fn a_refused_creation_is_reported_rather_than_invented() {
    // The common real failure: a pull request for that branch pair already
    // exists. Returning a fabricated `PullRequest` here would put a row in the
    // panel for something that was never created.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/repos/youhide/hideGit/pulls"))
        .respond_with(ResponseTemplate::new(422).set_body_json(json!({
            "message": "Validation Failed",
        })))
        .mount(&server)
        .await;
    let github = client(&server).await;

    let error = github
        .create_pull_request(&repo(), draft_pr())
        .await
        .expect_err("422 is not a created pull request");

    assert!(
        matches!(error, ForgeError::Api { status: 422, .. }),
        "got {error:?}"
    );
}

/// A token of a GitHub App is good for eight hours, and hideGit is left open for
/// longer than that.
#[tokio::test]
async fn a_token_that_runs_out_while_hidegit_is_open_is_replaced() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login/oauth/access_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "ghu_next",
            "expires_in": 28_800,
            "refresh_token": "ghr_next",
            "refresh_token_expires_in": 15_811_200,
        })))
        // Every refresh token is good once, so two at a time would sign out.
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(|request: &Request| {
            let with = request.headers.get("authorization").unwrap();
            if with.to_str().unwrap().contains("ghu_next") {
                ResponseTemplate::new(200).set_body_json(poll_body(vec![]))
            } else {
                ResponseTemplate::new(401).set_body_json(json!({ "message": "Bad credentials" }))
            }
        })
        .mount(&server)
        .await;

    let store = Arc::new(MemoryStore::default());
    let github = signed_out(&server, store.clone());
    github.adopt(&StoredToken {
        login: "youhide".to_owned(),
        access: SecretString::new("ghu_first"),
        expires_at: Some(crate::token::to_unix(time::OffsetDateTime::now_utc())),
        refresh: Some(SecretString::new("ghr_first")),
        refresh_expires_at: None,
    });
    let (here, there) = (repo(), repo());
    let (one, two) = tokio::join!(
        github.pull_requests(&here, None),
        github.pull_requests(&there, None)
    );
    one.unwrap();
    two.unwrap();
    let kept = store.load(PUBLIC_HOST).unwrap().unwrap();
    assert_eq!(kept.access.expose(), "ghu_next");
}

/// The refresh token is not what was wrong, and signing in again would be asked for
/// nothing.
#[tokio::test]
async fn a_session_survives_being_opened_without_a_network() {
    let store = Arc::new(MemoryStore::default());
    let token = StoredToken {
        login: "youhide".to_owned(),
        access: SecretString::new("ghu_first"),
        expires_at: Some(crate::token::to_unix(time::OffsetDateTime::now_utc())),
        refresh: Some(SecretString::new("ghr_first")),
        refresh_expires_at: None,
    };
    store.save(PUBLIC_HOST, &token).unwrap();
    // Nobody listens there.
    let nowhere = Endpoint::testing("http://127.0.0.1:9");
    let github = GitHub::new(nowhere, auth::CLIENT_ID, store);
    let who = github.resume().await.unwrap().expect("still signed in");
    assert_eq!(who.login, "youhide");
}

/// Once each, and when to ask again is for the schedule to say. Asking on at once is
/// what GitHub blocks people for.
#[tokio::test]
async fn a_server_that_says_no_is_not_asked_again_at_once() {
    for (status, message) in [
        (403, "You have exceeded a secondary rate limit"),
        (429, "API rate limit exceeded for user ID 1."),
        (500, "Server Error"),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(status).set_body_json(json!({ "message": message })),
            )
            .expect(1)
            .mount(&server)
            .await;
        let error = client(&server).await.pull_requests(&repo(), None).await;
        assert_eq!(
            error.unwrap_err().to_string(),
            format!("{status}: {message}")
        );
    }
}

/// GitHub sends the request on, and what is in it has to go along.
#[tokio::test]
async fn a_pull_request_is_opened_on_a_repository_that_was_renamed() {
    let server = MockServer::start().await;
    let there = format!("{}/repositories/1/pulls", server.uri());
    Mock::given(path("/repos/youhide/hideGit/pulls"))
        .respond_with(ResponseTemplate::new(307).insert_header("location", there))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/repositories/1/pulls"))
        .and(body_string_contains(draft_pr().title))
        .respond_with(ResponseTemplate::new(422).set_body_json(json!({ "message": "got it" })))
        .expect(1)
        .mount(&server)
        .await;
    let github = client(&server).await;
    let answer = github.create_pull_request(&repo(), draft_pr()).await;
    assert_eq!(answer.unwrap_err().to_string(), "422: got it");
}

/// The token goes along with a request, so it is only sent on to the same server.
#[tokio::test]
async fn a_request_is_not_sent_on_to_somebody_else() {
    let (server, other) = (MockServer::start().await, MockServer::start().await);
    Mock::given(path("/repos/youhide/hideGit/pulls"))
        .respond_with(
            ResponseTemplate::new(307)
                .insert_header("location", format!("{}/repositories/1/pulls", other.uri())),
        )
        .mount(&server)
        .await;
    let github = client(&server).await;
    assert!(
        github
            .create_pull_request(&repo(), draft_pr())
            .await
            .is_err()
    );
    assert!(other.received_requests().await.unwrap().is_empty());
}

/// It would be the last one, because the next waits for its answer.
#[tokio::test]
async fn a_server_that_never_answers_is_given_up_on() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(60)))
        .mount(&server)
        .await;
    let github = client(&server)
        .await
        .patient_for(Duration::from_millis(200));
    let (here, asked) = (repo(), Duration::from_secs(20));
    let answer = tokio::time::timeout(asked, github.pull_requests(&here, None)).await;
    assert!(matches!(
        answer.expect("it gives up"),
        Err(ForgeError::Network { .. })
    ));
}

/// A small Linux has none until `ca-certificates` is installed. The variables are the
/// ones OpenSSL reads, and are set for a process of their own.
#[test]
fn without_root_certificates_the_forge_is_out_of_reach_and_nothing_else() {
    const HERE: &str = "HIDEGIT_TEST_NO_CERTIFICATES";
    if std::env::var_os(HERE).is_none() {
        let this =
            "github::tests::without_root_certificates_the_forge_is_out_of_reach_and_nothing_else";
        // Neither of the two has a certificate in it.
        let nothing = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let ended = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", this, "--nocapture"])
            .env(HERE, "1")
            .env("SSL_CERT_FILE", nothing.join("Cargo.toml"))
            .env("SSL_CERT_DIR", nothing.join("src"))
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&ended.stdout);
        assert!(
            ended.status.success() && said.contains("1 passed"),
            "{said}"
        );
        return;
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let github = GitHub::public(Arc::new(MemoryStore::default()));
        assert!(github.resume().await.unwrap().is_none());
        let answer = github.pull_requests(&repo(), None).await;
        let Err(ForgeError::Network { source, .. }) = answer else {
            panic!("{answer:?}");
        };
        let mut said = source.to_string();
        let mut under = source.source();
        while let Some(error) = under {
            said += &error.to_string();
            under = error.source();
        }
        assert!(said.contains("certificates"), "{said}");
    });
}

/// What GitHub answers everything with, but for what needs only a good token.
async fn refusing(status: u16, message: &str, is_token_good: bool) -> MockServer {
    let server = MockServer::start().await;
    let limit = if is_token_good { 200 } else { 401 };
    let about = if is_token_good { "" } else { BAD_TOKEN };
    Mock::given(method("GET"))
        .and(path("/rate_limit"))
        .respond_with(ResponseTemplate::new(limit).set_body_json(json!({ "message": about })))
        .mount(&server)
        .await;
    for verb in ["POST", "PATCH"] {
        Mock::given(method(verb))
            .respond_with(
                ResponseTemplate::new(status).set_body_json(json!({ "message": message })),
            )
            .mount(&server)
            .await;
    }
    server
}

fn may_not<T: std::fmt::Debug>(answer: Result<T, ForgeError>, wanted: Permission, words: &str) {
    match answer {
        Err(ForgeError::NotPermitted {
            repo,
            what,
            settings_url,
            said,
        }) => {
            assert_eq!((what, said.as_str()), (wanted, words));
            assert_eq!(repo.to_string(), "youhide/hideGit");
            assert!(settings_url.starts_with("https://github.com/apps/"));
        }
        other => panic!("expected NotPermitted, got {other:?}"),
    }
}

/// GitHub says 401 for both. Being signed out would be said of every repository.
#[tokio::test]
async fn a_missing_permission_is_not_the_end_of_the_session() {
    let words = "You are not allowed";
    let server = refusing(401, words, true).await;
    let github = client(&server).await;
    let read = Permission::ReadPullRequests;
    may_not(github.pull_requests(&repo(), None).await, read, words);
    may_not(github.pull_request(&repo(), 47).await, read, words);

    let server = refusing(401, words, false).await;
    let github = client(&server).await;
    assert!(matches!(
        github.pull_requests(&repo(), None).await,
        Err(ForgeError::NotAuthenticated(_))
    ));
}

#[tokio::test]
async fn an_app_that_may_not_write_is_told_apart_from_other_refusals() {
    let words = "Resource not accessible by integration";
    let github = client(&refusing(403, words, true).await).await;
    let write = Permission::WritePullRequests;
    may_not(
        github.create_pull_request(&repo(), draft_pr()).await,
        write,
        words,
    );
    may_not(
        github.describe_pull_request(&repo(), 47, "text").await,
        write,
        words,
    );

    let slow = "You have exceeded a secondary rate limit";
    let github = client(&refusing(403, slow, true).await).await;
    let refused = github.create_pull_request(&repo(), draft_pr()).await;
    assert!(matches!(refused, Err(ForgeError::Api { status: 403, .. })));
}

#[tokio::test]
async fn a_repository_that_may_not_be_read_is_not_one_without_hidegit() {
    let words = "Resource not accessible by integration";
    let error = json!([{ "type": "FORBIDDEN", "path": ["repository"], "message": words }]);
    let data = |repository: Value| {
        json!({
            "viewer": { "login": "youhide" },
            "repository": repository,
            "rateLimit": rate_limit(4_999),
        })
    };
    for data in [
        data(Value::Null),
        data(json!({ "pullRequests": null })),
        Value::Null,
    ] {
        let server = responding(json!({ "data": data, "errors": error })).await;
        let github = client(&server).await;
        let read = Permission::ReadPullRequests;
        may_not(github.pull_requests(&repo(), None).await, read, words);
    }
}

#[tokio::test]
async fn checks_that_may_not_be_read_are_not_the_same_as_none() {
    let mut hidden = node(47, "youhide");
    hidden["commits"]["nodes"][0]["commit"]["statusCheckRollup"] = Value::Null;
    let mut body = poll_body(vec![hidden, node(48, "youhide")]);
    let mut checks = Vec::new();
    for errors in [
        json!([]),
        json!([{
            "type": "FORBIDDEN",
            "path": ["repository", "pullRequests", "nodes", 0, "commits", "nodes", 0,
                     "commit", "statusCheckRollup"],
            "message": "Resource not accessible by integration",
        }]),
    ] {
        body["errors"] = errors;
        let server = responding(body.clone()).await;
        let polled = client(&server).await.pull_requests(&repo(), None).await;
        let polled = polled.unwrap().data.unwrap();
        checks.push((polled[0].checks, polled[1].checks));
    }
    let passing = CheckState::Passing;
    let wanted = [
        (CheckState::None, passing),
        (CheckState::Unreadable, passing),
    ];
    assert_eq!(checks, wanted);
}

#[tokio::test]
async fn the_text_of_a_pull_request_is_changed_and_nothing_else() {
    let server = MockServer::start().await;
    let made = json!({
        "url": "https://api.github.com/repos/youhide/hideGit/pulls/48",
        "id": 1,
        "number": 48,
        "head": { "ref": "a", "sha": "0" },
        "base": { "ref": "b", "sha": "0" },
    });
    Mock::given(method("PATCH"))
        .and(path("/repos/youhide/hideGit/pulls/48"))
        .respond_with(move |request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(body, json!({ "body": "With youhide/other#3" }));
            ResponseTemplate::new(200).set_body_json(&made)
        })
        .expect(1)
        .mount(&server)
        .await;
    let github = client(&server).await;
    let text = "With youhide/other#3";
    let changed = github.describe_pull_request(&repo(), 48, text).await;
    changed.unwrap();
}

#[tokio::test]
async fn the_page_for_a_new_pull_request_has_all_of_it_and_opens() {
    let github = client(&responding(json!({})).await).await;
    let page = |body: &str| {
        let target = WebTarget::NewPullRequest {
            head: "feat/a&b".to_owned(),
            fork: None,
            base: Some("main".to_owned()),
            title: "Ação: 1 + 1?".to_owned(),
            body: body.to_owned(),
        };
        github.web_url(&repo(), target)
    };
    let start = "https://github.com/youhide/hideGit/compare/main...feat/a%26b?expand=1\
                 &title=A%C3%A7%C3%A3o%3A%201%20%2B%201%3F";
    assert_eq!(page("one\n#two"), format!("{start}&body=one%0A%23two"));
    assert_eq!(page(&"x".repeat(9_000)), start, "a server refuses more");
}

fn fork() -> RepoRef {
    RepoRef {
        owner: "somebody".to_owned(),
        ..repo()
    }
}

/// `node`, from a branch in the repository called `head_repo`, or in one that is gone.
fn node_from(number: u64, head_repo: Option<&str>) -> Value {
    let mut node = node(number, "somebody");
    node["isCrossRepository"] = json!(true);
    node["headRepository"] = head_repo.map_or(Value::Null, |name| json!({ "nameWithOwner": name }));
    node
}

#[tokio::test]
async fn a_branch_of_the_same_name_in_a_fork_is_another_branch() {
    let server = responding(poll_body(vec![
        node_from(50, Some("somebody/hideGit")),
        node_from(51, None),
        node(47, "youhide"),
    ]))
    .await;
    let github = client(&server).await;
    let polled = github.pull_requests(&repo(), None).await.unwrap();
    let polled = polled.data.unwrap();
    let repos: Vec<_> = polled.iter().map(|pull| pull.head_repo.clone()).collect();
    assert_eq!(repos, [Some(fork()), None, Some(repo())]);

    let from = async |head: &RepoRef| {
        let found = github.pull_requests_from(&repo(), head, "feat/graph").await;
        let numbers = found.unwrap().into_iter().map(|pull| pull.number);
        numbers.collect::<Vec<_>>()
    };
    assert_eq!(from(&repo()).await, [47]);
    assert_eq!(from(&fork()).await, [50]);
    let written = RepoRef {
        name: "HIDEGIT".to_owned(),
        ..fork()
    };
    assert_eq!(from(&written).await, [50], "GitHub takes either");
    let sent = server.received_requests().await.unwrap();
    let asked: Value = serde_json::from_slice(&sent.last().unwrap().body).unwrap();
    assert_eq!(asked["variables"]["branch"], "feat/graph");
    let document = asked["query"].as_str().unwrap();
    assert!(document.contains("headRefName: $branch"), "{document}");
}

#[tokio::test]
async fn a_pull_request_after_a_rename_is_still_from_the_repository() {
    // The remote has the old address, and GitHub answers with the new name.
    let mut renamed = node(47, "youhide");
    renamed["headRepository"]["nameWithOwner"] = json!("youhide/new-name");
    let github = client(&responding(poll_body(vec![renamed])).await).await;
    let repo = repo();
    let found = github.pull_requests_from(&repo, &repo, "feat/graph").await;
    assert_eq!(found.unwrap().len(), 1);
}

/// What GitHub answers when it does not open one, with `why`.
async fn not_opening(why: &str, open: Vec<Value>) -> MockServer {
    let server = responding(poll_body(open)).await;
    let refused = json!({
        "message": "Validation Failed",
        "errors": [{ "resource": "PullRequest", "code": "custom", "message": why }],
    });
    Mock::given(method("POST"))
        .and(path("/repos/youhide/hideGit/pulls"))
        .respond_with(ResponseTemplate::new(422).set_body_json(refused))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn one_that_is_there_already_is_found_and_not_a_failure() {
    let draft = || NewPullRequest {
        head: "feat/graph".to_owned(),
        ..draft_pr()
    };
    let why = "A pull request already exists for youhide:feat/graph.";
    let theirs = node_from(50, Some("somebody/hideGit"));
    let server = not_opening(why, vec![theirs.clone(), node(47, "youhide")]).await;
    let refused = client(&server)
        .await
        .create_pull_request(&repo(), draft())
        .await;
    assert!(
        matches!(&refused, Err(ForgeError::AlreadyOpen(pull)) if pull.number == 47),
        "{refused:?}"
    );

    // Refused for something else, with a pull request of somebody else beside it.
    let server = not_opening("No commits between main and feat/graph", vec![theirs]).await;
    let refused = client(&server)
        .await
        .create_pull_request(&repo(), draft())
        .await;
    assert_eq!(
        refused.unwrap_err().to_string(),
        "422: Validation Failed: No commits between main and feat/graph"
    );
}

#[tokio::test]
async fn a_branch_in_a_fork_is_named_with_its_owner() {
    let server = MockServer::start().await;
    let made = json!({
        "url": "https://api.github.com/repos/youhide/hideGit/pulls/48",
        "id": 1,
        "number": 48,
        "head": { "ref": "feat/lanes", "sha": "0" },
        "base": { "ref": "main", "sha": "0" },
    });
    Mock::given(method("POST"))
        .and(path("/repos/youhide/hideGit/pulls"))
        .and(body_string_contains("\"head\":\"somebody:feat/lanes\""))
        .respond_with(ResponseTemplate::new(201).set_body_json(made))
        .expect(1)
        .mount(&server)
        .await;
    let github = client(&server).await;
    let draft = NewPullRequest {
        fork: Some(fork()),
        ..draft_pr()
    };
    let made = github.create_pull_request(&repo(), draft).await.unwrap();
    assert!(made.is_from(&fork(), "feat/lanes") && !made.is_from(&repo(), "feat/lanes"));
    let page = WebTarget::NewPullRequest {
        head: "feat/lanes".to_owned(),
        fork: Some(fork()),
        base: Some("main".to_owned()),
        title: String::new(),
        body: String::new(),
    };
    assert_eq!(
        github.web_url(&repo(), page),
        "https://github.com/youhide/hideGit/compare/main...somebody:feat/lanes?expand=1"
    );
}

#[tokio::test]
async fn what_a_repository_was_forked_from_is_told_the_nearest_first() {
    let far = json!({ "nameWithOwner": "first/hideGit", "defaultBranchRef": null });
    let near = json!({
        "nameWithOwner": "team/hideGit",
        "defaultBranchRef": { "name": "next" },
        "parent": far,
    });
    let answer = |parent: Value| json!({ "data": { "repository": { "parent": parent } } });
    let github = client(&responding(answer(near)).await).await;
    let of = |owner: &str, trunk: Option<&str>| Project {
        repo: RepoRef {
            owner: owner.to_owned(),
            ..repo()
        },
        trunk: trunk.map(str::to_owned),
    };
    let found = github.forked_from(&repo()).await.unwrap();
    assert_eq!(found, [of("team", Some("next")), of("first", None)]);

    let github = client(&responding(answer(Value::Null)).await).await;
    assert_eq!(github.forked_from(&repo()).await.unwrap(), []);
    let unseen = responding(json!({ "data": { "repository": null } })).await;
    let refused = client(&unseen).await.forked_from(&repo()).await;
    assert!(matches!(refused, Err(ForgeError::NotInstalled { .. })));
}

/// One's own was not in the list of a project with many, which looked as if there were none.
#[tokio::test]
async fn ones_own_are_asked_for_where_there_are_more_than_a_poll_reads() {
    let polled = async |count: u64| {
        let server = MockServer::start().await;
        let answer = move |request: &Request| {
            let asked: Value = serde_json::from_slice(&request.body).unwrap();
            if asked["variables"]["owner"].is_string() {
                let all = (100..100 + count).map(|number| node(number, "somebody"));
                return ResponseTemplate::new(200).set_body_json(poll_body(all.collect()));
            }
            let mine = [
                (7, "YouHide/hidegit"),
                (8, "youhide/other"),
                (100, "youhide/hideGit"),
            ];
            let mine = mine.map(|(number, of)| {
                let mut one = node(number, "youhide");
                one["baseRepository"] = json!({ "nameWithOwner": of });
                one
            });
            let viewer = json!({ "login": "youhide", "pullRequests": { "nodes": mine } });
            let data = json!({ "viewer": viewer, "rateLimit": rate_limit(4_000) });
            ResponseTemplate::new(200).set_body_json(json!({ "data": data }))
        };
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(answer)
            .mount(&server)
            .await;
        let polled = client(&server).await.pull_requests(&repo(), None).await;
        let polled = polled.unwrap();
        (polled.data.unwrap(), polled.budget.remaining)
    };
    let (all, left) = polled(50).await;
    assert_eq!(
        (all.len(), left),
        (51, 4_000),
        "each once, and none of another repository"
    );
    assert_eq!(all[50].number, 7);
    assert_eq!(all[50].primary_role(), Some(PrRole::Author));
    let (all, left) = polled(49).await;
    assert_eq!((all.len(), left), (49, 4_991), "nothing is asked for twice");
}

#[tokio::test]
async fn a_fork_of_the_same_owner_is_named_too() {
    let sent = async |fork: RepoRef| {
        let server = creating(json!({
            "url": "https://api.github.com/repos/youhide/hideGit/pulls/48",
            "id": 1,
            "number": 48,
            "head": { "ref": "feat/lanes", "sha": "0" },
            "base": { "ref": "main", "sha": "0" },
        }))
        .await;
        let draft = NewPullRequest {
            fork: Some(fork),
            ..draft_pr()
        };
        let github = client(&server).await;
        github.create_pull_request(&repo(), draft).await.unwrap();
        let sent = server.received_requests().await.unwrap();
        let body: Value = serde_json::from_slice(&sent.last().unwrap().body).unwrap();
        body["head_repo"].clone()
    };
    let same = RepoRef {
        name: "hideGit-next".to_owned(),
        ..repo()
    };
    assert_eq!(sent(same).await, "hideGit-next");
    assert_eq!(sent(fork()).await, Value::Null);
}

/// GitHub sent a token in a shape that is not known here. The answer went into the error
/// whole, and from there into the window and the log.
#[tokio::test]
async fn a_token_in_an_answer_that_is_not_understood_is_not_shown() {
    let server = MockServer::start().await;
    let code = json!({
        "device_code": "dc", "user_code": "AAAA-BBBB", "interval": 1, "expires_in": 900,
        "verification_uri": "https://github.com/login/device",
    });
    Mock::given(path("/login/device/code"))
        .respond_with(ResponseTemplate::new(200).set_body_json(code))
        .mount(&server)
        .await;
    let odd = json!({ "access_token": "ghu_secret", "expires_in": "28800" });
    Mock::given(path("/login/oauth/access_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(odd))
        .mount(&server)
        .await;
    let github = signed_out(&server, Arc::new(MemoryStore::default()));
    let flow = AuthFlow::Device(Box::new(|_| {}));
    let error = github.authenticate(flow).await.unwrap_err();
    assert!(matches!(error, ForgeError::Malformed { .. }), "{error:?}");
    assert!(!format!("{error} {error:?}").contains("ghu_secret"));
}
