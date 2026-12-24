use super::*;
use crate::fixtures::{app_with, commits};
use hidegit_core::model::Commit;

fn entry(index: usize, of: &Commit, is_lost: bool) -> ReflogEntry {
    ReflogEntry {
        index,
        old_id: of.id,
        new_id: of.id,
        who: of.author.clone(),
        message: format!("commit: {}", of.summary),
        summary: Some(of.summary.clone()),
        is_lost,
    }
}

/// Three commits on the branch and, in the log, two of nine that are on none.
fn log() -> Vec<ReflogEntry> {
    let all = commits(9);
    let mut log = vec![
        entry(0, &all[0], false),
        entry(1, &all[7], true),
        entry(2, &all[8], true),
        entry(3, &all[7], true),
        entry(4, &all[1], false),
    ];
    // Git cleaned this one away.
    log[2].summary = None;
    log[2].is_lost = false;
    log
}

fn send(app: &mut Hidegit, message: impl Into<RepoMessage>) {
    let _ = app.update(Message::Repo(0, message.into()));
}

fn opened() -> Hidegit {
    let mut app = app_with(3);
    send(&mut app, ReflogMessage::Requested);
    send(&mut app, ReflogMessage::Loaded(Box::new(Ok(log()))));
    app
}

fn reflog(app: &Hidegit) -> &Reflog {
    app.app.repos[0].reflog.as_ref().expect("it is open")
}

#[test]
fn it_opens_on_the_newest_entry() {
    let app = opened();
    assert_eq!(reflog(&app).chosen, Some(0));
    assert_eq!(reflog(&app).lost(), 1, "the same commit is in it twice");
}

#[test]
fn the_arrows_pass_over_what_is_gone() {
    let mut app = opened();
    send(&mut app, ReflogMessage::Chosen(1));
    assert_eq!(reflog(&app).beside(1), Some(3));
    assert_eq!(reflog(&app).beside(-9), Some(0));
    assert_eq!(reflog(&app).beside(9), Some(4));
    send(&mut app, ReflogMessage::Chosen(2));
    assert_eq!(reflog(&app).chosen, Some(1), "there is nothing to show");
}

#[test]
fn only_the_lost_ones_are_left_and_one_of_them_is_open() {
    let mut app = opened();
    send(&mut app, ReflogMessage::LostOnly(true));
    let shown = reflog(&app).shown();
    let shown: Vec<_> = shown.iter().map(|entry| entry.index).collect();
    assert_eq!(shown, [1, 3]);
    assert_eq!(reflog(&app).chosen, Some(1));
}

#[test]
fn a_new_entry_does_not_move_what_is_open() {
    let mut app = opened();
    send(&mut app, ReflogMessage::Chosen(4));
    let mut log = log();
    for entry in &mut log {
        entry.index += 1;
    }
    log.insert(0, entry(0, &commits(9)[2], false));
    send(&mut app, ReflogMessage::Loaded(Box::new(Ok(log))));
    assert_eq!(reflog(&app).chosen, Some(5));
}

#[test]
fn closing_it_leaves_no_lost_commit_on_screen() {
    let mut app = opened();
    let lost = commits(9)[7].id;
    send(&mut app, RepoMessage::Selected(Selection::Commit(lost)));
    assert!(app.app.repos[0].reflog.is_some(), "it is one of its own");
    let back = app.update(Message::Repo(0, ReflogMessage::Dismissed.into()));
    assert!(back.does_something());
    assert!(app.app.repos[0].reflog.is_none());
}

#[test]
fn a_commit_from_elsewhere_closes_it() {
    let mut app = opened();
    let other = app.app.repos[0].graph.commits[2].id;
    send(&mut app, RepoMessage::Selected(Selection::Commit(other)));
    assert!(app.app.repos[0].reflog.is_none());
}

#[test]
fn it_could_not_be_read() {
    let mut app = app_with(3);
    send(&mut app, ReflogMessage::Requested);
    let error = UiError::new("reading a reflog", "it is cut short");
    send(&mut app, ReflogMessage::Loaded(Box::new(Err(error))));
    assert!(app.app.repos[0].reflog.is_none());
    assert_eq!(app.app.toasts.len(), 1);

    let mut app = opened();
    let error = UiError::new("reading a reflog", "it is cut short");
    send(&mut app, ReflogMessage::Loaded(Box::new(Err(error))));
    assert_eq!(reflog(&app).shown().len(), 5, "what was read stays");
}

#[test]
fn there_is_none() {
    let mut app = app_with(3);
    send(&mut app, ReflogMessage::Requested);
    send(&mut app, ReflogMessage::Loaded(Box::new(Ok(Vec::new()))));
    assert!(app.app.repos[0].reflog.is_none());
    assert_eq!(app.app.toasts.len(), 1);
}
