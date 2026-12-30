use super::*;

#[test]
fn only_one_network_operation_runs_at_a_time() {
    // The toolbar hides its buttons while one is in flight, so the only way
    // here is a shortcut — and a second fetch racing the first for the same
    // refs is not worth supporting.
    let mut app = app_with(1);
    let cancel = pending(&mut app, 7);

    let _ = app.update(Message::Repo(0, RepoMessage::FetchRequested));

    let still = app.app.repos[0].pending.as_ref().expect("still running");
    assert_eq!(still.id, 7, "the first operation was not replaced");
    assert!(!cancel.is_cancelled(), "nor cancelled behind its back");
}

#[test]
fn cancelling_asks_rather_than_clearing_the_banner_itself() {
    // The worker notices, kills the subprocess and reports back like any other
    // ending, so the banner clears in exactly one place. Clearing it here would
    // say the operation had stopped before it had.
    let mut app = app_with(1);
    let cancel = pending(&mut app, 1);

    let _ = app.update(Message::Repo(0, RepoMessage::OperationCancelled));

    assert!(cancel.is_cancelled());
    assert!(
        app.app.repos[0].pending.is_some(),
        "the banner stays up until the worker confirms"
    );
}

#[test]
fn a_late_message_from_a_replaced_operation_is_ignored() {
    // The bug the id exists to prevent: cancel a fetch, start a push, and the
    // fetch's last report or its ending must not touch the push's banner.
    let mut app = app_with(1);
    let _ = pending(&mut app, 1);
    app.app.repos[0].pending.as_mut().unwrap().id = 2;

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::OperationProgress(
            1,
            ProgressUpdate {
                phase: "Receiving objects".to_owned(),
                done: 5,
                total: Some(10),
            },
        ),
    ));
    assert!(
        app.app.repos[0]
            .pending
            .as_ref()
            .unwrap()
            .progress
            .is_none(),
        "the stale report did not redraw the current banner"
    );

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::OperationFinished(
            1,
            Box::new(Ok(OperationOutcome::Fetched(Default::default()))),
        ),
    ));
    assert!(
        app.app.repos[0].pending.is_some(),
        "and the stale ending did not clear it"
    );
}

#[test]
fn progress_reaches_the_banner_and_reads_in_a_real_unit() {
    let mut app = app_with(1);
    let _ = pending(&mut app, 3);

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::OperationProgress(
            3,
            ProgressUpdate {
                phase: "Receiving objects".to_owned(),
                done: 42,
                total: Some(100),
            },
        ),
    ));

    let banner = app.app.repos[0].pending.as_ref().expect("still running");
    assert_eq!(
        banner.detail(&Catalogue::default()),
        "Receiving objects 42/100"
    );
    assert_eq!(banner.fraction(), Some(0.42));
}

#[test]
fn a_banner_with_no_report_yet_says_so_rather_than_inventing_a_number() {
    let mut app = app_with(1);
    let _ = pending(&mut app, 1);

    let banner = app.app.repos[0].pending.as_ref().unwrap();
    assert_eq!(banner.detail(&Catalogue::default()), "starting…");
    assert_eq!(
        banner.fraction(),
        None,
        "no total means no bar — an indeterminate one is what UI_SPEC rules out"
    );
}

#[test]
fn a_finished_operation_clears_the_banner_and_says_nothing_on_success() {
    let mut app = app_with(1);
    let _ = pending(&mut app, 5);

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::OperationFinished(
            5,
            Box::new(Ok(OperationOutcome::Fetched(Default::default()))),
        ),
    ));

    assert!(app.app.repos[0].pending.is_none());
    assert!(
        app.app.toasts.is_empty(),
        "the refresh that follows is the result"
    );
}

#[test]
fn a_partly_refused_push_is_reported_because_a_silent_one_would_be_a_lie() {
    let mut app = app_with(1);
    let _ = pending(&mut app, 5);

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::OperationFinished(
            5,
            Box::new(Ok(OperationOutcome::Pushed(
                hidegit_core::ops::PushOutcome {
                    updated: vec!["main".to_owned()],
                    rejected: vec!["feat/graph".to_owned()],
                },
            ))),
        ),
    ));

    let toast = app.app.toasts.first().expect("a refusal is reported");
    assert!(
        toast.summary.contains("feat/graph"),
        "it names what was refused: {}",
        toast.summary
    );
}

/// Git would have asked. Here it is said what to run where it can.
#[test]
fn a_remote_that_lets_nobody_in_says_what_to_do_in_the_language_of_the_window() {
    use hidegit_core::{AuthError, AuthProblem};

    let said_by = |remote: &str, said: &str| {
        let mut app = app_with(1);
        app.app.text = crate::i18n::Catalogue::for_locale("pt-BR");
        app.app.toast(&UiError::from(GitError::Auth(AuthError {
            problem: AuthProblem::UnknownHost,
            remote: remote.to_owned(),
            said: said.to_owned(),
        })));
        app.app.toasts.remove(0)
    };
    let refused = |remote: &str| said_by(remote, "Host key verification failed.\r\n");
    let toast = refused("work");
    assert_eq!(toast.summary, "O ssh ainda não conhece o servidor de work");
    assert!(
        toast.advice.contains("`git fetch work`"),
        "{}",
        toast.advice
    );
    assert!(toast.details.ends_with("Host key verification failed."));
    // There is no remote yet while it is cloned.
    let toast = refused("git@h.example:a/b.git");
    assert!(
        toast
            .advice
            .contains("`git ls-remote git@h.example:a/b.git`")
    );
    // As Git LFS 3.8 says it, whose server a fetch does not ask.
    let no = "batch response: Git credentials for https://h.example not found.";
    let toast = said_by("work", &format!("Error downloading object: a.bin: {no}"));
    assert!(toast.advice.contains("`git lfs fetch`"), "{}", toast.advice);
    assert!(said_by("work", no).advice.contains("`git push work`"));
}

#[test]
fn a_cancelled_operation_is_silent_because_it_is_what_was_asked_for() {
    let mut app = app_with(1);
    let _ = pending(&mut app, 5);

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::OperationFinished(
            5,
            Box::new(Err(UiError::from(GitError::Cancelled { stale_lock: None }))),
        ),
    ));

    assert!(app.app.repos[0].pending.is_none());
    assert!(app.app.toasts.is_empty(), "no dialog about a Cancel click");
}

#[test]
fn a_cancellation_that_left_a_lock_behind_says_so() {
    // hideGit will not delete it, so the user has to be told it is there.
    let mut app = app_with(1);
    let _ = pending(&mut app, 5);

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::OperationFinished(
            5,
            Box::new(Err(UiError::from(GitError::Cancelled {
                stale_lock: Some(PathBuf::from("/repo/.git/index.lock")),
            }))),
        ),
    ));

    let toast = app.app.toasts.first().expect("a stale lock is reported");
    assert!(
        toast.details.contains("index.lock"),
        "it names the file: {}",
        toast.details
    );
}

#[test]
fn a_failed_operation_toasts_gits_own_words() {
    let mut app = app_with(1);
    let _ = pending(&mut app, 5);

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::OperationFinished(
            5,
            Box::new(Err(UiError::from(GitError::Command {
                argv: vec!["push".to_owned(), "origin".to_owned()],
                status: Some(1),
                stderr: "hint: Updates were rejected because the remote contains work\n".to_owned(),
            }))),
        ),
    ));

    let toast = app.app.toasts.first().expect("a failure is reported");
    assert!(
        toast.details.contains("Updates were rejected"),
        "verbatim, not paraphrased: {}",
        toast.details
    );
}

#[test]
fn a_force_push_asks_first_and_names_the_branch_and_the_remote() {
    let mut app = app_with(1);
    // A branch with an upstream, so there is somewhere to push.
    app.app.repos[0].refs = tracking_refs();
    app.app.repos[0].head = head_on("main");

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::PushRequested {
            force: ForceMode::WithLease,
        },
    ));

    let confirmation = app
        .app
        .confirming
        .as_ref()
        .expect("forcing a push confirms");
    assert!(
        confirmation.title.contains("main"),
        "{}",
        confirmation.title
    );
    assert!(
        confirmation.title.contains("origin"),
        "{}",
        confirmation.title
    );
    assert!(
        confirmation.body.contains("refuses if there are commits"),
        "a lease says what protects you: {}",
        confirmation.body
    );
}

#[test]
fn a_plain_push_does_not_ask() {
    let mut app = app_with(1);
    app.app.repos[0].refs = tracking_refs();
    app.app.repos[0].head = head_on("main");

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::PushRequested {
            force: ForceMode::None,
        },
    ));

    assert!(app.app.confirming.is_none());
}

#[test]
fn a_bare_force_warns_that_someone_elses_commits_would_be_lost() {
    let mut app = app_with(1);
    app.app.repos[0].refs = tracking_refs();
    app.app.repos[0].head = head_on("main");

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::PushRequested {
            force: ForceMode::Force,
        },
    ));

    let body = &app.app.confirming.as_ref().expect("it confirms").body;
    assert!(
        body.contains("unreachable"),
        "the difference from a lease has to be stated: {body}"
    );
}

/// A repository with `main` tracking `origin/main`.
fn tracking_refs() -> Refs {
    Refs {
        locals: vec![hidegit_core::model::Branch {
            name: RefName {
                kind: RefKind::LocalBranch,
                full: "refs/heads/main".into(),
                short: "main".into(),
            },
            target: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
            upstream: Some("refs/remotes/origin/main".into()),
            push: Default::default(),
        }],
        remotes: vec![hidegit_core::model::Branch {
            name: RefName {
                kind: RefKind::RemoteBranch,
                full: "refs/remotes/origin/main".into(),
                short: "origin/main".into(),
            },
            target: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
            upstream: None,
            push: Default::default(),
        }],
        tags: Vec::new(),
    }
}

fn head_on(branch: &str) -> Head {
    Head::Branch {
        name: RefName {
            kind: RefKind::LocalBranch,
            full: format!("refs/heads/{branch}"),
            short: branch.to_owned(),
        },
        target: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
    }
}

#[test]
fn a_push_knows_where_to_go_from_the_branchs_own_upstream() {
    let mut app = app_with(1);
    app.app.repos[0].refs = tracking_refs();
    app.app.repos[0].head = head_on("main");

    let target = app.app.repos[0]
        .push_target()
        .expect("a tracking branch has somewhere to go");

    assert_eq!(target.remote, "origin");
    assert_eq!(target.refspec(), "refs/heads/main:refs/heads/main");
    assert!(
        !target.set_upstream,
        "it already has one; recording it again would be noise"
    );
}

#[test]
fn a_renamed_branch_pushes_to_the_branch_it_tracks_not_to_its_own_name() {
    // Found by eye. Renaming leaves the upstream pointing at the old name,
    // which is the ordinary state — and pushing to the local name instead
    // quietly created a *second* branch on the remote rather than updating the
    // one being tracked.
    let mut app = app_with(1);
    let mut refs = tracking_refs();
    refs.locals[0].name = RefName {
        kind: RefKind::LocalBranch,
        full: "refs/heads/main-renamed".into(),
        short: "main-renamed".into(),
    };
    app.app.repos[0].refs = refs;
    app.app.repos[0].head = head_on("main-renamed");

    let target = app.app.repos[0]
        .push_target()
        .expect("it tracks origin/main");

    assert_eq!(target.remote, "origin");
    assert_eq!(
        target.refspec(),
        "refs/heads/main-renamed:refs/heads/main",
        "the destination is the tracked branch, not the local name"
    );
    assert!(!target.set_upstream);

    // Git refuses this one. Which of the two is meant is asked.
    let push = RepoMessage::PushRequested {
        force: ForceMode::WithLease,
    };
    let _ = app.update(Message::Repo(0, push.clone()));
    let sheet = app.app.sheet.take().expect("it asks");
    assert!(sheet.items[0].label.contains("origin/main-renamed"));
    assert!(sheet.items[1].label.ends_with("origin/main"));
    match &sheet.items[0].message {
        Message::Repo(0, RepoMessage::PushChosen { force, target }) => {
            assert_eq!(*force, ForceMode::None);
            assert!(target.set_upstream);
            assert_eq!(
                target.refspec(),
                "refs/heads/main-renamed:refs/heads/main-renamed"
            );
        }
        other => panic!("{other:?}"),
    }
    // The question before the force names what is replaced.
    let _ = app.update(sheet.items[1].message.clone());
    let title = &app.app.confirming.take().unwrap().title;
    assert!(title.contains("Force push main to origin"), "{title}");

    // Set to go there, so it is what was asked for.
    app.app.repos[0].refs.locals[0].push.into_upstream = true;
    let _ = app.update(Message::Repo(0, push));
    assert!(app.app.sheet.is_none());
}

#[test]
fn an_upstream_branch_name_containing_slashes_survives_intact() {
    // `origin/release/1.x` is remote `origin` and branch `release/1.x`, not
    // remote `origin` and branch `release`.
    let mut app = app_with(1);
    let mut refs = tracking_refs();
    refs.locals[0].upstream = Some("refs/remotes/origin/release/1.x".into());
    app.app.repos[0].refs = refs;
    app.app.repos[0].head = head_on("main");

    let target = app.app.repos[0].push_target().expect("it tracks something");
    assert_eq!(target.refspec(), "refs/heads/main:refs/heads/release/1.x");
}

#[test]
fn a_branch_with_no_upstream_pushes_to_the_default_remote_and_records_it() {
    let mut app = app_with(1);
    app.app.repos[0].refs = tracking_refs();
    app.app.repos[0].head = head_on("feat/graph");

    let target = app.app.repos[0].push_target().expect("origin exists");

    assert_eq!(target.remote, "origin");
    assert_eq!(
        target.refspec(),
        "refs/heads/feat/graph:refs/heads/feat/graph"
    );
    assert!(
        target.set_upstream,
        "so the sidebar has ahead/behind from the first push"
    );
}

#[test]
fn a_detached_head_has_nothing_to_push_from() {
    let mut app = app_with(1);
    app.app.repos[0].refs = tracking_refs();
    app.app.repos[0].head = Head::Detached {
        target: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
    };

    assert!(app.app.repos[0].push_target().is_none());
}

#[test]
fn a_repository_with_no_remote_has_nowhere_to_push() {
    let app = app_with(1);
    assert_eq!(app.app.repos[0].default_remote(), None);
    assert!(app.app.repos[0].push_target().is_none());
}

#[test]
fn origin_wins_over_other_remotes_because_that_is_what_it_means() {
    let mut app = app_with(1);
    let mut refs = tracking_refs();
    refs.remotes.push(hidegit_core::model::Branch {
        name: RefName {
            kind: RefKind::RemoteBranch,
            full: "refs/remotes/upstream/main".into(),
            short: "upstream/main".into(),
        },
        target: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
        upstream: None,
        push: Default::default(),
    });
    app.app.repos[0].refs = refs;

    assert_eq!(app.app.repos[0].default_remote().as_deref(), Some("origin"));
}

#[test]
fn the_only_remote_is_used_even_when_it_is_not_called_origin() {
    let mut app = app_with(1);
    app.app.repos[0].refs = Refs {
        remotes: vec![hidegit_core::model::Branch {
            name: RefName {
                kind: RefKind::RemoteBranch,
                full: "refs/remotes/fork/main".into(),
                short: "fork/main".into(),
            },
            target: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
            upstream: None,
            push: Default::default(),
        }],
        ..Refs::default()
    };

    assert_eq!(app.app.repos[0].default_remote().as_deref(), Some("fork"));
}

// ---- remotes, tags and clone ----

fn remote(name: &str, url: &str) -> hidegit_core::model::Remote {
    hidegit_core::model::Remote {
        name: name.to_owned(),
        fetch_url: url.to_owned(),
        push_url: None,
    }
}

fn remote_branch(short: &str) -> hidegit_core::model::Branch {
    hidegit_core::model::Branch {
        name: RefName {
            kind: RefKind::RemoteBranch,
            full: format!("refs/remotes/{short}"),
            short: short.to_owned(),
        },
        target: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
        upstream: None,
        push: Default::default(),
    }
}

#[test]
fn a_remote_that_has_never_been_fetched_still_appears_in_the_tree() {
    // Grouping only by tracking-ref name would hide it, and a remote you cannot
    // see is a remote you cannot fetch from or remove.
    let mut app = app_with(1);
    app.app.repos[0].remotes = vec![remote("origin", "https://example.invalid/repo.git")];

    let grouped = app.app.repos[0].remotes_with_branches();

    assert_eq!(grouped.len(), 1);
    assert_eq!(grouped[0].0.name, "origin");
    assert!(grouped[0].1.is_empty());
}

#[test]
fn branches_group_under_the_remote_they_belong_to() {
    let mut app = app_with(1);
    app.app.repos[0].remotes = vec![
        remote("fork", "https://example.invalid/fork.git"),
        remote("origin", "https://example.invalid/repo.git"),
    ];
    app.app.repos[0].refs = Refs {
        remotes: vec![
            remote_branch("origin/main"),
            remote_branch("fork/main"),
            remote_branch("origin/feat/graph"),
        ],
        ..Refs::default()
    };

    let grouped = app.app.repos[0].remotes_with_branches();
    let names = |at: usize| -> Vec<&str> {
        grouped[at]
            .1
            .iter()
            .map(|b| b.name.short.as_str())
            .collect()
    };

    assert_eq!(grouped[0].0.name, "fork");
    assert_eq!(names(0), vec!["fork/main"]);
    assert_eq!(grouped[1].0.name, "origin");
    assert_eq!(names(1), vec!["origin/main", "origin/feat/graph"]);
}

#[test]
fn a_remote_does_not_collect_another_whose_name_starts_the_same() {
    // `origin` must not swallow `origin-mirror/main`, which is why the match is
    // on the whole first segment.
    let mut app = app_with(1);
    app.app.repos[0].remotes = vec![
        remote("origin", "https://example.invalid/a.git"),
        remote("origin-mirror", "https://example.invalid/b.git"),
    ];
    app.app.repos[0].refs = Refs {
        remotes: vec![
            remote_branch("origin/main"),
            remote_branch("origin-mirror/main"),
        ],
        ..Refs::default()
    };

    let grouped = app.app.repos[0].remotes_with_branches();
    assert_eq!(grouped[0].1.len(), 1, "origin has exactly its own");
    assert_eq!(grouped[0].1[0].name.short, "origin/main");
    assert_eq!(grouped[1].1[0].name.short, "origin-mirror/main");
}

#[test]
fn removing_a_remote_asks_first_and_says_what_it_touches_and_what_it_does_not() {
    let mut app = app_with(1);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::RemoteRemoveRequested("origin".to_owned()),
    ));

    let confirmation = app.app.confirming.as_ref().expect("removing confirms");
    assert!(confirmation.title.contains("origin"));
    assert!(
        confirmation.body.contains("Nothing on the remote itself"),
        "the scope has to be stated: {}",
        confirmation.body
    );
}

#[test]
fn a_clone_lands_in_a_folder_named_after_the_repository() {
    // The same name `git clone` itself picks, so a clone into the folder someone
    // chose does not scatter a repository across it.
    for (url, expected) in [
        ("https://github.com/owner/repo.git", "repo"),
        ("https://github.com/owner/repo", "repo"),
        ("https://github.com/owner/repo/", "repo"),
        ("git@github.com:owner/repo.git", "repo"),
        ("ssh://git@example.com:22/owner/repo.git", "repo"),
        ("/srv/git/local-repo.git", "local-repo"),
        ("../sibling", "sibling"),
    ] {
        assert_eq!(repository_name(url), expected, "for {url}");
    }
}

#[test]
fn a_url_with_nothing_usable_in_it_still_gets_a_folder_name() {
    // Better than cloning into a directory called "".
    assert_eq!(repository_name(""), "repository");
    assert_eq!(repository_name("/"), "repository");
    assert_eq!(repository_name(r"C:\work\api"), "api");
}
