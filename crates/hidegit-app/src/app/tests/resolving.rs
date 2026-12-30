use super::*;

#[test]
fn a_loaded_conflict_starts_undecided() {
    let app = app_resolving();
    let resolver = app.app.active_repo().unwrap().resolver.as_ref().unwrap();

    assert_eq!(resolver.conflict_count(), 1);
    assert_eq!(resolver.remaining(), 1);
    assert!(
        !resolver.is_resolved(),
        "nothing is decided until the user decides it"
    );
    // Rendering an untouched file must reproduce it, or merely opening the
    // resolver would rewrite the working tree.
    assert_eq!(resolver.rendered(), MARKED);
}

#[test]
fn choosing_a_side_resolves_that_conflict() {
    let mut app = app_resolving();

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::ConflictResolved(0, Resolution::Theirs),
    ));

    let resolver = app.app.active_repo().unwrap().resolver.as_ref().unwrap();
    assert!(resolver.is_resolved());
    assert_eq!(resolver.remaining(), 0);
    assert_eq!(resolver.rendered(), "before\ntheirs\nafter\n");
}

/// A file with four conflicts, and what was sent about it.
fn resolving_four(messages: &[RepoMessage]) -> Hidegit {
    let mut app = app_resolving();
    let file = hidegit_core::conflict::parse(&MARKED.repeat(4)).unwrap();
    let loaded = Box::new(Ok((PathBuf::from("shared.txt"), file)));
    let _ = app.update(Message::Repo(0, RepoMessage::ConflictFileLoaded(loaded)));
    for message in messages {
        let _ = app.update(Message::Repo(0, message.clone()));
    }
    app
}

#[test]
fn a_decision_goes_on_to_the_next_conflict_without_one() {
    let take = |at| RepoMessage::ConflictResolved(at, Resolution::Ours);
    let at = |messages: &[RepoMessage]| resolver_of(&resolving_four(messages)).focused;
    let to = RepoMessage::ConflictStepped;
    assert_eq!(at(&[take(0)]), 1);
    // Over one that is decided already.
    assert_eq!(at(&[to(1), take(1), to(-3), take(0)]), 2);
    // From the last to one further up, and from there to the next.
    assert_eq!(at(&[to(3), take(3)]), 0);
    assert_eq!(at(&[to(3), take(3), take(0)]), 1);
    // With nothing left it stays.
    let all = [to(3), take(3), take(0), take(1), take(2)];
    assert_eq!(at(&all), 2);
    assert!(resolver_of(&resolving_four(&all)).is_resolved());
}

#[test]
fn another_decision_about_the_same_conflict_moves_nothing() {
    let changed = [
        RepoMessage::ConflictResolved(0, Resolution::Ours),
        RepoMessage::ConflictStepped(-1),
        RepoMessage::ConflictResolved(0, Resolution::Theirs),
    ];
    let app = resolving_four(&changed);
    assert_eq!(resolver_of(&app).focused, 0);
    assert_eq!(resolver_of(&app).resolutions[0], Resolution::Theirs);

    // Neither does typing, which is not over with its first letter.
    let typed = [
        RepoMessage::ConflictEditToggled,
        RepoMessage::ConflictEdited("a".to_owned()),
    ];
    assert_eq!(resolver_of(&resolving_four(&typed)).focused, 0);
}

#[test]
fn taking_a_decision_back_goes_to_its_conflict() {
    let mut app = resolving_four(&[
        RepoMessage::ConflictResolved(0, Resolution::Ours),
        RepoMessage::ConflictResolved(1, Resolution::Theirs),
        RepoMessage::ConflictStepped(-1),
        RepoMessage::ConflictResolved(1, Resolution::Both),
        RepoMessage::ConflictStepped(-1),
        RepoMessage::ConflictEditToggled,
        RepoMessage::ConflictEdited("a".to_owned()),
        RepoMessage::ConflictEdited("ab".to_owned()),
        RepoMessage::ConflictStepped(3),
    ]);
    let left = Resolution::Unresolved;
    for (at, before) in [
        (0, Resolution::Ours),
        (1, Resolution::Theirs),
        (1, left.clone()),
        (0, left.clone()),
        // There is nothing more.
        (0, left),
    ] {
        let _ = app.update(Message::Repo(0, RepoMessage::ConflictUndone));
        assert_eq!(resolver_of(&app).focused, at);
        assert_eq!(resolver_of(&app).resolutions[at], before);
    }

    // From elsewhere, too.
    let back = [
        RepoMessage::ConflictResolved(0, Resolution::Ours),
        RepoMessage::ConflictResolved(0, Resolution::Unresolved),
    ];
    assert_eq!(resolver_of(&resolving_four(&back)).focused, 0);
}

#[test]
fn nothing_is_taken_back_out_of_sight() {
    let mut app = resolving_four(&[RepoMessage::ConflictResolved(0, Resolution::Ours)]);
    let commit = app.app.repos[0].graph.commits[0].id;
    app.app.repos[0].selection = Some(Selection::Commit(commit));
    let _ = app.update(Message::Repo(0, RepoMessage::ConflictUndone));
    assert_eq!(resolver_of(&app).resolutions[0], Resolution::Ours);
}

#[test]
fn the_conflicts_that_are_left_are_gone_round() {
    let left = RepoMessage::ConflictLeftRequested;
    let mut app = resolving_four(&[
        RepoMessage::ConflictStepped(1),
        RepoMessage::ConflictResolved(1, Resolution::Ours),
    ]);
    for expected in [3, 0, 2] {
        let _ = app.update(Message::Repo(0, left.clone()));
        assert_eq!(resolver_of(&app).focused, expected);
    }
}

#[test]
fn a_conflict_is_shown_with_the_lines_around_it() {
    let file = "one\ntwo\nthree\n<<<<<<< a\nx\n=======\ny\n>>>>>>> b\n\
                <<<<<<< a\nx\n=======\ny\n>>>>>>> b\nfour\n";
    let file = hidegit_core::conflict::parse(file).unwrap();
    let mut open = crate::state::Resolver::new("f".into(), file);
    assert_eq!(open.around(), [&["two\n", "three\n"][..], &[]]);
    open.step(1);
    assert_eq!(open.around(), [&[][..], &["four\n"]]);
}

#[test]
fn a_failed_parse_leaves_no_resolver_and_says_so() {
    let mut app = app_with(3);

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::ConflictFileLoaded(Box::new(Err(UiError::new(
            "line 4 has a `=======` outside any conflict",
            "",
        )))),
    ));

    // Leaving the file alone is the honest answer: rewriting it from a
    // half-understood parse could lose a side.
    assert!(app.app.active_repo().unwrap().resolver.is_none());
    assert_eq!(app.app.toasts.len(), 1);
}

#[test]
fn stepping_is_clamped_rather_than_wrapping() {
    // Wrapping past the last conflict looks identical to having finished,
    // and the difference is the whole point of the screen.
    let mut app = app_resolving();

    let _ = app.update(Message::Repo(0, RepoMessage::ConflictStepped(1)));
    assert_eq!(
        app.app
            .active_repo()
            .unwrap()
            .resolver
            .as_ref()
            .unwrap()
            .focused,
        0
    );

    let _ = app.update(Message::Repo(0, RepoMessage::ConflictStepped(-1)));
    assert_eq!(
        app.app
            .active_repo()
            .unwrap()
            .resolver
            .as_ref()
            .unwrap()
            .focused,
        0
    );
}

#[test]
fn selecting_a_different_row_closes_the_resolver() {
    let mut app = app_resolving();
    {
        let repo = app.app.repos.get_mut(0).unwrap();
        repo.status.unstaged = vec![change("changed.txt", ChangeStatus::Modified)];
    }

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::StagingRowSelected(crate::state::StagingRow {
            section: Section::Unstaged,
            index: 0,
        }),
    ));

    // The decisions on screen must always belong to the file named above
    // them.
    assert!(app.app.active_repo().unwrap().resolver.is_none());
}

#[test]
fn reopening_the_same_file_keeps_the_decisions_made_so_far() {
    // The watcher refreshes status on every save, and the spec says
    // navigation must never lose a partial resolution.
    let mut app = app_resolving();
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::ConflictResolved(0, Resolution::Ours),
    ));

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::ConflictOpenRequested(PathBuf::from("shared.txt")),
    ));

    let resolver = app.app.active_repo().unwrap().resolver.as_ref().unwrap();
    assert!(
        resolver.is_resolved(),
        "reopening the file already open must not discard the decision"
    );
}

#[test]
fn going_to_another_file_and_back_keeps_the_decisions() {
    let load = |app: &mut Hidegit, path: &str, marked: &str| {
        let file = hidegit_core::conflict::parse(marked).expect("it parses");
        let loaded = Ok((PathBuf::from(path), file));
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::ConflictFileLoaded(Box::new(loaded)),
        ));
    };
    let decided = |app: &Hidegit| app.app.repos[0].resolver.as_ref().unwrap().is_resolved();
    let mut app = app_resolving();
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::ConflictResolved(0, Resolution::Ours),
    ));

    load(&mut app, "other.txt", MARKED);
    assert!(!decided(&app));
    load(&mut app, "shared.txt", MARKED);
    assert!(decided(&app), "the first file's decision came back");

    // The file is not what it was, so neither is what was decided about it.
    load(&mut app, "other.txt", MARKED);
    load(&mut app, "shared.txt", &MARKED.replace("theirs", "changed"));
    assert!(!decided(&app));
}

#[test]
fn a_file_that_changed_on_disk_is_read_again_and_keeps_what_still_holds() {
    let two = |first: &str| {
        let second = MARKED.replace("ours", "ours too");
        hidegit_core::conflict::parse(&format!("{first}{second}")).unwrap()
    };
    let mut app = app_resolving();
    let mut send = |message| {
        let _ = app.update(Message::Repo(0, message));
        let open = app.app.repos[0].resolver.as_ref().expect("still open");
        (open.changed, open.resolutions.clone(), open.focused)
    };
    let loaded =
        |file| RepoMessage::ConflictFileLoaded(Box::new(Ok((PathBuf::from("shared.txt"), file))));
    send(loaded(two(MARKED)));
    send(RepoMessage::ConflictResolved(0, Resolution::Ours));
    send(RepoMessage::ConflictResolved(1, Resolution::Theirs));
    send(RepoMessage::ConflictStepped(1));

    let path = PathBuf::from("shared.txt");
    let refused = UiError::from(GitError::FileChanged(path));
    let (changed, kept, _) = send(RepoMessage::ConflictSaved(Box::new(Err(refused))));
    assert!(changed);
    assert_eq!(kept, [Resolution::Ours, Resolution::Theirs]);

    // The first conflict was edited, and the second is as it was.
    let edited = two(&MARKED.replace("theirs", "theirs, edited"));
    let (changed, kept, at) = send(loaded(edited));
    assert!(!changed);
    assert_eq!(kept, [Resolution::Unresolved, Resolution::Theirs]);
    assert_eq!(at, 1);
    assert!(app.app.toasts.is_empty(), "said beside the file");
}

#[test]
fn a_finished_operation_forgets_the_decisions() {
    let mut app = app_resolving();
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::ConflictResolved(0, Resolution::Ours),
    ));
    app.app.repos[0].park_resolver();
    assert_eq!(app.app.repos[0].parked.len(), 1);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Allowed(Box::new(RepoMessage::SequenceAbortConfirmed)),
    ));
    assert!(app.app.repos[0].parked.is_empty());
}

#[test]
fn a_file_saved_does_not_close_the_one_opened_meanwhile() {
    let mut app = app_resolving();
    let saved = |path: &str| {
        Message::Repo(
            0,
            RepoMessage::ConflictSaved(Box::new(Ok(PathBuf::from(path)))),
        )
    };
    let _ = app.update(saved("other.txt"));
    assert!(app.app.repos[0].resolver.is_some());
    let _ = app.update(saved("shared.txt"));
    assert!(app.app.repos[0].resolver.is_none());
}

#[test]
fn typed_text_keeps_the_line_endings_of_the_file() {
    let mut app = app_resolving();
    let file = hidegit_core::conflict::parse(&MARKED.replace('\n', "\r\n")).unwrap();
    app.app.repos[0].resolver = Some(crate::state::Resolver::new("shared.txt".into(), file));
    for message in [
        RepoMessage::ConflictEditToggled,
        RepoMessage::ConflictEdited("one\ntwo".to_owned()),
    ] {
        let _ = app.update(Message::Repo(0, message));
    }
    let rendered = app.app.repos[0].resolver.as_ref().unwrap().rendered();
    assert_eq!(rendered, "before\r\none\r\ntwo\r\nafter\r\n");
}

#[test]
fn a_file_settled_elsewhere_is_not_being_resolved() {
    let mut app = app_resolving();
    app.app.repos[0].selection = Some(Selection::WorkingDirectory);
    assert!(app.app.repos[0].resolving().is_some());
    app.app.repos[0].status.conflicted.clear();
    assert!(app.app.repos[0].resolving().is_none());
}

#[test]
fn aborting_confirms_before_it_throws_anything_away() {
    let mut app = app_resolving();

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::SequenceControlRequested(SequenceControl::Abort),
    ));

    let confirming = app.app.confirming.as_ref().expect("abort confirms first");
    assert!(
        confirming.title.contains("merge"),
        "it names the operation being abandoned, got {:?}",
        confirming.title
    );
    assert!(
        app.app.active_repo().unwrap().resolver.is_some(),
        "nothing is discarded until the confirmation is accepted"
    );
}

#[test]
fn a_custom_resolution_keeps_its_line_terminators() {
    // A hand-typed resolution goes back through `render` alongside the
    // other sides, so it has to arrive in the same shape: one entry per
    // line, terminator included.
    assert_eq!(
        split_kept("one\ntwo\n", "\n"),
        vec!["one\n".to_owned(), "two\n".to_owned()]
    );
    // A last line with no terminator stays that way.
    assert_eq!(
        split_kept("one\ntwo", "\n"),
        vec!["one\n".to_owned(), "two".to_owned()]
    );
    assert!(split_kept("", "\n").is_empty());
}

// ---- the conflict edit-and-save path ---------------------------------
//
// The resolver's parser is thoroughly covered in `hidegit-core`. The path
// from "the user typed in the result pane" to "the file is written and
// staged" was not covered anywhere: four of its messages had never been
// dispatched by a test.

#[test]
fn opening_the_editor_seeds_it_rather_than_starting_blank() {
    // Editing starts from what the current choice would produce. A blank
    // pane would make the common case — take one side, then fix a line —
    // into retyping the whole hunk.
    let mut app = app_resolving();
    assert!(resolver_of(&app).editor.is_none());

    let _ = app.update(Message::Repo(0, RepoMessage::ConflictEditToggled));

    let editor = resolver_of(&app)
        .editor
        .as_ref()
        .expect("toggling opens the editor");
    assert!(
        editor.contains("ours"),
        "an undecided conflict seeds from our side, got {editor:?}"
    );

    // And toggling again closes it.
    let _ = app.update(Message::Repo(0, RepoMessage::ConflictEditToggled));
    assert!(resolver_of(&app).editor.is_none());
}

#[test]
fn typing_in_the_result_pane_becomes_the_resolution() {
    let mut app = app_resolving();
    let _ = app.update(Message::Repo(0, RepoMessage::ConflictEditToggled));

    let typed = format!("!{}", resolver_of(&app).editor.as_deref().unwrap());
    let _ = app.update(Message::Repo(0, RepoMessage::ConflictEdited(typed)));

    assert!(
        resolver_of(&app).is_resolved(),
        "text the user typed is a decision"
    );
    assert!(
        resolver_of(&app).rendered().contains('!'),
        "and it is what gets written"
    );
}

#[test]
fn an_undecided_conflict_cannot_be_marked_resolved() {
    // Nothing is written until every region has been decided. Writing a
    // file that still carries an undecided region would stage Git's own
    // markers into the index.
    let mut app = app_resolving();
    assert!(!resolver_of(&app).is_resolved());

    let _ = app.update(Message::Repo(0, RepoMessage::ConflictMarkedResolved));

    assert!(
        app.app.active_repo().unwrap().resolver.is_some(),
        "the resolver stays open on a file nobody has finished"
    );
}

#[test]
fn a_saved_conflict_closes_the_resolver_and_a_failed_one_keeps_it() {
    let mut app = app_resolving();

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::ConflictSaved(Box::new(Err(UiError::new("permission denied", "")))),
    ));
    assert!(
        app.app.active_repo().unwrap().resolver.is_some(),
        "a write that failed must not look like it worked"
    );
    assert_eq!(app.app.toasts.len(), 1);

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::ConflictSaved(Box::new(Ok(PathBuf::from("shared.txt")))),
    ));
    assert!(
        app.app.active_repo().unwrap().resolver.is_none(),
        "a staged file is no longer conflicted, so there is nothing to show"
    );
}

#[test]
fn space_does_not_mark_a_conflict_resolved() {
    // Staging one tells Git it is settled, with its markers still in it.
    let (mut app, sent) = (app_staging(), RepoMessage::StageToggleResolved(true));
    app.app.repos[0].status.staged = vec![change("staged.rs", ChangeStatus::Modified)];
    let row = |section| crate::state::StagingRow { section, index: 0 };
    let stages = |app: &mut Hidegit, section| {
        if let DetailPane::WorkingDirectory { selected, .. } = &mut app.app.repos[0].detail {
            *selected = Some(row(section));
        }
        let sent = tests::drive::update_and_drive(app, Message::Repo(0, sent.clone()));
        sent.iter()
            .any(|m| matches!(m, Message::Repo(_, RepoMessage::TicksWritten(_))))
    };
    assert!(stages(&mut app, Section::Unstaged));
    assert!(!stages(&mut app, Section::Conflicted));
}
