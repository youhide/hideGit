use super::*;
use crate::task::Item;

// ---- pull requests ---------------------------------------------------

fn github_repo() -> hidegit_forge::RepoRef {
    hidegit_forge::RepoRef {
        host: "github.com".into(),
        owner: "youhide".into(),
        name: "hideGit".into(),
    }
}

fn pull_request(number: u64) -> hidegit_forge::PullRequest {
    hidegit_forge::PullRequest {
        number,
        title: "feat: something".into(),
        url: format!("https://github.com/youhide/hideGit/pull/{number}"),
        author: "youhide".into(),
        head: "feat/x".into(),
        head_repo: None,
        base: "main".into(),
        draft: false,
        updated: OffsetDateTime::UNIX_EPOCH,
        roles: [hidegit_forge::PrRole::Author].into_iter().collect(),
        review: hidegit_forge::ReviewState::Required,
        checks: hidegit_forge::CheckState::Passing,
        merge: hidegit_forge::MergeState::Mergeable,
        comments: 0,
    }
}

/// GitHub's answer to one pull request being selected.
fn answered(number: u64) -> Message {
    let detail = hidegit_forge::PullRequestDetail {
        pr: pull_request(number),
        lifecycle: hidegit_forge::Lifecycle::Open,
        body: String::new(),
        reviews: Vec::new(),
        commits: 1,
        changed_files: 1,
        additions: 1,
        deletions: 0,
    };
    Message::Repo(0, RepoMessage::PrDetailLoaded(Box::new(Ok(detail))))
}

#[test]
fn a_pull_request_that_arrives_late_does_not_replace_what_was_selected_since() {
    let mut app = app_with(2);
    let commit = app.app.repos[0].graph.commits[0].id;
    app.app.repos[0].selection = Some(Selection::Commit(commit));
    let _ = app.update(answered(7));
    assert!(!matches!(
        app.app.repos[0].detail,
        DetailPane::PullRequest(_)
    ));

    app.app.repos[0].selection = Some(Selection::PullRequest(8));
    let _ = app.update(answered(7));
    assert!(!matches!(
        app.app.repos[0].detail,
        DetailPane::PullRequest(_)
    ));
    let _ = app.update(answered(8));
    assert!(matches!(
        app.app.repos[0].detail,
        DetailPane::PullRequest(_)
    ));
}

#[test]
fn a_poll_brings_the_open_pull_request_up_to_date() {
    let mut app = app_with(2);
    app.app.repos[0].selection = Some(Selection::PullRequest(7));
    let _ = app.update(answered(7));
    let mut now = pull_request(7);
    now.checks = hidegit_forge::CheckState::Failing;
    let _ = polled(&mut app, Ok(loaded(vec![now])));
    let DetailPane::PullRequest(open) = &app.app.repos[0].detail else {
        panic!("it is still open");
    };
    assert_eq!(open.pr.checks, hidegit_forge::CheckState::Failing);
}

/// An open repository whose remotes name a GitHub repository.
fn app_with_forge_repo() -> Hidegit {
    let mut app = app_with(3);
    app.app.repos[0].prs.repo = Some(github_repo());
    // Notifications go to a recorder rather than to a notification daemon,
    // which no CI runner has.
    app.app.notifier = Arc::new(hidegit_forge::Recorder::default());
    app
}

/// The answer to a poll of the first repository.
fn polled(app: &mut Hidegit, answer: Result<PrsLoad, UiError>) -> Task<Message> {
    let number = asked(app);
    app.update(Message::Repo(
        0,
        RepoMessage::PrsLoaded(number, Box::new(answer)),
    ))
}

#[test]
fn a_repository_with_no_forge_remote_never_enters_a_pull_request_state() {
    // Every remote in hideGit's own suite is a path on disk, so this is the
    // common case. Such a repository has no pull requests to have, which is
    // not the same as having none.
    let app = app_with(3);

    assert_eq!(app.app.repos[0].prs.repo, None);
    assert_eq!(app.app.repos[0].prs.state, PrState::Idle);
}

#[test]
fn a_failed_poll_goes_stale_rather_than_empty() {
    // What was last known stays on screen. A network blip must not look
    // like every pull request having been closed.
    let mut app = app_with_forge_repo();

    let _ = polled(&mut app, Ok(loaded(vec![pull_request(47)])));
    assert_eq!(app.app.repos[0].prs.items.len(), 1);

    let _ = polled(
        &mut app,
        Err(UiError::new("could not reach github.com", "")),
    );

    assert_eq!(
        app.app.repos[0].prs.items.len(),
        1,
        "the previous result survives a failed poll"
    );
    assert!(matches!(app.app.repos[0].prs.state, PrState::Stale(_)));
    assert!(
        app.app.toasts.is_empty(),
        "a failed poll updates an indicator; it never raises a dialog"
    );
}

#[test]
fn not_installed_is_a_state_with_an_action_rather_than_an_empty_list() {
    let mut app = app_with_forge_repo();

    let _ = polled(
        &mut app,
        Ok(PrsLoad::NotInstalled {
            install_url: "https://github.com/apps/hidegit/installations/new".into(),
        }),
    );

    match &app.app.repos[0].prs.state {
        PrState::NotInstalled { install_url } => {
            assert!(install_url.contains("installations/new"));
        }
        other => panic!("expected NotInstalled, got {other:?}"),
    }
    assert!(app.app.toasts.is_empty(), "it is not a failure to report");
}

#[test]
fn what_hidegit_may_not_do_in_one_repository_ends_no_session() {
    let mut app = app_with_forge_repo();
    app.app.forge.identity = Some(hidegit_forge::Identity {
        login: "youhide".into(),
        name: None,
        avatar_url: None,
    });
    let _ = polled(
        &mut app,
        Ok(PrsLoad::NotPermitted {
            settings_url: "https://github.com/apps/hidegit/installations/new".into(),
            said: "Resource not accessible by integration".into(),
        }),
    );
    assert!(app.app.forge.identity.is_some() && app.app.toasts.is_empty());
    let state = &app.app.repos[0].prs.state;
    assert!(matches!(state, PrState::NotPermitted { .. }));

    // One can still be opened, by whoever is signed in in the browser.
    let page = "https://github.com/youhide/hideGit/compare/main...a?expand=1";
    let _ = app.update(Message::Repo(0, RepoMessage::PrToBrowser(page.into())));
    assert!(app.app.toasts[0].is_note, "and why it is there");
}

#[test]
fn signing_out_clears_every_repositorys_panel_and_any_pull_request_on_screen() {
    // The session is application-wide, so one sign-out empties them all —
    // and a pull request in the detail pane came from a session that no
    // longer exists.
    let mut app = app_with_forge_repo();
    app.app.forge.identity = Some(hidegit_forge::Identity {
        login: "youhide".into(),
        name: None,
        avatar_url: None,
    });

    let _ = polled(&mut app, Ok(loaded(vec![pull_request(47)])));
    app.app.repos[0].selection = Some(Selection::PullRequest(47));

    let _ = app.update(Message::ForgeSignedOut(Box::new(Ok(()))));

    assert!(!app.app.forge.is_connected());
    assert!(app.app.repos[0].prs.items.is_empty());
    assert_eq!(app.app.repos[0].prs.state, PrState::Idle);
    assert_eq!(app.app.repos[0].selection, None);
    assert!(matches!(app.app.repos[0].detail, DetailPane::Empty));
}

#[test]
fn a_missing_keychain_disables_the_panel_without_raising_a_toast() {
    // There is nothing to retry and nothing to dismiss. The panel says so
    // where somebody would look for pull requests.
    let mut app = Hidegit::default();

    // Building a client builds an HTTP stack, which wants a reactor. In the
    // application it is built inside a `Task`, which already has one.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _guard = runtime.enter();

    let _ = app.update(Message::ForgeClientBuilt(
        Arc::new(hidegit_forge::GitHub::public(Arc::new(
            hidegit_forge::MemoryStore::default(),
        ))),
        Box::new(Err(UiError::from(hidegit_forge::ForgeError::NoKeychain))),
    ));

    assert!(app.app.forge.no_keychain);
    assert!(app.app.toasts.is_empty());
}

#[test]
fn a_new_pull_request_appears_without_waiting_for_the_next_poll() {
    // A poll may be minutes away, and a pull request that does not show up
    // after being opened reads as a failure.
    let mut app = app_with_forge_repo();

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::PrCreated(Box::new(Ok(pull_request(48)))),
    ));

    assert_eq!(app.app.repos[0].prs.items.len(), 1);
    assert_eq!(app.app.repos[0].prs.items[0].number, 48);
    assert_eq!(app.app.repos[0].prs.state, PrState::Loaded);
}

#[test]
fn a_pull_request_that_a_poll_also_brought_is_not_listed_twice() {
    let mut app = app_with_forge_repo();

    let _ = polled(&mut app, Ok(loaded(vec![pull_request(48)])));
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::PrCreated(Box::new(Ok(pull_request(48)))),
    ));

    assert_eq!(app.app.repos[0].prs.items.len(), 1);
}

fn code_issued() -> Message {
    Message::DeviceCodeIssued(Box::new(hidegit_forge::DeviceCode {
        user_code: "WDJB-MJHT".into(),
        verification_uri: "https://github.com/login/device".into(),
        expires_in: std::time::Duration::from_secs(900),
    }))
}

/// The ways to sign in used to float over the window, away from what asked for them.
#[test]
fn signing_in_is_in_the_settings_and_not_over_the_window() {
    let mut app = Hidegit::default();
    let _ = app.update(Message::ConnectRequested);
    assert!(app.app.settings_open && app.app.settings_on_account);
    assert!(app.app.sheet.is_none() && app.app.prompt.is_none());

    let _ = app.update(Message::SettingsDismissed);
    let _ = app.update(Message::SettingsRequested);
    assert!(!app.app.settings_on_account, "only when it was asked for");

    let _ = app.update(code_issued());
    assert!(app.modal_keys().is_none(), "the window goes on working");
}

#[test]
fn a_code_can_be_given_up_and_its_end_is_not_reported() {
    let mut app = Hidegit::default();
    let _ = app.update(code_issued());
    assert!(matches!(app.app.forge.sign_in, SignIn::Code(_)));

    let _ = app.update(Message::DeviceCodeDismissed);
    assert!(matches!(app.app.forge.sign_in, SignIn::Idle));
    let _ = app.update(refused());
    assert!(matches!(app.app.forge.sign_in, SignIn::Idle));
}

#[test]
fn a_refusal_takes_the_place_of_the_code() {
    // Leaving it up would show a code that can no longer be typed.
    let mut app = Hidegit::default();
    let _ = app.update(code_issued());
    let _ = app.update(refused());

    let SignIn::Refused(error) = &app.app.forge.sign_in else {
        panic!("{:?}", app.app.forge.sign_in);
    };
    assert!(error.summary.contains("expired"));
    assert!(!app.app.forge.is_connected());
    assert!(app.app.toasts.is_empty(), "it is said where the button is");
}

#[test]
fn the_first_poll_after_launch_notifies_about_nothing() {
    // Otherwise opening a repository alerts about every pull request that
    // already needed attention, which is all of them.
    let recorder = Arc::new(hidegit_forge::Recorder::default());
    let mut app = app_with_forge_repo();
    app.app.notifier = recorder.clone();

    let mut failing = pull_request(47);
    failing.checks = hidegit_forge::CheckState::Failing;

    let _ = polled(&mut app, Ok(loaded(vec![failing])));

    assert!(recorder.shown().is_empty());
}

#[test]
fn a_change_after_the_baseline_reaches_the_notifier() {
    let recorder = Arc::new(hidegit_forge::Recorder::default());
    let mut app = app_with_forge_repo();
    app.app.notifier = recorder.clone();

    let _ = polled(&mut app, Ok(loaded(vec![pull_request(47)])));

    let mut failing = pull_request(47);
    failing.checks = hidegit_forge::CheckState::Failing;
    let _ = polled(&mut app, Ok(loaded(vec![failing])));

    let shown = recorder.shown();
    assert_eq!(shown.len(), 1);
    assert!(shown[0].0.contains("Checks failed on #47"), "{shown:?}");
    assert!(shown[0].1.contains("youhide/hideGit"), "{shown:?}");
}

/// A worktree is open beside the repository it is of, and both have its pull requests.
#[test]
fn a_repository_that_is_open_twice_alerts_once() {
    let recorder = Arc::new(hidegit_forge::Recorder::default());
    let mut app = app_with_forge_repo();
    let mut other = app_with_forge_repo();
    app.app.repos.append(&mut other.app.repos);
    app.app.notifier = recorder.clone();
    let mut failing = pull_request(47);
    failing.checks = hidegit_forge::CheckState::Failing;
    for item in [pull_request(47), failing] {
        for at in [0, 1] {
            app.app.forge.polls += 1;
            let number = app.app.forge.polls;
            app.app.repos[at].prs.asked.insert(number);
            let answer = Box::new(Ok(loaded(vec![item.clone()])));
            let _ = app.update(Message::Repo(at, RepoMessage::PrsLoaded(number, answer)));
        }
    }
    assert_eq!(recorder.shown().len(), 1, "{:?}", recorder.shown());
}

#[test]
fn an_event_turned_off_reaches_no_notifier() {
    // `checks_passed` is off by default, which is the one preference a user
    // is most likely to notice not having changed.
    let recorder = Arc::new(hidegit_forge::Recorder::default());
    let mut app = app_with_forge_repo();
    app.app.notifier = recorder.clone();

    let mut failing = pull_request(47);
    failing.checks = hidegit_forge::CheckState::Failing;
    let _ = polled(&mut app, Ok(loaded(vec![failing])));

    let _ = polled(&mut app, Ok(loaded(vec![pull_request(47)])));

    assert!(
        recorder.shown().is_empty(),
        "checks passing is the absence of a problem, and is off by default"
    );
}

#[test]
fn a_muted_repository_stays_silent_while_the_panel_keeps_working() {
    let recorder = Arc::new(hidegit_forge::Recorder::default());
    let mut app = app_with_forge_repo();
    app.app.notifier = recorder.clone();
    app.app.alerts.muted = vec!["youhide/hideGit".to_owned()];

    let _ = polled(&mut app, Ok(loaded(vec![pull_request(47)])));
    let mut failing = pull_request(47);
    failing.checks = hidegit_forge::CheckState::Failing;
    let _ = polled(&mut app, Ok(loaded(vec![failing])));

    assert!(recorder.shown().is_empty());
    assert_eq!(
        app.app.repos[0].prs.items.len(),
        1,
        "muting silences the desktop, not the panel"
    );
}

#[test]
fn a_failed_poll_never_notifies() {
    let recorder = Arc::new(hidegit_forge::Recorder::default());
    let mut app = app_with_forge_repo();
    app.app.notifier = recorder.clone();

    let _ = polled(&mut app, Ok(loaded(vec![pull_request(47)])));
    let _ = polled(
        &mut app,
        Err(UiError::new("could not reach github.com", "")),
    );

    assert!(recorder.shown().is_empty());
}

#[test]
fn a_merged_pull_request_is_reported_as_merged_rather_than_as_closed() {
    // The poll asks only for open pull requests, so an ending arrives as an
    // absence — and the absence cannot say which of the two it was.
    let recorder = Arc::new(hidegit_forge::Recorder::default());
    let mut app = app_with_forge_repo();
    app.app.notifier = recorder.clone();

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::PrEndingLoaded(
            47,
            Box::new(Ok(hidegit_forge::PullRequestDetail {
                pr: pull_request(47),
                lifecycle: hidegit_forge::Lifecycle::Merged,
                body: String::new(),
                reviews: Vec::new(),
                commits: 1,
                changed_files: 1,
                additions: 1,
                deletions: 0,
            })),
        ),
    ));

    let shown = recorder.shown();
    assert_eq!(shown.len(), 1);
    assert!(shown[0].0.contains("merged"), "{shown:?}");
}

#[test]
fn a_pull_request_that_fell_off_the_page_is_not_an_ending() {
    // A repository with more than one page of open pull requests can drop
    // one out of the window without anything having happened to it.
    let recorder = Arc::new(hidegit_forge::Recorder::default());
    let mut app = app_with_forge_repo();
    app.app.notifier = recorder.clone();

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::PrEndingLoaded(
            47,
            Box::new(Ok(hidegit_forge::PullRequestDetail {
                pr: pull_request(47),
                lifecycle: hidegit_forge::Lifecycle::Open,
                body: String::new(),
                reviews: Vec::new(),
                commits: 1,
                changed_files: 1,
                additions: 1,
                deletions: 0,
            })),
        ),
    ));

    assert!(recorder.shown().is_empty());
}

#[test]
fn an_answer_that_was_overtaken_says_nothing_twice() {
    let recorder = Arc::new(hidegit_forge::Recorder::default());
    let mut app = app_with_forge_repo();
    app.app.notifier = recorder.clone();
    let mut failing = pull_request(47);
    failing.checks = hidegit_forge::CheckState::Failing;
    let _ = polled(&mut app, Ok(loaded(vec![pull_request(47)])));

    let (slow, quick) = (asked(&mut app), asked(&mut app));
    let answer = |number, pr| {
        let load = Box::new(Ok(loaded(vec![pr])));
        Message::Repo(0, RepoMessage::PrsLoaded(number, load))
    };
    let _ = app.update(answer(quick, failing.clone()));
    let _ = app.update(answer(slow, pull_request(47)));
    let _ = polled(&mut app, Ok(loaded(vec![failing])));
    assert_eq!(recorder.shown().len(), 1);
}

#[test]
fn a_token_that_is_not_accepted_any_more_is_said_once_and_nothing_is_asked_with_it() {
    let mut app = app_with_forge_repo();
    app.app.forge.identity = Some(hidegit_forge::Identity {
        login: "youhide".to_owned(),
        name: None,
        avatar_url: None,
    });
    for _ in 0..2 {
        let over = hidegit_forge::ForgeError::NotAuthenticated(hidegit_forge::ForgeId::GitHub);
        let _ = polled(&mut app, Err(UiError::from(over)));
    }
    assert_eq!(app.app.toasts.len(), 1);
    assert!(!app.app.forge.is_connected());
}

#[test]
fn a_forge_failure_carries_something_worth_copying() {
    // `DeviceFlow(Disabled)` on a clipboard is a shrug. The detail is what
    // someone pastes into a message asking for help.
    let error = UiError::from(hidegit_forge::ForgeError::DeviceFlow(
        hidegit_forge::DeviceFlowError::Disabled,
    ));

    assert_eq!(error.summary, "this app does not have device flow enabled");
    assert!(error.details.contains("Enable Device Flow"), "{error:?}");
    assert!(!error.details.contains("DeviceFlow("), "{error:?}");
}

// ---- notifications ---------------------------------------------------

/// With a pull request in the list, and what was told of it since.
fn told() -> (Hidegit, Arc<hidegit_forge::Recorder>) {
    let recorder = Arc::new(hidegit_forge::Recorder::default());
    let mut app = app_with_forge_repo();
    app.app.notifier = recorder.clone();
    let _ = polled(&mut app, Ok(loaded(vec![pull_request(47)])));
    (app, recorder)
}

fn fails(app: &mut Hidegit) -> Task<Message> {
    let mut failing = pull_request(47);
    failing.checks = hidegit_forge::CheckState::Failing;
    polled(app, Ok(loaded(vec![failing])))
}

fn about(number: u64) -> hidegit_forge::Subject {
    hidegit_forge::Subject::PullRequest {
        repository: github_repo(),
        number,
        url: pull_request(number).url,
    }
}

/// Clicks on a notification, and does all that comes of it. What only a window can do, and what
/// goes to the browser, is said.
fn clicked(app: &mut Hidegit, subject: hidegit_forge::Subject) -> Vec<String> {
    let task = app.update(Message::NotificationClicked(subject));
    let mut said = Vec::new();
    let Some(stream) = task.into_stream() else {
        return said;
    };
    for item in futures::executor::block_on(stream.collect::<Vec<_>>()) {
        match item {
            Item::Request(request) => said.push(format!("{request:?}")),
            Item::Message(Message::OpenUrl(url)) => said.push(url),
            Item::Message(message) => drop(app.update(message)),
        }
    }
    said
}

#[test]
fn what_somebody_looks_at_is_not_told() {
    let (mut app, recorder) = told();
    app.app.repos[0].selection = Some(Selection::PullRequest(47));
    app.app.focused = true;
    let _ = fails(&mut app);
    assert!(recorder.shown().is_empty());

    // Not even that it was merged: the screen says so.
    let _ = app.update(answered(47));
    let merged = hidegit_forge::PullRequestDetail {
        pr: pull_request(47),
        lifecycle: hidegit_forge::Lifecycle::Merged,
        body: String::new(),
        reviews: Vec::new(),
        commits: 1,
        changed_files: 1,
        additions: 1,
        deletions: 0,
    };
    let ended = RepoMessage::PrEndingLoaded(47, Box::new(Ok(merged)));
    let _ = app.update(Message::Repo(0, ended));
    assert!(recorder.shown().is_empty());
    let DetailPane::PullRequest(open) = &app.app.repos[0].detail else {
        panic!("it is still open");
    };
    assert_eq!(open.lifecycle, hidegit_forge::Lifecycle::Merged);
}

#[test]
fn everything_else_is_told() {
    let looks_elsewhere: [fn(&mut Hidegit); 4] = [
        |app| app.app.focused = false,
        |app| app.app.repos[0].selection = Some(Selection::PullRequest(46)),
        |app| app.app.repos[0].selection = Some(Selection::WorkingDirectory),
        |app| {
            // The same number, in another repository.
            let mut other = app_with_forge_repo().app.repos.remove(0);
            other.prs.repo.as_mut().expect("it has one").name = "docs".to_owned();
            other.selection = Some(Selection::PullRequest(47));
            app.app.repos.push(other);
            app.app.active = Some(1);
        },
    ];
    for looks in looks_elsewhere {
        let (mut app, recorder) = told();
        app.app.repos[0].selection = Some(Selection::PullRequest(47));
        looks(&mut app);
        let _ = fails(&mut app);
        let sent = recorder.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].subject, about(47));
        assert!(sent[0].sound);
    }
}

#[test]
fn without_a_sound_it_is_still_shown() {
    let (mut app, recorder) = told();
    let _ = app.update(Message::AlertToggled(crate::message::AlertToggle::Sound));
    let _ = fails(&mut app);
    assert_eq!(recorder.sent().len(), 1);
    assert!(!recorder.sent()[0].sound);
}

#[test]
fn a_test_is_shown_whatever_keeps_the_others_back() {
    let (mut app, recorder) = told();
    app.app.alerts.quiet_hours = hidegit_forge::QuietHours {
        enabled: true,
        from: 0,
        to: 24,
    };
    let _ = fails(&mut app);
    assert!(recorder.sent().is_empty(), "these are quiet hours");
    let _ = app.update(Message::TestNotificationRequested);
    let sent = recorder.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].subject, hidegit_forge::Subject::Nothing);
    assert_eq!(clicked(&mut app, sent[0].subject.clone()), ["ToFront"]);
}

#[test]
fn a_click_shows_the_pull_request_in_its_repository() {
    let (mut app, _) = told();
    let mut other = app_with_forge_repo().app.repos.remove(0);
    other.prs.repo = None;
    app.app.repos.insert(0, other);
    app.app.active = Some(0);
    assert_eq!(clicked(&mut app, about(47)), ["ToFront"]);
    assert_eq!(app.app.active, Some(1));
    let selected = &app.app.repos[1].selection;
    assert_eq!(*selected, Some(Selection::PullRequest(47)));
}

/// A worktree is open beside the repository it is of.
#[test]
fn a_click_stays_in_the_tab_that_is_in_front_if_that_shows_it_too() {
    let (mut app, _) = told();
    let mut worktree = app_with_forge_repo().app.repos.remove(0);
    worktree.prs.items = vec![pull_request(47)];
    app.app.repos.push(worktree);
    app.app.active = Some(1);
    let _ = clicked(&mut app, about(47));
    assert_eq!(app.app.active, Some(1));
}

#[test]
fn a_click_on_one_that_is_over_opens_its_page() {
    let (mut app, _) = told();
    let before = app.app.repos[0].selection.clone();
    let said = clicked(&mut app, about(46));
    assert_eq!(said, ["ToFront", pull_request(46).url.as_str()]);
    assert_eq!(app.app.repos[0].selection, before);
}

#[test]
fn a_click_on_a_summary_opens_the_list() {
    let (mut app, _) = told();
    let all = hidegit_forge::Subject::PullRequests(github_repo());
    assert_eq!(clicked(&mut app, all), ["ToFront", "PullRequests"]);
}

#[test]
fn a_click_on_one_of_a_closed_repository_only_brings_the_window_forward() {
    let (mut app, _) = told();
    let _ = app.update(Message::CloseRepository(0));
    let all = hidegit_forge::Subject::PullRequests(github_repo());
    for subject in [about(47), all] {
        assert_eq!(clicked(&mut app, subject), ["ToFront"]);
    }
}

/// Two repositories, each with more to tell than there is room for at once.
#[test]
fn what_is_too_much_at_once_is_told_later() {
    let (mut app, recorder) = told();
    let all = |from: u64| {
        (from..from + 3).map(|number| hidegit_forge::Alert {
            event: hidegit_forge::AlertEvent::PrCommented,
            number,
            title: "feat: something".to_owned(),
            url: pull_request(number).url,
        })
    };
    let mut other = app_with_forge_repo().app.repos.remove(0);
    other.prs.repo.as_mut().expect("it has one").name = "docs".to_owned();
    app.app.repos.push(other);
    assert!(!app.app.notify(&all(1).collect::<Vec<_>>(), 0));
    assert!(app.app.notify(&all(4).collect::<Vec<_>>(), 1));
    assert_eq!(recorder.sent().len(), 3);

    let _ = app.update(Message::AlertToggled(crate::message::AlertToggle::Enabled));
    let _ = app.update(Message::HeldNotificationsDue);
    assert_eq!(recorder.sent().len(), 3, "it is switched off by now");
}
