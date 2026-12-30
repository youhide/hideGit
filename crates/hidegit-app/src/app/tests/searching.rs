use super::*;

fn app_searching() -> Hidegit {
    let mut app = app_with(5);
    let _ = app.update(Message::Repo(0, RepoMessage::SearchRequested));
    app
}

fn search_of(app: &Hidegit) -> &crate::state::Search {
    app.app.active_repo().unwrap().search.as_ref().unwrap()
}

#[test]
fn a_search_stops_when_it_is_overtaken_and_nothing_is_said_of_that() {
    let mut app = app_searching();
    let type_in = |app: &mut Hidegit, text: &str| {
        let _ = app.update(Message::Repo(0, RepoMessage::SearchChanged(text.into())));
    };
    let begin = |app: &mut Hidegit, text: &str| {
        let waited = RepoMessage::SearchDebounceElapsed(text.into());
        let _ = app.update(Message::Repo(0, waited));
        search_of(app).under_way.0.clone()
    };
    type_in(&mut app, "ab");
    let first = begin(&mut app, "ab");
    assert!(!first.is_cancelled());
    type_in(&mut app, "abc");
    assert!(first.is_cancelled());

    // The same word again, when the answer of the one that was stopped arrives.
    type_in(&mut app, "ab");
    let second = begin(&mut app, "ab");
    let stopped = GitError::Cancelled { stale_lock: None };
    let answer = RepoMessage::SearchFinished {
        query: "ab".into(),
        results: Box::new(Err(stopped.into())),
    };
    let _ = app.update(Message::Repo(0, answer));
    assert!(app.app.toasts.is_empty() && search_of(&app).running);
    assert!(!second.is_cancelled());

    let _ = app.update(Message::Repo(0, RepoMessage::SearchDismissed));
    assert!(second.is_cancelled(), "nobody waits for it");
}

#[test]
fn a_stale_search_result_never_overwrites_a_newer_one() {
    // Typing is faster than a walk of a large history, so a search for
    // "par" can land after the user has already typed "parser". Without the
    // query travelling with the result, the older answer wins.
    let mut app = app_searching();
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::SearchChanged("parser".into()),
    ));
    // The debounce is what puts the search in flight now; typing alone only
    // starts a timer.
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::SearchDebounceElapsed("parser".into()),
    ));

    let stale = hidegit_core::ops::SearchResults {
        hits: vec![hidegit_core::ops::SearchHit {
            commit: commits(1).remove(0),
            field: hidegit_core::ops::SearchField::Summary,
        }],
        truncated: false,
    };
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::SearchFinished {
            query: "par".into(),
            results: Box::new(Ok(stale)),
        },
    ));

    assert!(
        search_of(&app).results.hits.is_empty(),
        "a result for a query nobody is asking any more is dropped"
    );
    assert!(
        search_of(&app).running,
        "the newer search is still in flight"
    );
}

// ---- blame ---------------------------------------------------------
//
// Every blame message was unreachable from the test suite: the feature was
// covered in `hidegit-core`, where the attribution happens, and not at all
// in the layer that decides when to ask and what to do with the answer.

#[test]
fn a_loaded_blame_keeps_the_revision_it_was_taken_at() {
    // Blame answers a different question at every revision, so the view has
    // to carry which one it used — a pane that showed an answer without
    // saying what it answered would be worse than showing nothing.
    let mut app = app_with(2);
    let load = blame_load("src/main.rs");
    let at = load.at;

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::BlameLoaded(Box::new(Ok(load))),
    ));

    let blame = app
        .app
        .active_repo()
        .unwrap()
        .blame
        .as_ref()
        .expect("a loaded blame opens the pane");
    assert_eq!(blame.path, PathBuf::from("src/main.rs"));
    assert_eq!(blame.at, at);
    assert_eq!(blame.lines.len(), 2);
    // Keyed by id, so the gutter can look a line's commit up rather than
    // scanning the list per line.
    assert_eq!(blame.commits.len(), 2);
}

#[test]
fn a_blame_that_failed_leaves_no_pane_and_says_so() {
    let mut app = app_with(2);

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::BlameLoaded(Box::new(Err(UiError::new(
            "no such path in that revision",
            "",
        )))),
    ));

    assert!(
        app.app.active_repo().unwrap().blame.is_none(),
        "a failure must not leave an empty pane over the diff"
    );
    assert_eq!(app.app.toasts.len(), 1, "and it has to be reported");
}

#[test]
fn dismissing_blame_closes_it() {
    let mut app = app_with(2);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::BlameLoaded(Box::new(Ok(blame_load("src/main.rs")))),
    ));
    assert!(app.app.active_repo().unwrap().blame.is_some());

    let _ = app.update(Message::Repo(0, RepoMessage::BlameDismissed));

    assert!(app.app.active_repo().unwrap().blame.is_none());
}

#[test]
fn what_was_found_before_is_no_answer_to_what_is_typed_now() {
    let mut app = app_searching();
    let found = |query: &str| {
        let hit = hidegit_core::ops::SearchHit {
            commit: commits(1).remove(0),
            field: hidegit_core::ops::SearchField::Summary,
        };
        let results = hidegit_core::ops::SearchResults {
            hits: vec![hit],
            truncated: false,
        };
        let query = query.to_owned();
        let results = Box::new(Ok(results));
        Message::Repo(0, RepoMessage::SearchFinished { query, results })
    };
    let enter = || Message::Repo(0, RepoMessage::SearchStepped(0));

    // From the first letter, before anything has been looked at.
    let _ = app.update(Message::Repo(0, RepoMessage::SearchChanged("p".into())));
    assert!(search_of(&app).running);
    let _ = app.update(found("p"));
    assert!(!search_of(&app).running);

    let _ = app.update(Message::Repo(0, RepoMessage::SearchChanged("pa".into())));
    assert!(search_of(&app).running);
    assert_eq!(search_of(&app).results.hits.len(), 1, "it does not blink");
    assert!(app.update(enter()).into_stream().is_none());

    let _ = app.update(found("pa"));
    assert!(app.update(enter()).into_stream().is_some());
}

#[test]
fn a_timer_the_user_typed_past_searches_for_nothing() {
    // Every keystroke leaves a timer behind. All but the last describe a
    // query nobody is asking for any more, and this is the arm that makes
    // the difference between one walk and one per letter.
    let mut app = app_searching();
    let _ = app.update(Message::Repo(0, RepoMessage::SearchChanged("p".into())));
    let _ = app.update(Message::Repo(0, RepoMessage::SearchChanged("par".into())));

    let walk = app.update(Message::Repo(
        0,
        RepoMessage::SearchDebounceElapsed("p".into()),
    ));
    assert!(
        walk.into_stream().is_none(),
        "a timer for an abandoned query started a walk"
    );

    // The one that still describes the box does run.
    let walk = app.update(Message::Repo(
        0,
        RepoMessage::SearchDebounceElapsed("par".into()),
    ));
    assert!(
        walk.into_stream().is_some(),
        "the query actually in the box has to be searched for"
    );
}

#[test]
fn clearing_the_box_clears_the_results() {
    // Otherwise the last search's hits sit under an empty query, which
    // reads as "these match nothing".
    let mut app = app_searching();
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::SearchFinished {
            query: String::new(),
            results: Box::new(Ok(hidegit_core::ops::SearchResults {
                hits: vec![hidegit_core::ops::SearchHit {
                    commit: commits(1).remove(0),
                    field: hidegit_core::ops::SearchField::Summary,
                }],
                truncated: false,
            })),
        },
    ));
    assert_eq!(search_of(&app).results.hits.len(), 1);

    let _ = app.update(Message::Repo(0, RepoMessage::SearchChanged("   ".into())));

    assert!(search_of(&app).results.hits.is_empty());
    assert!(!search_of(&app).running, "and nothing is left running");
}

#[test]
fn accepting_a_hit_closes_the_search_and_scrolls_to_the_commit() {
    // A search that found a commit and left you looking somewhere else has
    // not finished the job. The selection itself travels as a follow-up
    // message, which this harness does not run — what is asserted here is
    // what `update` does synchronously.
    // A history long enough that scrolling means something: with everything
    // on screen at once, clamping correctly pins the scroll at zero and the
    // assertion would be vacuous.
    let mut app = app_with(500);
    let _ = app.update(Message::Repo(0, RepoMessage::ViewportChanged(20)));
    let _ = app.update(Message::Repo(0, RepoMessage::SearchRequested));
    let wanted = app.app.active_repo().unwrap().graph.commits[200].id;

    let _ = app.update(Message::Repo(0, RepoMessage::SearchAccepted(wanted)));

    let repo = app.app.active_repo().unwrap();
    assert!(repo.search.is_none(), "the panel closes");
    assert_eq!(
        repo.graph.scroll, 200.0,
        "and the graph moves to the commit rather than leaving it off screen"
    );
}

#[test]
fn stepping_is_clamped_to_the_hits_that_exist() {
    let mut app = app_searching();
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::SearchFinished {
            query: String::new(),
            results: Box::new(Ok(hidegit_core::ops::SearchResults {
                hits: commits(2)
                    .into_iter()
                    .map(|commit| hidegit_core::ops::SearchHit {
                        commit,
                        field: hidegit_core::ops::SearchField::Summary,
                    })
                    .collect(),
                truncated: false,
            })),
        },
    ));

    let _ = app.update(Message::Repo(0, RepoMessage::SearchStepped(-1)));
    assert_eq!(search_of(&app).selected, 0);

    for _ in 0..5 {
        let _ = app.update(Message::Repo(0, RepoMessage::SearchStepped(1)));
    }
    assert_eq!(search_of(&app).selected, 1, "clamped to the last hit");
}
