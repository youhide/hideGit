use hidegit_forge::update::Package;

use super::*;
use crate::state::Toast;
use crate::working::{Kind, Work};

fn update(tag: &str) -> Update {
    Update {
        tag: tag.to_owned(),
        url: format!("https://example.invalid/{tag}"),
        package: Some(Package {
            name: "file".to_owned(),
            url: "https://example.invalid/file".to_owned(),
            size: 2 * 1024 * 1024,
            sha256: String::new(),
        }),
    }
}

fn looked(asked: bool, found: Result<Option<Update>, String>) -> Message {
    let installed = Some(Installed::Program("/home/me/hidegit".into()));
    UpdateMessage::Looked {
        asked,
        installed,
        found,
    }
    .into()
}

fn hears(app: &mut Hidegit, message: impl Into<Message>) -> bool {
    app.update(message.into()).into_stream().is_some()
}

fn toast(app: &Hidegit) -> &Toast {
    let [toast] = app.app.toasts.as_slice() else {
        panic!("one at a time: {:?}", app.app.toasts);
    };
    toast
}

/// One that found `v9.0.0`.
fn found() -> Hidegit {
    let mut app = Hidegit::default();
    hears(&mut app, looked(false, Ok(Some(update("v9.0.0")))));
    app
}

#[test]
fn a_newer_hidegit_is_offered_until_it_is_dismissed() {
    let mut app = found();
    assert!(toast(&app).summary.contains("9.0.0"));
    assert_eq!(toast(&app).offers.last(), Some(&Offer::Install));
    let id = toast(&app).id;
    hears(&mut app, looked(false, Ok(Some(update("v9.0.0")))));
    assert_eq!(toast(&app).id, id, "the same one, left as it was");

    hears(&mut app, Message::ToastDismissed(id));
    assert_eq!(app.app.announced_update.as_deref(), Some("v9.0.0"));
    hears(&mut app, looked(false, Ok(Some(update("v9.0.0")))));
    assert!(app.app.toasts.is_empty(), "once was enough");

    hears(&mut app, looked(false, Ok(Some(update("v9.1.0")))));
    assert!(toast(&app).summary.contains("9.1.0"));
}

#[test]
fn who_asks_is_always_answered_and_nobody_else_hears_of_nothing() {
    for (found, says) in [
        (Ok(None), CURRENT),
        (Err("no network".to_owned()), "GitHub did not say"),
    ] {
        let mut app = Hidegit::default();
        hears(&mut app, looked(false, found.clone()));
        assert!(app.app.toasts.is_empty());
        hears(&mut app, looked(true, found));
        assert!(toast(&app).advice.contains(says), "{:?}", toast(&app));
    }
    let mut app = found();
    let id = toast(&app).id;
    hears(&mut app, Message::ToastDismissed(id));
    hears(&mut app, looked(true, Ok(Some(update("v9.0.0")))));
    assert!(toast(&app).summary.contains("9.0.0"), "asked for again");
}

#[test]
fn a_copy_that_cannot_be_replaced_is_only_told_where_the_new_one_is() {
    let bare = Update {
        package: None,
        ..update("v9.0.0")
    };
    let mine = Some(Installed::Program("/home/me/hidegit".into()));
    for (installed, found) in [(None, update("v9.0.0")), (mine, bare)] {
        let mut app = Hidegit::default();
        let message = UpdateMessage::Looked {
            asked: false,
            installed,
            found: Ok(Some(found)),
        };
        hears(&mut app, message);
        let page = "https://example.invalid/v9.0.0".to_owned();
        assert_eq!(toast(&app).offers, [Offer::Page(page)]);
        assert!(!hears(&mut app, UpdateMessage::InstallRequested));
    }
}

#[test]
fn a_download_says_how_far_it_is_and_can_be_cancelled() {
    let mut app = found();
    assert!(hears(&mut app, UpdateMessage::InstallRequested));
    assert_eq!(toast(&app).offers, [Offer::Cancel]);
    assert!(!hears(&mut app, UpdateMessage::InstallRequested), "once");
    let bytes = 1024 * 1024;
    hears(&mut app, UpdateMessage::Progress { attempt: 1, bytes });
    assert_eq!(toast(&app).advice, "1.0 MiB of 2.0 MiB");

    let Stage::Downloading(cancel) = app.app.updates.stage.clone() else {
        panic!("it is under way");
    };
    hears(&mut app, UpdateMessage::CancelRequested);
    assert!(cancel.is_cancelled());
    assert_eq!(toast(&app).offers.last(), Some(&Offer::Install));

    // The end of the one that was cancelled is not that of the next.
    assert!(hears(&mut app, UpdateMessage::InstallRequested));
    let outcome = Err("cancelled".to_owned());
    hears(
        &mut app,
        UpdateMessage::Prepared {
            attempt: 1,
            outcome,
        },
    );
    assert_eq!(toast(&app).offers, [Offer::Cancel]);

    let outcome = Err("no space left".to_owned());
    hears(
        &mut app,
        UpdateMessage::Prepared {
            attempt: 2,
            outcome,
        },
    );
    assert_eq!(toast(&app).details, "no space left");
    assert_eq!(toast(&app).offers.last(), Some(&Offer::Retry));
    assert!(!toast(&app).is_note);
    assert!(hears(&mut app, UpdateMessage::InstallRequested), "again");
}

#[test]
fn closing_the_notice_of_a_failure_is_not_a_wish_to_hear_no_more() {
    let mut app = found();
    hears(&mut app, UpdateMessage::InstallRequested);
    let outcome = Err("no network".to_owned());
    hears(
        &mut app,
        UpdateMessage::Prepared {
            attempt: 1,
            outcome,
        },
    );
    let id = toast(&app).id;
    hears(&mut app, Message::ToastDismissed(id));
    assert_eq!(app.app.announced_update, None);
    hears(&mut app, looked(false, Ok(Some(update("v9.0.0")))));
    assert_eq!(toast(&app).offers.last(), Some(&Offer::Install));
}

#[test]
fn a_restart_opens_what_was_open_with_the_one_on_screen_last() {
    use crate::task::{Item, UiRequest};
    use futures::StreamExt as _;
    let mut app = crate::fixtures::app_with_tabs(3);
    let paths: Vec<_> = app.app.repos.iter().map(|repo| repo.path.clone()).collect();
    app.app.active = Some(0);
    let applied = UpdateMessage::Applied(Ok(install::Prepared::of_nothing()));
    let mut asked = app.update(applied.into()).into_stream().unwrap();
    let asked = futures::executor::block_on(asked.next());
    let Some(Item::Request(UiRequest::Leave { repositories, .. })) = asked else {
        panic!("it leaves");
    };
    let [first, second, third] = &paths[..] else {
        panic!("three of them");
    };
    assert_eq!(repositories, [second.clone(), third.clone(), first.clone()]);
}

#[test]
fn one_that_waits_is_not_put_in_place_while_git_is_at_work() {
    let mut app = crate::fixtures::app_with(3);
    app.app.toasts.clear();
    hears(&mut app, looked(false, Ok(Some(update("v9.0.0")))));
    hears(&mut app, UpdateMessage::InstallRequested);
    let prepared = install::Prepared::of_nothing();
    hears(
        &mut app,
        UpdateMessage::Prepared {
            attempt: 1,
            outcome: Ok(prepared.clone()),
        },
    );
    assert_eq!(toast(&app).offers, [Offer::Restart]);

    app.app.repos[0].work = Some(Work::noticed(Kind::Write, "Rebasing"));
    assert!(!hears(&mut app, UpdateMessage::RestartRequested));
    app.on_the_way_out();
    assert!(matches!(app.app.updates.stage, Stage::Ready(_)));

    app.app.repos[0].work = None;
    assert!(hears(&mut app, UpdateMessage::RestartRequested));
    assert!(!hears(&mut app, UpdateMessage::RestartRequested), "once");
    assert!(hears(&mut app, UpdateMessage::Applied(Ok(prepared))));
}

#[test]
fn hidegit_looks_for_a_newer_one_only_when_it_may() {
    use crate::running::Running;
    let mut app = Hidegit::default();
    app.app.check_for_updates = true;
    assert_eq!(app.running(), [Running::Updates]);
    app.app.check_for_updates = false;
    assert_eq!(app.running(), []);
}
