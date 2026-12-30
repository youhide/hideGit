use super::*;

#[test]
fn dropping_a_branch_asks_before_anything_runs() {
    let mut app = app_with_branches();

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::BranchDropped {
            source: "feature".to_owned(),
            target: "main".to_owned(),
        },
    ));

    let sheet = app.app.sheet.as_ref().expect("a drop asks first");
    let labels: Vec<&str> = sheet.items.iter().map(|i| i.label.as_str()).collect();
    // Every entry names both branches: a gesture is exactly the thing whose
    // direction people misread.
    assert!(
        labels.contains(&"Merge feature into main"),
        "got {labels:?}"
    );
    assert!(
        labels.contains(&"Rebase main onto feature…"),
        "got {labels:?}"
    );
    assert_eq!(sheet.title, "feature → main");
}

#[test]
fn the_drag_direction_does_not_change_what_is_offered() {
    // Both operations act on the checked-out branch, so dragging `main`
    // onto `feature` offers exactly what the reverse does. Only the title
    // records which way the hand moved.
    let mut app = app_with_branches();

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::BranchDropped {
            source: "main".to_owned(),
            target: "feature".to_owned(),
        },
    ));

    let sheet = app.app.sheet.as_ref().expect("a drop asks first");
    let labels: Vec<&str> = sheet.items.iter().map(|i| i.label.as_str()).collect();
    assert!(
        labels.contains(&"Merge feature into main"),
        "got {labels:?}"
    );
    assert_eq!(sheet.title, "main → feature");
}

#[test]
fn a_drop_between_two_branches_you_are_not_on_says_so() {
    // Both operations need a checkout first, and doing that silently is the
    // unintended thing the gesture has to avoid.
    let mut app = app_with_branches();

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::BranchDropped {
            source: "one".to_owned(),
            target: "two".to_owned(),
        },
    ));

    assert!(app.app.sheet.is_none());
    assert_eq!(app.app.toasts.len(), 1);
    assert!(
        app.app.toasts[0].summary.contains("checked out"),
        "got {:?}",
        app.app.toasts[0].summary
    );
}

#[test]
fn a_drop_mid_operation_says_what_is_in_the_way() {
    let mut app = app_with_branches();
    {
        let repo = app.app.repos.get_mut(0).unwrap();
        repo.state = RepoState::Rebasing;
    }

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::BranchDropped {
            source: "feature".to_owned(),
            target: "main".to_owned(),
        },
    ));

    // A rebase owns HEAD until it is finished or aborted.
    assert!(app.app.sheet.is_none());
    let said: Vec<_> = app.app.toasts.iter().map(|toast| &toast.advice).collect();
    assert_eq!(said, [app.app.text.get("commit.blocked.in-progress")]);
}

#[test]
fn a_hard_reset_names_what_it_will_destroy() {
    let mut app = app_with(3);
    {
        let repo = app.app.repos.get_mut(0).unwrap();
        *repo.status = dirty();
    }
    let id = app.app.active_repo().unwrap().graph.commits[1].id;

    drive::settle(
        &mut app,
        Message::Repo(
            0,
            RepoMessage::ResetRequested {
                to: id,
                mode: ResetMode::Hard,
            },
        ),
    );

    let confirming = app.app.confirming.as_ref().expect("a hard reset confirms");
    // A warning that counts what is at stake is one people read. The untracked
    // file is not: a hard reset leaves it where it is.
    assert!(
        confirming.body.contains('2'),
        "it names how much is at stake, got {:?}",
        confirming.body
    );
    assert_eq!(confirming.confirm_label, "Hard reset");
}

#[test]
fn the_gentler_resets_do_not_confirm() {
    // Confirming a soft reset would teach people to click through the
    // warning that matters.
    for mode in [ResetMode::Soft, ResetMode::Mixed] {
        let mut app = app_with(3);
        let id = app.app.active_repo().unwrap().graph.commits[1].id;

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::ResetRequested { to: id, mode },
        ));

        assert!(
            app.app.confirming.is_none(),
            "{mode:?} keeps the work as changes and needs no warning"
        );
    }
}

#[test]
fn rebasing_confirms_because_it_rewrites_history() {
    let mut app = app_with(3);

    drive::settle(
        &mut app,
        Message::Repo(
            0,
            RepoMessage::RebaseRequested {
                onto: "main".to_owned(),
                autosquash: false,
            },
        ),
    );

    let confirming = app.app.confirming.as_ref().expect("a rebase confirms");
    assert!(
        confirming.body.contains("new id"),
        "it says the commits are rewritten, got {:?}",
        confirming.body
    );
    // And confirming runs a rebase onto the branch that was asked for. The
    // body being right about *what* happens is worth little if the button
    // underneath carries a different branch.
    assert!(
        matches!(
            &*confirming.action,
            Message::Repo(
                0,
                RepoMessage::RebaseConfirmed {
                    onto,
                    autosquash: false
                }
            ) if onto == "main"
        ),
        "the confirm button carries {:?}",
        confirming.action
    );
}

#[test]
fn asking_to_squash_fixups_says_so_in_the_dialog_and_carries_it_through() {
    // The two rebases differ in how many commits they rewrite, so which one
    // is about to run has to be visible before it does — and the answer has
    // to survive the dialog rather than being decided afterwards.
    let mut app = app_with(3);

    drive::settle(
        &mut app,
        Message::Repo(
            0,
            RepoMessage::RebaseRequested {
                onto: "main".to_owned(),
                autosquash: true,
            },
        ),
    );

    let confirming = app.app.confirming.as_ref().expect("a rebase confirms");
    assert!(
        confirming.body.contains("fixup!"),
        "the dialog says what squashing does, got {:?}",
        confirming.body
    );
    assert!(
        confirming.body.contains("new id"),
        "and still warns that commits are rewritten, got {:?}",
        confirming.body
    );
    assert!(
        matches!(
            &*confirming.action,
            Message::Repo(
                0,
                RepoMessage::RebaseConfirmed {
                    autosquash: true,
                    ..
                }
            )
        ),
        "the confirm button carries {:?}",
        confirming.action
    );
}

#[test]
fn the_drop_sheet_offers_the_interactive_rebase_by_its_own_message() {
    // Three entries, three different operations. The plain rebase and the
    // interactive one differ only in the message they carry, so a sheet that
    // wired both to the same one would look right and do the wrong thing.
    let mut app = app_with_branches();

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::BranchDropped {
            source: "feature".to_owned(),
            target: "main".to_owned(),
        },
    ));

    let sheet = app.app.sheet.as_ref().expect("a drop asks first");
    let interactive = sheet
        .items
        .iter()
        .find(|item| item.label.contains("interactively"))
        .expect("the sheet offers an interactive rebase");

    assert!(
        matches!(
            &interactive.message,
            Message::Repo(0, RepoMessage::RebasePlanRequested(onto)) if onto == "feature"
        ),
        "the interactive entry carries {:?}",
        interactive.message
    );
}

#[test]
fn a_plan_that_could_not_be_read_closes_the_editor_and_says_so() {
    // Otherwise the editor sits open over the graph with no steps in it,
    // which reads as a rebase with nothing to do rather than as a failure.
    let mut app = app_planning();
    assert!(app.app.active_repo().unwrap().plan.is_some());

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::RebasePlanLoaded(Box::new(Err(UiError::new("not a valid ref", "")))),
    ));

    assert!(
        app.app.active_repo().unwrap().plan.is_none(),
        "a failed preview must not leave an empty editor open"
    );
    assert_eq!(app.app.toasts.len(), 1, "and it has to be reported");
}

#[test]
fn a_commit_mid_operation_says_why_it_offers_nothing() {
    // A merge or rebase owns HEAD until it is finished or aborted, and every
    // action on the sheet moves it.
    let mut app = app_with(3);
    {
        let repo = app.app.repos.get_mut(0).unwrap();
        repo.state = RepoState::Merging;
    }
    let id = app.app.active_repo().unwrap().graph.commits[0].id;

    let _ = app.update(Message::Repo(0, RepoMessage::CommitActionsRequested(id)));

    let why = app.app.text.get("commit.blocked.in-progress").to_owned();
    let sheet = sheet_of(&app);
    assert_eq!(sheet.items.len(), 6);
    assert!(
        sheet
            .items
            .iter()
            .all(|item| item.off.as_ref() == Some(&why))
    );

    let _ = app.update(Message::SheetStepped(1));
    assert_eq!(sheet_of(&app).selected, None, "there is nothing to choose");
}

fn plan_of(app: &Hidegit) -> &crate::state::RebaseEditor {
    app.app.active_repo().unwrap().plan.as_ref().unwrap()
}

/// The summaries in plan order, which is what a reorder is about.
fn plan_order(app: &Hidegit) -> Vec<String> {
    plan_of(app)
        .steps
        .iter()
        .map(|s| s.commit.summary.clone())
        .collect()
}

#[test]
fn dragging_a_row_across_the_list_moves_only_that_row() {
    // Remove-and-insert, not a swap. Swapping the ends would send the first
    // commit to the bottom — reordering a row nobody touched — and for a
    // rebase plan that is a different history.
    let mut app = app_planning();
    let before = plan_order(&app);
    assert_eq!(before.len(), 3);

    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDragStarted(2)));
    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDraggedOver(0)));
    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDropped));

    assert_eq!(
        plan_order(&app),
        vec![before[2].clone(), before[0].clone(), before[1].clone()],
        "the dragged row landed at the top and the other two shifted down"
    );
}

#[test]
fn a_press_that_never_leaves_its_row_reorders_nothing() {
    // Pressing arms a drag; it does not perform one. Otherwise every click
    // on a row would be a reorder waiting for a twitch.
    let mut app = app_planning();
    let before = plan_order(&app);

    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDragStarted(2)));
    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDropped));

    assert_eq!(plan_order(&app), before);
}

#[test]
fn crossing_a_row_without_a_drag_in_progress_changes_nothing() {
    // `on_enter` fires whenever the pointer crosses a row, drag or no drag.
    // Acting on it unconditionally would reorder the plan on hover.
    let mut app = app_planning();
    let before = plan_order(&app);
    // A row other than the selected one, or a reorder "from the selection"
    // would be a no-op and this would pass against a broken guard.
    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowSelected(0)));

    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDraggedOver(2)));

    assert_eq!(plan_order(&app), before);
}

#[test]
fn the_selection_follows_the_row_being_dragged() {
    // The row under the cursor is the one still being thought about, so the
    // move buttons and the keyboard must act on it rather than on wherever
    // the selection happened to be.
    let mut app = app_planning();
    // Away from both ends of the drag, so the assertion below is about the
    // selection *moving* rather than about where it already was.
    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowSelected(1)));
    assert_eq!(plan_of(&app).selected, 1);

    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDragStarted(2)));
    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDraggedOver(0)));

    assert_eq!(plan_of(&app).selected, 0);
}

#[test]
fn a_drag_that_crosses_several_rows_keeps_following_the_pointer() {
    // The drag is re-armed at each crossing, so the row keeps moving with
    // the cursor instead of stopping after the first one.
    let mut app = app_planning();
    let before = plan_order(&app);

    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDragStarted(0)));
    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDraggedOver(1)));
    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDraggedOver(2)));
    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDropped));

    assert_eq!(
        plan_order(&app),
        vec![before[1].clone(), before[2].clone(), before[0].clone()],
        "the row travelled the whole way rather than stopping at the first crossing"
    );
}

#[test]
fn releasing_ends_the_drag_so_the_next_hover_does_not_reorder() {
    let mut app = app_planning();

    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDragStarted(0)));
    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDropped));
    let after_release = plan_order(&app);

    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDraggedOver(2)));

    assert_eq!(plan_order(&app), after_release);
    assert_eq!(plan_of(&app).dragging, None);
}

#[test]
fn a_loaded_plan_starts_as_all_picks() {
    let app = app_planning();
    let plan = plan_of(&app);

    assert_eq!(plan.steps.len(), 3);
    assert_eq!(plan.kept(), 3);
    assert!(
        plan.steps
            .iter()
            .all(|s| matches!(s.action, RebaseAction::Pick))
    );
    // All picks is exactly an ordinary rebase, so it is runnable as it
    // stands — opening the editor must not require editing anything.
    assert!(plan.blocked().is_none());
}

#[test]
fn moving_a_step_carries_the_selection_with_it() {
    let mut app = app_planning();
    let first = plan_of(&app).steps[0].commit.id;

    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowSelected(0)));
    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowMoved(1)));

    let plan = plan_of(&app);
    assert_eq!(plan.steps[1].commit.id, first, "the step moved down one");
    assert_eq!(
        plan.selected, 1,
        "the selection follows it, or the next move acts on a different commit"
    );
}

#[test]
fn moving_is_clamped_at_both_ends() {
    // A step that jumped from the top to the bottom would be a reorder
    // nobody asked for.
    let mut app = app_planning();
    let before: Vec<_> = plan_of(&app).steps.iter().map(|s| s.commit.id).collect();

    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowSelected(0)));
    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowMoved(-1)));

    let after: Vec<_> = plan_of(&app).steps.iter().map(|s| s.commit.id).collect();
    assert_eq!(before, after);
    assert_eq!(plan_of(&app).selected, 0);
}

#[test]
fn a_message_typed_in_the_plan_is_only_given_by_a_reword() {
    let mut app = app_planning();
    let id = plan_of(&app).steps[1].commit.id;
    for message in [
        RepoMessage::PlanActionChosen(1, RebaseAction::Reword),
        RepoMessage::PlanMessageChanged(1, "better".to_owned()),
    ] {
        let _ = app.update(Message::Repo(0, message));
    }
    assert_eq!(
        plan_of(&app).messages(),
        HashMap::from([(id, "better".to_owned())])
    );

    // Moved, the step takes its message along.
    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowMoved(-1)));
    assert_eq!(plan_of(&app).steps[0].message.as_deref(), Some("better"));

    let choose = |action| Message::Repo(0, RepoMessage::PlanActionChosen(0, action));
    let _ = app.update(choose(RebaseAction::Pick));
    assert!(plan_of(&app).messages().is_empty());
    let _ = app.update(choose(RebaseAction::Reword));
    assert_eq!(plan_of(&app).messages().len(), 1, "it was kept");

    let blank = RepoMessage::PlanMessageChanged(0, " \n".to_owned());
    let _ = app.update(Message::Repo(0, blank));
    assert_eq!(plan_of(&app).blocked(), Some("plan.blocked.no-message"));
}

#[test]
fn a_rebase_keeps_its_messages_until_it_is_over() {
    let mut app = app_planning();
    for message in [
        RepoMessage::PlanActionChosen(1, RebaseAction::Reword),
        RepoMessage::PlanMessageChanged(1, "better".to_owned()),
        RepoMessage::Allowed(Box::new(RepoMessage::PlanStarted)),
    ] {
        let _ = app.update(Message::Repo(0, message));
    }
    let finished = |outcome| {
        let result = Box::new(Ok(outcome));
        Message::Repo(0, RepoMessage::SequenceFinished(result))
    };
    let at = app.app.repos[0].graph.commits[0].id;
    let _ = app.update(finished(SequenceOutcome::Stopped {
        at,
        conflicts: Vec::new(),
    }));
    assert_eq!(app.app.repos[0].rewords.len(), 1);
    let _ = app.update(finished(SequenceOutcome::DONE));
    assert!(app.app.repos[0].rewords.is_empty());
}

#[test]
fn a_plan_that_squashes_first_says_why_it_cannot_run() {
    // `squash` folds into the commit above, and the first step has none.
    // Git refuses it outright, so the editor does too — with the sentence,
    // because a greyed button that explains nothing is a dead end.
    let mut app = app_planning();

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::PlanActionChosen(0, RebaseAction::Squash),
    ));

    let why = plan_of(&app).blocked().expect("it cannot run");
    assert!(why == "plan.blocked.first", "got {why:?}");
}

#[test]
fn dropping_everything_is_refused() {
    let mut app = app_planning();
    for at in 0..3 {
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::PlanActionChosen(at, RebaseAction::Drop),
        ));
    }

    let plan = plan_of(&app);
    assert_eq!(plan.kept(), 0);
    assert!(
        plan.blocked() == Some("plan.blocked.all-dropped"),
        "a branch with every commit dropped is not what anyone means"
    );
}

#[test]
fn starting_a_blocked_plan_does_nothing_and_keeps_the_editor_open() {
    let mut app = app_planning();
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::PlanActionChosen(0, RebaseAction::Squash),
    ));

    let _ = app.update(Message::Repo(0, RepoMessage::PlanStarted));

    assert!(
        app.app.active_repo().unwrap().plan.is_some(),
        "a refused start must not close the screen and lose the plan"
    );
}

#[test]
fn cancelling_needs_no_confirmation_because_nothing_has_run() {
    let mut app = app_planning();

    let _ = app.update(Message::Repo(0, RepoMessage::PlanDismissed));

    assert!(app.app.active_repo().unwrap().plan.is_none());
    assert!(
        app.app.confirming.is_none(),
        "nothing touched the repository, so there is nothing to warn about"
    );
}

#[test]
fn the_plan_keeps_the_order_on_screen() {
    // The editor shows oldest first, which is todo order. If `plan()` did
    // not preserve it, every reorder would be silently inverted.
    let mut app = app_planning();
    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowSelected(2)));
    let _ = app.update(Message::Repo(0, RepoMessage::PlanRowMoved(-1)));

    let editor = plan_of(&app);
    let on_screen: Vec<_> = editor.steps.iter().map(|s| s.commit.id).collect();
    let handed_over: Vec<_> = editor.plan().steps().iter().map(|s| s.commit).collect();

    assert_eq!(on_screen, handed_over);
}
