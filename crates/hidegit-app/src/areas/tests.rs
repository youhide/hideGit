//! Which file is where, and how the history of one area arrives.

use hidegit_core::model::{ChangeStatus, WorktreeStatus};

use futures::StreamExt as _;

use super::*;
use crate::fixtures::{app_with, change, commits, conflicted};
use crate::state::Selection;
use crate::task::Item;

fn areas(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

/// With changes in `api`, in `app` and beside them.
fn status() -> WorktreeStatus {
    let modified = |path| change(path, ChangeStatus::Modified);
    WorktreeStatus {
        staged: vec![modified("api/a.rs")],
        unstaged: vec![modified("README.md"), modified("app/b.rs")],
        untracked: vec!["api/new.rs".into()],
        ..WorktreeStatus::default()
    }
}

fn app() -> Hidegit {
    let mut app = app_with(1);
    let repo = &mut app.app.repos[0];
    *repo.areas = areas(&["api", "app", "docs"]);
    *repo.status = status();
    app
}

fn say(app: &mut Hidegit, message: RepoMessage) {
    let _ = app.update(Message::Repo(0, message));
}

#[test]
fn a_file_is_in_the_innermost() {
    let areas = areas(&["web", "web/lib", "webhooks"]);
    let of = |path: &str| area_of(&areas, Path::new(path)).map(shown);
    assert_eq!(of("web/index.ts").as_deref(), Some("web"));
    assert_eq!(of("web/lib/a.ts").as_deref(), Some("web/lib"));
    assert_eq!(of("webhooks/a.ts").as_deref(), Some("webhooks"));
    assert_eq!((of("README.md"), of("website/a.ts")), (None, None));
}

#[test]
fn files_are_below_the_area_they_are_in_and_the_others_come_last() {
    let (files, lines) = by_area(ChangedFile::all(&status()), &areas(&["api", "app"]));
    let paths: Vec<_> = files.iter().map(|file| shown(&file.path)).collect();
    assert_eq!(paths, ["api/a.rs", "api/new.rs", "app/b.rs", "README.md"]);
    let area = |name: &str| Line::Area(Some(name.into()));
    let wanted = [
        area("api"),
        Line::File(0),
        Line::File(1),
        area("app"),
        Line::File(2),
        Line::Area(None),
        Line::File(3),
    ];
    assert_eq!(lines, wanted);

    let (files, lines) = by_area(ChangedFile::all(&status()), &[]);
    assert_eq!(files, ChangedFile::all(&status()), "as it was");
    assert!(lines.iter().all(|line| matches!(line, Line::File(_))));
}

#[test]
fn a_conflict_brings_its_area_to_the_top() {
    let mut status = status();
    status.conflicted = conflicted().conflicted;
    status.conflicted[0].path = "app/c.rs".into();
    let (files, _) = by_area(ChangedFile::all(&status), &areas(&["api", "app"]));
    assert!(files[0].is_conflicted());
}

#[test]
fn what_is_committed_says_which_areas_it_touches() {
    let mut app = app();
    let touched = |app: &Hidegit| {
        let touched = app.app.repos[0].touched();
        touched.into_iter().map(shown).collect::<Vec<_>>()
    };
    assert_eq!(touched(&app), ["api"], "only what is staged");
    app.app.repos[0].status.staged.clear();
    assert_eq!(touched(&app), ["api", "app"], "and all of it otherwise");
    app.app.repos[0].areas.clear();
    assert!(touched(&app).is_empty());
}

#[test]
fn the_changes_are_narrowed_until_nothing_in_the_area_is_changed() {
    let mut app = app();
    say(&mut app, RepoMessage::ChangesNarrowed(Some("app".into())));
    assert_eq!(app.app.repos[0].narrowed(), Some(Path::new("app")));
    app.app.repos[0].status.unstaged.clear();
    assert_eq!(app.app.repos[0].narrowed(), None);
}

fn stretch(
    range: std::ops::Range<usize>,
    read: usize,
    total: usize,
) -> Box<Result<Stretch, UiError>> {
    let commits = commits(total)[range].to_vec();
    Box::new(Ok(Stretch {
        commits,
        read,
        total,
    }))
}

fn id(app: &Hidegit) -> u64 {
    app.app.repos[0].below.as_ref().unwrap().id
}

#[test]
fn stretches_add_up_and_a_late_one_of_another_area_is_dropped() {
    let mut app = app_with(200);
    *app.app.repos[0].areas = areas(&["api", "app"]);
    say(&mut app, RepoMessage::ViewportChanged(20));
    say(&mut app, RepoMessage::HistoryNarrowed(Some("api".into())));
    let old = id(&app);
    say(&mut app, RepoMessage::HistoryNarrowed(Some("app".into())));
    say(
        &mut app,
        RepoMessage::AreaRead(old, stretch(0..50, 100, 200)),
    );
    assert!(app.app.repos[0].listed().is_empty(), "that was the other");

    let now = id(&app);
    say(
        &mut app,
        RepoMessage::AreaRead(now, stretch(0..50, 100, 200)),
    );
    let view = app.app.repos[0].listed();
    assert_eq!((view.commits.len(), view.loading_more), (50, true));
    say(&mut app, RepoMessage::GraphScrolled(10.));
    say(
        &mut app,
        RepoMessage::AreaRead(now, stretch(100..120, 200, 200)),
    );
    let repo = &app.app.repos[0];
    let view = repo.listed();
    assert_eq!((view.commits.len(), view.loading_more), (70, false));
    assert_eq!(
        (view.scroll, repo.graph.scroll),
        (10., 0.),
        "each has its place"
    );

    say(&mut app, RepoMessage::HistoryNarrowed(None));
    assert_eq!(app.app.repos[0].listed().commits.len(), 200);
}

#[test]
fn the_arrows_stay_in_the_area_and_a_commit_from_elsewhere_leaves_it() {
    let mut app = app_with(100);
    *app.app.repos[0].areas = areas(&["api", "app"]);
    say(&mut app, RepoMessage::HistoryNarrowed(Some("api".into())));
    let read = id(&app);
    say(
        &mut app,
        RepoMessage::AreaRead(read, stretch(40..60, 100, 100)),
    );
    let all = commits(100);
    say(
        &mut app,
        RepoMessage::Selected(Selection::Commit(all[41].id)),
    );
    let repo = &app.app.repos[0];
    assert_eq!((repo.listed().selected, repo.graph.selected), (1, 41));

    // From a branch, a search or the blame of a file.
    say(
        &mut app,
        RepoMessage::Selected(Selection::Commit(all[3].id)),
    );
    assert!(app.app.repos[0].below.is_none(), "or nobody would see it");
}

#[test]
fn it_is_read_again_in_place_and_left_when_the_area_is_gone() {
    let mut app = app_with(100);
    *app.app.repos[0].areas = areas(&["api", "app"]);
    say(&mut app, RepoMessage::HistoryNarrowed(Some("api".into())));
    let read = id(&app);
    say(
        &mut app,
        RepoMessage::AreaRead(read, stretch(10..60, 100, 100)),
    );
    let _ = app.read_area_again(0);
    assert_eq!(
        app.app.repos[0].listed().commits.len(),
        50,
        "until the new arrives"
    );
    let read = id(&app);
    say(
        &mut app,
        RepoMessage::AreaRead(read, stretch(0..60, 100, 100)),
    );
    assert_eq!(app.app.repos[0].listed().commits.len(), 60);

    *app.app.repos[0].areas = areas(&["app", "docs"]);
    let _ = app.read_area_again(0);
    assert!(app.app.repos[0].below.is_none());
}

#[test]
fn what_is_selected_is_in_the_narrowed_list() {
    let all = commits(100);
    let narrowed = |selected: usize| {
        let mut app = app_with(100);
        *app.app.repos[0].areas = areas(&["api", "app"]);
        let select = Selection::Commit(all[selected].id);
        say(&mut app, RepoMessage::Selected(select));
        say(&mut app, RepoMessage::HistoryNarrowed(Some("api".into())));
        let read = id(&app);
        (app, read)
    };

    let (mut app, read) = narrowed(0);
    let arrived = RepoMessage::AreaRead(read, stretch(40..60, 100, 100));
    let task = app.update(Message::Repo(0, arrived));
    let messages = task.into_stream().expect("the first of them is selected");
    let messages: Vec<_> = futures::executor::block_on(messages.collect());
    for message in messages {
        if let Item::Message(message) = message {
            let _ = app.update(message);
        }
    }
    let first = Selection::Commit(all[40].id);
    assert_eq!(app.app.repos[0].selection, Some(first));

    let (mut app, read) = narrowed(45);
    say(
        &mut app,
        RepoMessage::AreaRead(read, stretch(40..60, 100, 100)),
    );
    let repo = &app.app.repos[0];
    assert_eq!(
        repo.selection,
        Some(Selection::Commit(all[45].id)),
        "it stays"
    );
    assert_eq!(repo.listed().selected, 5);

    let (mut app, read) = narrowed(0);
    say(
        &mut app,
        RepoMessage::AreaRead(read, stretch(0..0, 100, 100)),
    );
    let repo = &app.app.repos[0];
    assert!(repo.selection.is_none() && matches!(repo.detail, DetailPane::Empty));
}

#[test]
fn the_files_of_a_commit_begin_with_the_area_that_is_looked_at() {
    let mut app = app_with(10);
    *app.app.repos[0].areas = areas(&["api", "app"]);
    let commit = commits(1).remove(0);
    let changed = |path| change(path, ChangeStatus::Modified);
    let detail = CommitDetail {
        commit,
        changes: ["README.md", "api/a.rs", "app/b.rs", "app/c.rs"]
            .map(changed)
            .to_vec(),
        stats: Default::default(),
    };
    let repo = &app.app.repos[0];
    let files = |range: std::ops::Range<usize>| range.map(Line::File).collect::<Vec<_>>();
    assert_eq!(
        repo.sorted((0..4).collect(), &detail),
        files(0..4),
        "as they were"
    );
    assert_eq!(repo.first_file_of(&detail), 0);

    say(&mut app, RepoMessage::HistoryNarrowed(Some("app".into())));
    let repo = &app.app.repos[0];
    let area = |name: &str| Line::Area(Some(name.into()));
    let wanted = [
        vec![area("app")],
        files(2..4),
        vec![area("api")],
        files(1..2),
        vec![Line::Area(None)],
        files(0..1),
    ];
    assert_eq!(repo.sorted((0..4).collect(), &detail), wanted.concat());
    assert_eq!(
        repo.first_file_of(&detail),
        2,
        "the first of the area opens"
    );
}
