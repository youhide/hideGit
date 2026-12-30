use super::*;

/// The next commit was pushed too, which nobody had asked for by then.
#[test]
fn a_commit_that_never_started_leaves_no_push_for_the_next_one() {
    let mut app = app_with(3);
    let wants_push = |app: &Hidegit| app.app.repos[0].draft.push_after_commit;
    let _ = app.update(Message::Repo(0, RepoMessage::CommitAndPushRequested));
    assert!(!wants_push(&app), "there is no message to commit with");

    app.app.repos[0].draft.subject = "fix".into();
    app.app.repos[0].draft.push_after_commit = true;
    let _ = app.update(Message::Repo(0, RepoMessage::CommitRequested));
    assert!(!wants_push(&app));
}

#[test]
fn a_failed_commit_abandons_the_push_that_was_asked_for() {
    // Pushing a commit that was never made is not what was asked for.
    let mut app = app_with(3);
    app.app.repos[0].draft.subject = "fix".into();
    let _ = app.update(Message::Repo(0, RepoMessage::CommitAndPushRequested));
    assert!(app.app.active_repo().unwrap().draft.push_after_commit);

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Committed(Box::new(Err(UiError::new("a hook refused it", "")))),
    ));

    assert!(!app.app.active_repo().unwrap().draft.push_after_commit);
}

/// Commits "one" and lets the refresh find it at `HEAD`.
fn app_that_committed() -> Hidegit {
    let mut app = app_with(3);
    let id = ObjectId::from_hex(&"a".repeat(40)).unwrap();
    app.app.repos[0].draft = Draft {
        subject: "one".to_owned(),
        body: "why".to_owned(),
        sign_off: true,
        ..Draft::default()
    };
    let _ = app.update(Message::Repo(0, RepoMessage::Committed(Box::new(Ok(id)))));
    if let Head::Branch { target, .. } = &mut app.app.repos[0].head {
        *target = id;
    }
    app
}

#[test]
fn undoing_a_commit_puts_its_message_back() {
    let mut app = app_that_committed();
    assert!(app.app.repos[0].draft.subject.is_empty());
    assert!(app.app.repos[0].undoable().is_some());

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::CommitUndone(Box::new(Ok(()))),
    ));
    let repo = &app.app.repos[0];
    assert_eq!(repo.draft.subject, "one");
    assert_eq!(repo.draft.body, "why");
    assert!(repo.draft.sign_off);
    assert!(repo.undoable().is_none(), "it is gone");
}

#[test]
fn undoing_a_commit_keeps_a_message_begun_since() {
    let mut app = app_that_committed();
    app.app.repos[0].draft.subject = "two".to_owned();
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::CommitUndone(Box::new(Ok(()))),
    ));
    assert_eq!(app.app.repos[0].draft.subject, "two");
}

#[test]
fn a_commit_that_left_or_was_built_on_is_not_offered_for_undoing() {
    let id = ObjectId::from_hex(&"a".repeat(40)).unwrap();

    let mut app = app_that_committed();
    app.app.repos[0].refs.remotes.push(hidegit_core::Branch {
        name: RefName {
            full: "refs/remotes/origin/main".to_owned(),
            short: "origin/main".to_owned(),
            kind: hidegit_core::RefKind::RemoteBranch,
        },
        target: id,
        upstream: None,
        push: Default::default(),
    });
    assert!(app.app.repos[0].undoable().is_none(), "pushed");

    let mut app = app_that_committed();
    if let Head::Branch { target, .. } = &mut app.app.repos[0].head {
        *target = ObjectId::from_hex(&"b".repeat(40)).unwrap();
    }
    assert!(app.app.repos[0].undoable().is_none(), "no longer the last");

    let mut app = app_with(3);
    app.app.repos[0].draft.amend = true;
    let _ = app.update(Message::Repo(0, RepoMessage::Committed(Box::new(Ok(id)))));
    assert!(app.app.repos[0].last_commit.is_none(), "an amend");
}

#[test]
fn a_draft_becomes_the_message_git_stores() {
    let mut draft = Draft {
        subject: "  The subject  ".into(),
        body: "  The body.  ".into(),
        ..Draft::default()
    };
    assert_eq!(draft.message(), "The subject\n\nThe body.\n");

    draft.body = String::new();
    assert_eq!(
        draft.message(),
        "The subject",
        "no trailing blank line when there is no body"
    );
}

#[test]
fn committing_needs_a_subject_and_a_repository_that_is_not_mid_operation() {
    let mut app = app_with(3);

    // No subject yet.
    let _ = app.update(Message::Repo(0, RepoMessage::CommitRequested));
    assert!(app.app.toasts.is_empty(), "nothing was attempted");

    app.app.repos[0].draft.subject = "Subject".into();
    app.app.repos[0].state = RepoState::Rebasing;
    let _ = app.update(Message::Repo(0, RepoMessage::CommitRequested));
    assert!(
        app.app.toasts.is_empty(),
        "a repository mid-rebase does not offer to commit"
    );
}

#[test]
fn a_failed_commit_keeps_the_message_the_user_wrote() {
    // A rejected hook must not cost them the text.
    let mut app = app_with(3);
    app.app.repos[0].draft.subject = "Subject".into();
    app.app.repos[0].draft.body = "Body".into();

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Committed(Box::new(Err(UiError::new(
            "the pre-commit hook failed",
            "",
        )))),
    ));

    let draft = &app.app.active_repo().unwrap().draft;
    assert_eq!(draft.subject, "Subject");
    assert_eq!(draft.body, "Body");
    assert_eq!(app.app.toasts.len(), 1);
}

#[test]
fn a_successful_commit_clears_the_draft() {
    let mut app = app_with(3);
    app.app.repos[0].draft.subject = "Subject".into();
    app.app.repos[0].draft.amend = true;

    let id = ObjectId::from_hex(&format!("{:040x}", 7)).unwrap();
    let _ = app.update(Message::Repo(0, RepoMessage::Committed(Box::new(Ok(id)))));

    let draft = &app.app.active_repo().unwrap().draft;
    assert!(draft.subject.is_empty());
    assert!(!draft.amend, "and stops amending");
}

#[test]
fn a_pasted_message_folds_its_extra_lines_into_the_body() {
    // Newlines are how a subject stops being a subject.
    let mut app = app_with(3);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::SubjectChanged("Subject line\nand the rest".into()),
    ));

    let draft = &app.app.active_repo().unwrap().draft;
    assert_eq!(draft.subject, "Subject line");
    assert_eq!(draft.body, "and the rest");
}

/// It showed the files of the commit again until the next one, ticked.
#[test]
fn a_status_begun_before_a_commit_does_not_end_it() {
    let lines = [(LineKind::Added, "x")];
    let both = || vec![edited("a.rs", &lines), edited("b.rs", &lines)];
    let id = ObjectId::from_hex(&"a".repeat(40)).unwrap();
    let mut app = app_with(3);
    let _ = app.update(status_of(vec![], both()));
    let out = RepoMessage::Ticked(vec!["b.rs".into()], false);
    let _ = app.update(Message::Repo(0, out));
    app.app.repos[0].draft.subject = "one".to_owned();
    let _ = app.update(Message::Repo(0, RepoMessage::CommitAllRequested));

    let saved = RepoMessage::RepositoryChanged(Change::Worktree);
    let _ = app.update(Message::Repo(0, saved));
    let _ = app.update(Message::Repo(0, RepoMessage::Committed(Box::new(Ok(id)))));
    let _ = app.update(status_of(vec![], both()));
    assert!(
        app.app.repos[0].ticks.is_committing(),
        "that was the old one"
    );

    let _ = app.update(status_of(vec![], vec![edited("b.rs", &lines)]));
    let repo = &app.app.repos[0];
    assert!(!repo.ticks.is_committing());
    assert!(repo.ticked().is_empty(), "b.rs was left out, and still is");
}
