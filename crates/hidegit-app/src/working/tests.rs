use hidegit_core::GitError;
use hidegit_core::ops::ResetMode;
use hidegit_core::watch::Change;

use super::*;
use crate::fixtures::app_with;

fn go(app: &mut Hidegit, message: RepoMessage) {
    let _ = app.update(Message::Repo(0, message));
}

fn main() -> RepoMessage {
    RepoMessage::CheckoutRequested(CheckoutTarget::Branch("main".to_owned()))
}

fn serial(app: &Hidegit) -> u64 {
    app.app.repos[0]
        .work
        .as_ref()
        .expect("nothing is under way")
        .serial
}

fn notice(app: &mut Hidegit) {
    let serial = serial(app);
    go(app, RepoMessage::WorkNoticed(serial));
}

fn said(app: &Hidegit) -> Option<&str> {
    app.app.repos[0].working().map(|work| work.what.as_str())
}

fn failed() -> UiError {
    GitError::NotUndoable.into()
}

/// The repository has been read, or could not be: either is an answer.
fn read(app: &mut Hidegit) {
    go(app, RepoMessage::Refreshed(Box::new(Err(failed()))));
}

#[test]
fn what_is_quick_is_not_said() {
    let mut app = app_with(3);
    go(&mut app, main());
    assert!(
        app.app.repos[0].is_writing(),
        "and still nothing else begins"
    );
    assert_eq!(said(&app), None);
}

#[test]
fn going_to_a_branch_is_one_thing_from_the_press_to_the_screen() {
    let mut app = app_with(3);
    go(&mut app, main());
    notice(&mut app);
    assert_eq!(said(&app), Some("Switching to main"));

    // Nothing is in the way, so it goes on, and what follows is not something new.
    let first = serial(&app);
    go(&mut app, RepoMessage::Allowed(Box::new(main())));
    assert_eq!(serial(&app), first);
    assert_eq!(said(&app), Some("Switching to main"));

    go(&mut app, RepoMessage::WriteFinished(Box::new(Ok(()))));
    assert_eq!(
        said(&app),
        Some("Switching to main"),
        "the old branch is on screen"
    );
    assert!(!app.app.repos[0].is_writing(), "Git itself is done");
    go(&mut app, RepoMessage::RepositoryChanged(Change::Repository));
    read(&mut app);
    assert_eq!(said(&app), None);
}

#[test]
fn what_was_read_from_before_it_ended_does_not_end_it() {
    let mut app = app_with(3);
    go(&mut app, main());
    notice(&mut app);
    // Git writes, the watcher sees it, and the repository is read in the middle.
    go(&mut app, RepoMessage::RepositoryChanged(Change::Repository));
    go(&mut app, RepoMessage::WriteFinished(Box::new(Ok(()))));
    read(&mut app);
    assert!(said(&app).is_some(), "that was from before");
    read(&mut app);
    assert_eq!(said(&app), None);
}

#[test]
fn a_question_stops_it_and_the_answer_begins_it_again() {
    let mut app = app_with(3);
    go(&mut app, main());
    notice(&mut app);
    let files = vec!["notes.md".into()];
    let found = RepoMessage::OverwritesFound(Box::new(Ok(files)), Box::new(main()));
    go(&mut app, found);
    assert_eq!(said(&app), None, "nothing turns behind a question");

    let asked = app.app.confirming.take().expect("nothing is asked");
    let _ = app.update(*asked.action);
    notice(&mut app);
    assert_eq!(said(&app), Some("Switching to main"));
}

#[test]
fn what_fails_is_over_at_once() {
    let mut app = app_with(3);
    go(&mut app, main());
    notice(&mut app);
    go(
        &mut app,
        RepoMessage::WriteFinished(Box::new(Err(failed()))),
    );
    assert_eq!(app.app.repos[0].work, None);
}

#[test]
fn a_refused_request_is_not_under_way() {
    let mut app = app_with(3);
    app.app.repos[0].state = hidegit_core::model::RepoState::Rebasing;
    go(&mut app, main());
    assert_eq!(app.app.repos[0].work, None);
}

#[test]
fn a_late_notice_is_not_about_what_came_after() {
    let mut app = app_with(3);
    go(&mut app, main());
    let first = serial(&app);
    go(
        &mut app,
        RepoMessage::WriteFinished(Box::new(Err(failed()))),
    );
    go(&mut app, main());
    go(&mut app, RepoMessage::WorkNoticed(first));
    assert_eq!(said(&app), None);
}

#[test]
fn looking_first_gives_way_to_what_it_was_for() {
    let mut app = app_with(3);
    let to = app.app.repos[0].graph.commits[1].id;
    let mode = ResetMode::Hard;
    go(&mut app, RepoMessage::ResetRequested { to, mode });
    assert!(!app.app.repos[0].is_writing(), "it is only looked");
    let files = Vec::new();
    go(&mut app, RepoMessage::HardResetFound { to, files });
    assert_eq!(app.app.repos[0].work, None);
    go(&mut app, RepoMessage::ResetConfirmed { to, mode });
    assert!(app.app.repos[0].is_writing());
}

/// Whatever a person can start that writes says so. The list is the one of `begins`,
/// from outside.
#[test]
fn every_kind_of_write_has_a_name() {
    let text = Catalogue::default();
    let app = app_with(3);
    let repo = &app.app.repos[0];
    let id = repo.graph.commits[0].id;
    let name = || "topic".to_owned();
    for message in [
        RepoMessage::UndoCommitRequested,
        RepoMessage::BranchDeleteConfirmed {
            name: name(),
            force: false,
        },
        RepoMessage::WorktreePruneRequested,
        RepoMessage::DiscardConfirmed(vec!["a".into()]),
        RepoMessage::DiscardAllConfirmed(vec!["a".into()]),
        RepoMessage::StashRequested(StashOp::Pop(id)),
        RepoMessage::StashDropConfirmed(id),
        RepoMessage::SequenceAbortConfirmed,
        RepoMessage::RemoteRemoveConfirmed(name()),
        RepoMessage::TagDeleteConfirmed(name()),
    ] {
        let work = begins(&message, repo, &text).unwrap_or_else(|| panic!("{message:?}"));
        assert!(!work.what.contains(['{', '.']), "{}", work.what);
    }
}
