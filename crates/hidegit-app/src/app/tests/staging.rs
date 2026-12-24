use super::*;

#[test]
fn space_stages_only_when_nothing_holds_focus() {
    // The safety-critical half: `false` means a field has focus, and the key
    // belongs to it. Staging then would put a file in the index in the
    // middle of a sentence.
    let fake = Arc::new(FakeBackend::new().with_commits(commits(3)));
    let mut app = Hidegit::default();
    let mut opened = opened(3);
    opened.backend = Arc::clone(&fake) as Arc<dyn GitBackend>;
    opened.status = dirty();
    let _ = app.update(Message::RepositoryOpened(Box::new(Ok(opened))));
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::StagingRowSelected(crate::state::StagingRow {
            section: Section::Unstaged,
            index: 0,
        }),
    ));

    let _ = app.update(Message::Repo(0, RepoMessage::StageToggleResolved(false)));
    assert!(
        fake.writes().is_empty(),
        "a focused field owns the key, so nothing is staged"
    );
}

#[test]
fn picked_lines_are_kept_until_they_are_let_go() {
    let mut app = staging(crate::state::Section::Unstaged, 0);

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::LinesPicked(vec![(0, 2)], true),
    ));
    let DetailPane::WorkingDirectory { lines, .. } = &app.app.active_repo().unwrap().detail else {
        panic!("the staging view is open");
    };
    assert!(lines.contains(&(0, 2)));

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::LinesPicked(vec![(0, 2)], false),
    ));
    let DetailPane::WorkingDirectory { lines, .. } = &app.app.active_repo().unwrap().detail else {
        panic!("the staging view is open");
    };
    assert!(lines.is_empty());
}

/// A diff that hides changes of whitespace is there to be read.
#[test]
fn no_hunk_is_taken_from_a_diff_that_leaves_something_out() {
    use LineKind::{Added, Removed};
    let mut file = edited("a.rs", &[(Removed, "a"), (Added, "b")]);
    file.content = FileDiffContent::Abridged {
        hunks: file.content.hunks().to_vec(),
        before: Default::default(),
    };
    for asked in [
        RepoMessage::HunkStageRequested(0),
        RepoMessage::HunkDiscardRequested(0),
    ] {
        let mut app = app_with(1);
        let of = RepoMessage::Selected(Selection::WorkingDirectory);
        let _ = app.update(Message::Repo(0, of));
        let _ = app.update(status_of(vec![], vec![file.clone()]));
        let _ = app.update(Message::Repo(0, asked));
        assert!(app.app.confirming.is_none());
        let said = &app.app.toasts[0].summary;
        assert!(said.contains("leaves out changes of whitespace"), "{said}");
    }
}

#[test]
fn discarding_a_hunk_asks_first_and_says_how_much_goes() {
    use LineKind::{Added, Context, Removed};
    let mut app = app_with(1);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Selected(Selection::WorkingDirectory),
    ));
    // A line that starts with dashes of its own is still one line.
    let lines = [
        (Context, "x"),
        (Removed, "-- old"),
        (Added, "new"),
        (Added, ""),
    ];
    let _ = app.update(status_of(vec![], vec![edited("b.rs", &lines)]));
    let _ = app.update(Message::Repo(0, RepoMessage::HunkDiscardRequested(0)));

    let asked = app.app.confirming.take().expect("nothing was asked");
    assert!(
        asked.body.contains("3 changed lines in b.rs"),
        "{}",
        asked.body
    );
    let Message::Repo(0, RepoMessage::PatchDiscardConfirmed(patch)) = *asked.action else {
        panic!("the dialog does something else");
    };
    assert!(patch.reverse);
    let text = String::from_utf8(patch.text).unwrap();
    assert!(text.contains("--- old\n+new\n+\n"), "{text}");
}

#[test]
fn what_is_staged_cannot_be_discarded() {
    let lines = [(LineKind::Added, "b")];
    let mut app = app_with(1);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Selected(Selection::WorkingDirectory),
    ));
    let _ = app.update(status_of(vec![edited("b.rs", &lines)], vec![]));
    let _ = app.update(Message::Repo(0, RepoMessage::HunkDiscardRequested(0)));
    assert!(app.app.confirming.is_none());
}

#[test]
fn opening_a_different_file_drops_the_line_selection() {
    // The indices meant something about the previous file's diff. Carrying
    // them over would stage whatever happened to sit at those positions.
    let mut app = staging(crate::state::Section::Unstaged, 0);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::LinesPicked(vec![(0, 1)], true),
    ));

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::StagingRowSelected(crate::state::StagingRow {
            section: crate::state::Section::Staged,
            index: 0,
        }),
    ));

    let DetailPane::WorkingDirectory { lines, .. } = &app.app.active_repo().unwrap().detail else {
        panic!("the staging view is open");
    };
    assert!(lines.is_empty());
}

#[test]
fn staging_a_hunk_of_a_file_with_no_diff_loaded_does_nothing() {
    // `dirty()` carries no diffs, so there is no patch to build. The guard
    // matters because an empty patch is an error to `git apply`, not a
    // no-op.
    let mut app = staging(crate::state::Section::Unstaged, 0);
    let _ = app.update(Message::Repo(0, RepoMessage::HunkStageRequested(0)));

    assert!(
        app.app.toasts.is_empty(),
        "and it does not report a failure"
    );
}

#[test]
fn discarding_asks_before_it_acts_and_names_what_is_lost() {
    let mut app = app_with(1);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::DiscardRequested(vec![PathBuf::from("changed.txt")]),
    ));

    let confirmation = app
        .app
        .confirming
        .as_ref()
        .expect("discarding raises a confirmation rather than acting");
    assert!(
        confirmation.body.contains("changed.txt"),
        "it names the file: {}",
        confirmation.body
    );
    assert!(confirmation.body.contains("cannot be undone"));
    assert_eq!(
        confirmation.confirm_label, "Discard",
        "the button says what it does, not OK"
    );
}

/// Git has no copy of a new file, and the question said only that its changes
/// would be lost.
#[test]
fn a_new_file_is_said_to_be_deleted_and_not_only_changed() {
    let changed = |path: &str| hidegit_core::model::FileChange {
        path: path.into(),
        status: ChangeStatus::Modified,
    };
    let asked = |paths: &[&str]| {
        let mut app = app_with(1);
        let status = &mut app.app.repos[0].status;
        status.untracked = vec!["new.txt".into(), "other.txt".into(), "folder/".into()];
        status.unstaged = vec![changed("changed.txt"), changed("too.txt")];
        let paths = paths.iter().map(PathBuf::from).collect();
        let _ = app.update(Message::Repo(0, RepoMessage::DiscardRequested(paths)));
        let asked = app.app.confirming.take().expect("a question");
        (asked.title, asked.body, asked.confirm_label)
    };

    let (title, body, button) = asked(&["new.txt"]);
    assert_eq!((&*title, &*button), ("Delete for good?", "Delete"));
    assert_eq!(
        body,
        "The new file new.txt will be deleted, and Git cannot bring it back."
    );
    let (_, body, button) = asked(&["folder/"]);
    assert!(body.contains("new folder folder/ will be deleted with all that is in it"));
    assert_eq!(button, "Delete");
    let (_, body, button) = asked(&["new.txt", "other.txt"]);
    assert!(body.starts_with("2 new files will be deleted"), "{body}");
    assert!(body.ends_with("new.txt\nother.txt"), "{body}");
    assert_eq!(button, "Delete");
    let (_, body, _) = asked(&["new.txt", "folder/"]);
    assert!(body.starts_with("2 new files and folders will"), "{body}");

    let all = ["changed.txt", "new.txt", "other.txt", "too.txt"];
    let (title, body, button) = asked(&all);
    let (new, old) = body.split_once("\n\nChanges to 2 files").expect(&body);
    assert!(new.starts_with("2 new files") && new.ends_with("new.txt\nother.txt"));
    assert!(old.ends_with("changed.txt\ntoo.txt"), "{old}");
    assert!(title.contains("Discard") && title.contains("delete"));
    assert_eq!(button, "Discard and delete");
}

fn all_kinds_changed() -> Hidegit {
    let changed = |path: &str, status| hidegit_core::model::FileChange {
        path: path.into(),
        status,
    };
    let mut app = app_with(1);
    *app.app.repos[0].status = WorktreeStatus {
        staged: vec![changed("added.txt", ChangeStatus::Added)],
        unstaged: vec![changed("changed.txt", ChangeStatus::Modified)],
        untracked: vec!["new.txt".into()],
        ..WorktreeStatus::default()
    };
    app
}

/// What is staged goes as well, so a file that is only staged is a file deleted.
#[test]
fn discarding_all_asks_first_and_says_that_what_is_staged_goes() {
    let mut app = all_kinds_changed();
    let _ = app.update(Message::Repo(0, RepoMessage::DiscardAllRequested(None)));
    let asked = app.app.confirming.take().expect("a question");
    assert!(asked.loses());
    let (new, rest) = asked.body.split_once("\n\nChanges to").expect(&asked.body);
    assert!(new.starts_with("2 new files"), "{new}");
    assert!(
        new.contains("added.txt") && new.contains("new.txt"),
        "{new}"
    );
    assert!(rest.contains("changed.txt"), "{rest}");
    assert!(rest.contains("What is staged goes too"), "{rest}");
    assert!(rest.ends_with("stash them instead."), "{rest}");
    let Message::Repo(0, RepoMessage::DiscardAllConfirmed(paths)) = *asked.action else {
        panic!("{:?}", asked.action);
    };
    assert_eq!(paths.len(), 3);
}

/// A filter hides files, and what it hides is not thrown away unseen.
#[test]
fn discarding_what_is_shown_is_only_about_that() {
    let mut app = all_kinds_changed();
    let shown = Some(vec!["changed.txt".into()]);
    let _ = app.update(Message::Repo(0, RepoMessage::DiscardAllRequested(shown)));
    let asked = app.app.confirming.take().expect("a question");
    assert!(!asked.body.contains("new.txt"), "{}", asked.body);
    assert!(!asked.body.contains("staged"), "{}", asked.body);
}

#[test]
fn nothing_is_discarded_as_a_whole_in_the_middle_of_a_merge() {
    let asks = |change: fn(&mut OpenRepo)| {
        let mut app = all_kinds_changed();
        change(&mut app.app.repos[0]);
        let _ = app.update(Message::Repo(0, RepoMessage::DiscardAllRequested(None)));
        app.app.confirming.is_some()
    };
    assert!(asks(|_| {}));
    assert!(asks(|repo| repo.state = RepoState::Bisecting));
    assert!(!asks(|repo| repo.state = RepoState::Merging));
    assert!(!asks(|repo| *repo.status = WorktreeStatus::default()));
}

#[test]
fn a_failed_write_becomes_a_toast_carrying_gits_own_words() {
    let mut app = app_with(1);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::WriteFinished(Box::new(Err(UiError::new(
            "git add failed",
            "fatal: pathspec did not match any files",
        )))),
    ));

    assert_eq!(app.app.toasts.len(), 1);
    assert_eq!(
        app.app.toasts[0].details, "fatal: pathspec did not match any files",
        "the toast keeps stderr verbatim rather than paraphrasing it"
    );
}

#[test]
fn the_selected_row_is_resolved_from_the_section_it_sits_in() {
    // `Cmd+Backspace` and the row buttons both need the path behind the
    // open row, and the same path can sit in two sections at once.
    let app = staging(crate::state::Section::Unstaged, 0);
    let repo = app.app.active_repo().unwrap();
    assert_eq!(
        selected_path(repo),
        Some((
            crate::state::Section::Unstaged,
            PathBuf::from("changed.txt")
        ))
    );

    let app = staging(crate::state::Section::Staged, 0);
    let repo = app.app.active_repo().unwrap();
    assert_eq!(
        selected_path(repo),
        Some((crate::state::Section::Staged, PathBuf::from("staged.txt")))
    );
}

#[test]
fn discarding_a_staged_row_by_keyboard_does_nothing() {
    // Throwing away a staged change is unstage-then-destroy: two decisions,
    // so one key must not stand for both.
    let mut app = staging(crate::state::Section::Staged, 0);
    let _ = app.update(Message::Repo(0, RepoMessage::DiscardSelectedRequested));

    assert!(app.app.confirming.is_none());
}
