use super::*;

// ---- branches ----

#[test]
fn deleting_a_branch_asks_before_it_acts_and_never_forces() {
    let mut app = app_with(1);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::BranchDeleteRequested {
            name: "feat/graph".to_owned(),
        },
    ));

    let confirmation = app
        .app
        .confirming
        .as_ref()
        .expect("deleting a branch confirms");
    assert!(
        confirmation.title.contains("feat/graph"),
        "names the branch"
    );
    assert_eq!(confirmation.confirm_label, "Delete");

    match confirmation.action.as_ref() {
        Message::Repo(0, RepoMessage::BranchDeleteConfirmed { name, force }) => {
            assert_eq!(name, "feat/graph");
            // The safe form runs first; Git's own refusal is what offers the
            // choice to force.
            assert!(!force, "the confirmation must never pre-select --force");
        }
        other => panic!("expected a guarded delete, got {other:?}"),
    }
}

#[test]
fn a_repository_mid_operation_does_not_switch_branches() {
    // A rebase owns HEAD until it is finished or aborted, and the rule the
    // view reads to disable a control is the same one `update` reads before
    // acting on one.
    let mut app = app_with(1);
    assert!(app.app.repos[0].can_switch_branches());

    for state in [
        RepoState::Rebasing,
        RepoState::Merging,
        RepoState::CherryPicking,
    ] {
        app.app.repos[0].state = state;
        assert!(
            !app.app.repos[0].can_switch_branches(),
            "{state:?} owns HEAD"
        );
    }
}

#[test]
fn dropping_a_stash_asks_first_and_names_what_is_lost() {
    let mut app = app_with(1);
    app.app.repos[0].stashes = vec![stash_entry(0, "half-finished lane colours")];

    let _ = app.update(Message::Repo(0, RepoMessage::StashDropRequested(0)));

    let confirmation = app.app.confirming.as_ref().expect("dropping confirms");
    assert!(
        confirmation.body.contains("half-finished lane colours"),
        "it names the stash rather than asking generically: {}",
        confirmation.body
    );
    assert!(confirmation.body.contains("cannot be undone"));
    assert_eq!(confirmation.confirm_label, "Drop");
}

#[test]
fn dropping_the_open_stash_closes_the_pane_first() {
    // Dropping shifts every later entry down by one, so `Stash(at)` would then
    // be showing a *different* stash's diff under the same heading.
    let mut app = app_with(1);
    app.app.repos[0].stashes = vec![stash_entry(0, "first"), stash_entry(1, "second")];
    app.app.repos[0].selection = Some(Selection::Stash(0));

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::StashDropConfirmed(stash_entry(0, "").id),
    ));

    assert_eq!(app.app.repos[0].selection, None);
    assert!(matches!(app.app.repos[0].detail, DetailPane::Empty));
}

#[test]
fn dropping_a_stash_that_is_not_open_leaves_the_selection_alone() {
    let mut app = app_with(1);
    app.app.repos[0].stashes = vec![stash_entry(0, "first"), stash_entry(1, "second")];
    app.app.repos[0].selection = Some(Selection::WorkingDirectory);

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::StashDropConfirmed(stash_entry(1, "").id),
    ));

    assert_eq!(
        app.app.repos[0].selection,
        Some(Selection::WorkingDirectory)
    );
}

#[test]
fn deleting_a_tag_says_the_remote_keeps_it_until_that_is_pushed() {
    let mut app = app_with(1);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::TagDeleteRequested("v0.1.0".to_owned()),
    ));

    let confirmation = app.app.confirming.as_ref().expect("deleting confirms");
    assert!(
        confirmation.body.contains("keeps it until"),
        "{}",
        confirmation.body
    );
}
