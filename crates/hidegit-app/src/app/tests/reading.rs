use super::*;

#[test]
fn a_rewrite_that_deletes_the_open_commit_moves_the_selection() {
    // Dropping a commit in a rebase, squashing one, resetting past one —
    // all leave the detail pane rendering a commit that no longer exists
    // from the copy it already holds, which reads as "still there".
    let mut app = app_with(5);
    let doomed = app.app.active_repo().unwrap().graph.commits[2].id;
    {
        let repo = app.app.repos.get_mut(0).unwrap();
        repo.selection = Some(Selection::Commit(doomed));
    }

    // A refresh whose history no longer contains it.
    let survivors: Vec<_> = commits(5).into_iter().filter(|c| c.id != doomed).collect();
    let refreshed = Refreshed {
        head: opened(5).head,
        refs: Refs::default(),
        state: RepoState::Clean,
        status: Some(WorktreeStatus::default()),
        stashes: Vec::new(),
        remotes: Vec::new(),
        submodules: Vec::new(),
        worktrees: Vec::new(),
        areas: Vec::new(),
        total: survivors.len(),
        first_page: survivors,
    };
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Refreshed(Box::new(Ok(refreshed))),
    ));

    let repo = app.app.active_repo().unwrap();
    assert_ne!(
        repo.selection,
        Some(Selection::Commit(doomed)),
        "the pane must not go on showing a commit that was rewritten away"
    );
    assert!(matches!(repo.selection, Some(Selection::Commit(_))));
}

#[test]
fn a_commit_merely_not_paged_in_yet_keeps_its_selection() {
    // The counterpart: on a large repository the graph is paged, and a
    // commit missing from the loaded window has usually just not been
    // walked to. Clearing then would fight the user on every refresh.
    let mut app = app_with(5);
    let chosen = app.app.active_repo().unwrap().graph.commits[2].id;
    {
        let repo = app.app.repos.get_mut(0).unwrap();
        repo.selection = Some(Selection::Commit(chosen));
    }

    let refreshed = Refreshed {
        head: opened(5).head,
        refs: Refs::default(),
        state: RepoState::Clean,
        status: Some(WorktreeStatus::default()),
        stashes: Vec::new(),
        remotes: Vec::new(),
        submodules: Vec::new(),
        worktrees: Vec::new(),
        // More history exists than arrived, so the graph is still loading.
        areas: Vec::new(),
        total: 5_000,
        first_page: commits(2),
    };
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Refreshed(Box::new(Ok(refreshed))),
    ));

    assert_eq!(
        app.app.active_repo().unwrap().selection,
        Some(Selection::Commit(chosen)),
    );
}

// ---- what the arrows reach -------------------------------------------

#[test]
fn the_arrows_move_the_graph() {
    let mut app = app_staging();

    let sent =
        tests::drive::update_and_drive(&mut app, Message::Repo(0, RepoMessage::SelectionMoved(1)));

    assert!(
        matches!(
            sent.first(),
            Some(Message::Repo(
                0,
                RepoMessage::Selected(Selection::Commit(_))
            ))
        ),
        "got {sent:?}"
    );
}

// ---- the file filter -------------------------------------------------

#[test]
fn typing_a_filter_records_it_and_takes_the_keyboard() {
    // The second half matters as much as the first: without it, `j` in the
    // filter box steps a hunk behind the pane.
    let mut app = app_showing_a_commit();

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::FileFilterChanged("src/".to_owned()),
    ));

    assert_eq!(app.app.repos[0].file_filter, "src/");
    assert!(app.app.repos[0].draft.editing, "the box has the keys");
}

#[test]
fn clicking_a_file_gives_the_keyboard_back() {
    // Otherwise using the filter leaves `J` and `K` typing into nothing for
    // the rest of the session.
    let mut app = app_showing_a_commit();
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::FileFilterChanged("src".to_owned()),
    ));

    let _ = app.update(Message::Repo(0, RepoMessage::FileSelected(1)));

    assert!(!app.app.repos[0].draft.editing);
}

#[test]
fn a_filter_does_not_survive_the_commit_it_was_written_for() {
    // It would hide most of the next commit's files with nothing on screen
    // saying why.
    let mut app = app_showing_a_commit();
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::FileFilterChanged("theme".to_owned()),
    ));

    let id = app.app.repos[0].graph.commits[1].id;
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Selected(Selection::Commit(id)),
    ));

    assert!(app.app.repos[0].file_filter.is_empty());
}

#[test]
fn arrow_keys_move_the_selection_and_stop_at_the_ends() {
    let mut app = app_with(5);

    let _ = app.update(Message::Repo(0, RepoMessage::SelectionMoved(2)));
    assert_eq!(app.app.active_repo().unwrap().graph.selected, 2);

    let _ = app.update(Message::Repo(0, RepoMessage::SelectionMoved(-99)));
    assert_eq!(app.app.active_repo().unwrap().graph.selected, 0);

    let _ = app.update(Message::Repo(0, RepoMessage::SelectionMoved(99)));
    assert_eq!(
        app.app.active_repo().unwrap().graph.selected,
        4,
        "the selection stops at the last row rather than running off the end"
    );
}

#[test]
fn scrolling_cannot_leave_the_loaded_history() {
    let mut app = app_with(100);
    let _ = app.update(Message::Repo(0, RepoMessage::ViewportChanged(20)));

    let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolled(-10_000.0)));
    assert_eq!(app.app.active_repo().unwrap().graph.scroll, 0.0);

    let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolled(1_000_000.0)));
    assert_eq!(
        app.app.active_repo().unwrap().graph.scroll,
        80.0,
        "the last screenful stays on screen"
    );
}

#[test]
fn a_page_that_does_not_go_on_from_the_one_before_is_not_taken() {
    let all = commits(30);
    let ids = |commits: &[Commit]| commits.iter().map(|one| one.id).collect::<Vec<_>>();
    let backend = FakeBackend::new().with_commits(all[1..].to_vec());
    let page = page_after(&backend, 10, Some(all[10].id), 29, 7).unwrap();
    assert_eq!(ids(&page.commits), ids(&all[11..]));
    assert_eq!((page.reading, page.more, page.is_other), (7, false, false));

    // Another commit is on top of them now.
    let backend = FakeBackend::new().with_commits(all.clone());
    let page = page_after(&backend, 10, Some(all[10].id), 29, 0).unwrap();
    assert!(page.is_other && page.commits.is_empty());

    let mut app = app_with(30);
    app.app.repos[0].graph.loading_more = true;
    let loaded = RepoMessage::CommitsLoaded(Box::new(Ok(page)));
    let again = drive::update_and_drive(&mut app, Message::Repo(0, loaded));
    let changed = |one: &Message| {
        matches!(
            one,
            Message::Repo(0, RepoMessage::RepositoryChanged(Change::Repository))
        )
    };
    assert!(again.iter().any(changed));
    let graph = &app.app.repos[0].graph;
    assert_eq!((graph.commits.len(), graph.is_cut_short), (30, true));
}

#[test]
fn a_new_page_of_history_does_not_move_the_users_place() {
    let mut app = app_with(50);
    let _ = app.update(Message::Repo(0, RepoMessage::ViewportChanged(10)));
    let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolled(20.0)));

    let anchor = app.app.active_repo().unwrap().graph.anchor().unwrap();

    let more = commits(50);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::CommitsLoaded(Box::new(Ok(Page {
            reading: 0,
            commits: more,
            more: false,
            is_other: false,
        }))),
    ));

    assert_eq!(
        app.app.active_repo().unwrap().graph.anchor(),
        Some(anchor),
        "scroll is anchored to a commit id, not to a row index"
    );
}

#[test]
fn a_stale_detail_result_does_not_replace_a_newer_selection() {
    let mut app = app_with(5);
    let history = commits(5);

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Selected(Selection::Commit(history[3].id)),
    ));

    // A result for a commit the user has already moved away from.
    let stale = CommitLoad {
        id: history[0].id,
        detail: hidegit_core::model::CommitDetail {
            commit: history[0].clone(),
            changes: Vec::new(),
            stats: Default::default(),
        },
        diff: Default::default(),
    };
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::DetailLoaded(Box::new(Ok(stale))),
    ));

    assert!(
        matches!(app.app.active_repo().unwrap().detail, DetailPane::Loading),
        "the pane still waits for the selection the user actually made"
    );
}

#[test]
fn selecting_the_working_directory_loads_it_rather_than_showing_nothing() {
    let mut app = app_with(3);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Selected(Selection::WorkingDirectory),
    ));

    assert!(
        matches!(app.app.active_repo().unwrap().detail, DetailPane::Loading),
        "the pane says it is working rather than pretending the tree is clean"
    );
}

#[test]
fn a_loaded_status_fills_the_staging_view_and_the_sidebar_badge() {
    let mut app = app_with(3);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Selected(Selection::WorkingDirectory),
    ));
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::StatusLoaded(Box::new(Ok(StatusLoad {
            status: dirty(),
            staged: Diff::default(),
            unstaged: Diff::default(),
            ..StatusLoad::default()
        }))),
    ));

    let repo = app.app.active_repo().unwrap();
    assert_eq!(repo.status.change_count(), 3);
    assert!(matches!(
        repo.detail,
        DetailPane::WorkingDirectory {
            selected: Some(_),
            ..
        }
    ));
}

/// The first new file was shown, below a banner that said to resolve the conflict.
#[test]
fn a_repository_in_the_middle_of_a_merge_opens_at_its_conflict() {
    let mut app = app_with(3);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Selected(Selection::WorkingDirectory),
    ));
    let mut status = crate::fixtures::conflicted();
    status.untracked = vec![PathBuf::from("brand-new.txt")];
    let read = |status: &WorktreeStatus| {
        let load = StatusLoad {
            status: status.clone(),
            staged: Diff::default(),
            unstaged: Diff::default(),
            ..StatusLoad::default()
        };
        Message::Repo(0, RepoMessage::StatusLoaded(Box::new(Ok(load))))
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let sent = |task: Task<Message>| match task.into_stream() {
        Some(stream) => runtime.block_on(stream.collect::<Vec<_>>()).len(),
        None => 0,
    };
    assert_eq!(
        sent(app.update(read(&status))),
        1,
        "it asks for the resolver"
    );
    let open = Some((Section::Conflicted, PathBuf::from("shared.txt")));
    assert_eq!(open_file(&app), open);
    assert_eq!(
        sent(app.update(read(&status))),
        0,
        "once, and not at every read"
    );
    assert_eq!(open_file(&app), open);
}

#[test]
fn a_status_that_arrives_after_the_user_moved_on_does_not_replace_the_commit() {
    // The same guard the commit detail has, in the other direction: the
    // status is slower than a click on the graph.
    let mut app = app_with(3);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Selected(Selection::WorkingDirectory),
    ));

    let id = app.app.active_repo().unwrap().graph.commits[1].id;
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Selected(Selection::Commit(id)),
    ));

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::StatusLoaded(Box::new(Ok(StatusLoad {
            status: dirty(),
            staged: Diff::default(),
            unstaged: Diff::default(),
            ..StatusLoad::default()
        }))),
    ));

    let repo = app.app.active_repo().unwrap();
    assert!(
        !matches!(repo.detail, DetailPane::WorkingDirectory { .. }),
        "the pane belongs to the commit the user selected since"
    );
    assert_eq!(
        repo.status.change_count(),
        3,
        "the status itself is still worth keeping — the sidebar badge uses it"
    );
}

/// An app on a `FakeBackend` the test keeps a handle to, so it can ask what
/// the backend was actually asked to do.
fn app_on_fake(fake: &Arc<FakeBackend>) -> Hidegit {
    let mut app = Hidegit::default();
    let mut opened = opened(3);
    opened.backend = Arc::clone(fake) as Arc<dyn GitBackend>;
    let _ = app.update(Message::RepositoryOpened(Box::new(Ok(opened))));
    app
}

#[test]
fn saving_a_file_does_not_reread_the_whole_history() {
    // `invalidate` drops the memoised topological order, and rebuilding it
    // is benchmarked at about a second against 100,000 commits. Paying that
    // on every editor save pins a core continuously while somebody types —
    // and a file save cannot have moved a ref, so it buys nothing.
    let fake = Arc::new(FakeBackend::new().with_commits(commits(3)));
    let mut app = app_on_fake(&fake);
    let before = fake.invalidations();

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::RepositoryChanged(Change::Worktree),
    ));

    assert_eq!(
        fake.invalidations(),
        before,
        "a worktree change threw away the memoised walk"
    );
}

/// Every result came back by the place in the list, which the next one has as soon
/// as a repository is closed.
#[test]
fn what_was_read_of_a_closed_repository_is_not_shown_in_its_neighbour() {
    let of = |count| Arc::new(FakeBackend::new().with_commits(commits(count)));
    let (closed, stays) = (of(3), of(5));
    let mut app = app_on_fake(&closed);
    let mut other = app_on_fake(&stays);
    let mut neighbour = other.app.repos.remove(0);
    neighbour.graph.total = 5;
    app.app.repos.push(OpenRepo {
        serial: 99,
        ..neighbour
    });
    let first = app.app.repos[0].serial;

    let refreshed = |fake: &FakeBackend| Box::new(reread(fake, true).map_err(UiError::from));
    let _ = app.update(Message::CloseRepository(0));
    let late = Message::Repo(0, RepoMessage::Refreshed(refreshed(&closed)));
    let _ = app.update(Message::Begun(first, Box::new(late)));
    assert_eq!(app.app.repos[0].graph.total, 5);

    // And its own finds it, though it moved.
    let own = Message::Repo(1, RepoMessage::Refreshed(refreshed(&closed)));
    let _ = app.update(Message::Begun(99, Box::new(own)));
    assert_eq!(app.app.repos[0].graph.total, 3);
}

#[test]
fn changes_during_a_refresh_ask_for_one_more_and_not_for_one_each() {
    let fake = Arc::new(FakeBackend::new().with_commits(commits(3)));
    let mut app = app_on_fake(&fake);
    let changed = || Message::Repo(0, RepoMessage::RepositoryChanged(Change::Repository));
    assert!(app.update(changed()).into_stream().is_some());
    for _ in 0..3 {
        assert!(app.update(changed()).into_stream().is_none());
    }
    let result = Box::new(reread(fake.as_ref(), true).map_err(UiError::from));
    let _ = app.update(Message::Repo(0, RepoMessage::Refreshed(result)));
    // The one more, and then it rests.
    assert!(app.update(changed()).into_stream().is_some());
    assert!(!app.app.repos[0].rereading.end());
}

#[test]
fn a_ref_moving_underneath_still_rereads_everything() {
    // The other half, and the reason this cannot simply be made cheaper for
    // everything: a commit made in a terminal *does* move history, and a
    // graph that kept its memo would go on showing the commit before it.
    let fake = Arc::new(FakeBackend::new().with_commits(commits(3)));
    let mut app = app_on_fake(&fake);
    let before = fake.invalidations();

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::RepositoryChanged(Change::Repository),
    ));

    assert_eq!(
        fake.invalidations(),
        before + 1,
        "a repository change has to drop the memoised walk"
    );
}

fn open_file(app: &Hidegit) -> Option<(Section, PathBuf)> {
    selected_path(app.app.active_repo().unwrap())
}

#[test]
fn the_open_file_is_remembered_by_name_when_the_lists_move() {
    use LineKind::{Added, Removed};
    let lines = [(Removed, "a"), (Added, "b")];
    let mut app = app_with(1);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Selected(Selection::WorkingDirectory),
    ));
    let _ = app.update(status_of(
        vec![],
        vec![edited("a.rs", &lines), edited("b.rs", &lines)],
    ));
    assert_eq!(
        open_file(&app),
        Some((Section::Unstaged, "a.rs".into())),
        "the first file opens by itself"
    );

    // `a.rs` is staged whole. What was the first row is now `b.rs`, and the
    // next button pressed would have acted on it.
    let _ = app.update(status_of(
        vec![edited("a.rs", &lines)],
        vec![edited("b.rs", &lines)],
    ));
    assert_eq!(open_file(&app), Some((Section::Staged, "a.rs".into())));

    // Committed, so there is no such file any more.
    let _ = app.update(status_of(vec![], vec![edited("b.rs", &lines)]));
    assert_eq!(open_file(&app), Some((Section::Unstaged, "b.rs".into())));
}

#[test]
fn picked_lines_survive_a_refresh_that_changed_nothing_about_the_file() {
    use LineKind::{Added, Removed};
    let lines = [(Removed, "a"), (Added, "b")];
    let mut app = app_with(1);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Selected(Selection::WorkingDirectory),
    ));
    // Something is staged, or a tick would be for the commit.
    let staged = || vec![edited("staged.rs", &lines)];
    let _ = app.update(status_of(staged(), vec![edited("b.rs", &lines)]));
    let open = crate::state::StagingRow {
        section: Section::Unstaged,
        index: 0,
    };
    let _ = app.update(Message::Repo(0, RepoMessage::StagingRowSelected(open)));
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::LinesPicked(vec![(0, 0), (0, 1)], true),
    ));
    let picked = |app: &Hidegit| match &app.app.active_repo().unwrap().detail {
        DetailPane::WorkingDirectory { lines, .. } => lines.len(),
        _ => panic!("the working directory is open"),
    };

    // Another file was saved, and sorts before this one.
    let _ = app.update(status_of(
        staged(),
        vec![edited("a.rs", &lines), edited("b.rs", &lines)],
    ));
    assert_eq!(open_file(&app).unwrap().1, PathBuf::from("b.rs"));
    assert_eq!(picked(&app), 2);

    // This one was, so the places mean something else.
    let _ = app.update(status_of(
        staged(),
        vec![edited("b.rs", &[(Added, "new"), (Added, "b")])],
    ));
    assert_eq!(picked(&app), 0);
}

#[test]
fn a_refresh_keeps_the_open_file_but_drops_the_line_selection() {
    // Staging one hunk of a file should leave you looking at the rest of
    // it, not back at the list — but the line indices describe a diff that
    // no longer exists.
    let mut app = staging(crate::state::Section::Unstaged, 0);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::LinesPicked(vec![(0, 1)], true),
    ));

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::StatusLoaded(Box::new(Ok(StatusLoad {
            status: dirty(),
            staged: Diff::default(),
            unstaged: Diff::default(),
            ..StatusLoad::default()
        }))),
    ));

    let DetailPane::WorkingDirectory {
        selected, lines, ..
    } = &app.app.active_repo().unwrap().detail
    else {
        panic!("the staging view is open");
    };
    assert_eq!(
        *selected,
        Some(crate::state::StagingRow {
            section: crate::state::Section::Unstaged,
            index: 0
        }),
        "the file the user was working through stayed open"
    );
    assert!(lines.is_empty(), "but its line selection did not");
}

#[test]
fn a_refresh_updates_the_repository_rather_than_opening_a_second_one() {
    // The bug this guards: `RepositoryChanged` used to reopen, and opening
    // pushes a new entry. Every write appended a copy of the repository and
    // reset the user's place — and the filesystem watcher will fire this on
    // every file save.
    // More commits than the viewport is tall, or the scroll position
    // clamps to zero and there is nothing to preserve.
    let mut app = app_with(100);
    let anchor = app.app.active_repo().unwrap().graph.commits[50].id;
    app.app.repos[0].graph.scroll = 50.0;
    app.app.repos[0].graph.selected = 50;

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Refreshed(Box::new(Ok(Refreshed {
            head: opened(100).head,
            refs: Refs::default(),
            state: RepoState::Clean,
            status: Some(dirty()),
            stashes: Vec::new(),
            remotes: Vec::new(),
            submodules: Vec::new(),
            worktrees: Vec::new(),
            areas: Vec::new(),
            total: 100,
            first_page: commits(100),
        }))),
    ));

    assert_eq!(app.app.repos.len(), 1, "one repository, not two");
    let repo = app.app.active_repo().unwrap();
    assert_eq!(
        repo.graph.commits[repo.graph.first_visible()].id,
        anchor,
        "the viewport stayed where the user left it"
    );
    assert_eq!(repo.graph.selected, 50, "and so did the selection");
    assert_eq!(repo.status.change_count(), 3, "the new status was applied");
}

#[test]
fn a_refresh_keeps_the_users_place_even_when_a_commit_arrived_at_head() {
    // Row indices all shift by one; the anchor is a commit id for exactly
    // this reason.
    let mut app = app_with(100);
    let anchor = app.app.active_repo().unwrap().graph.commits[50].id;
    app.app.repos[0].graph.scroll = 50.0;

    // A history one longer, with the same commits pushed down by a new one.
    let mut grown = vec![Commit {
        id: ObjectId::from_hex(&format!("{:040x}", 999)).unwrap(),
        parents: vec![commits(100)[0].id],
        summary: "brand new".into(),
        body: None,
        author: commits(1)[0].author.clone(),
        committer: commits(1)[0].committer.clone(),
        time: OffsetDateTime::UNIX_EPOCH,
        refs: Vec::new(),
    }];
    grown.extend(commits(100));

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Refreshed(Box::new(Ok(Refreshed {
            head: opened(100).head,
            refs: Refs::default(),
            state: RepoState::Clean,
            status: Some(WorktreeStatus::default()),
            stashes: Vec::new(),
            remotes: Vec::new(),
            submodules: Vec::new(),
            worktrees: Vec::new(),
            areas: Vec::new(),
            total: 101,
            first_page: grown,
        }))),
    ));

    let repo = app.app.active_repo().unwrap();
    assert_eq!(
        repo.graph.commits[repo.graph.first_visible()].id,
        anchor,
        "the same commit is at the top, one row further down than before"
    );
    assert_eq!(repo.graph.first_visible(), 51);
}

#[test]
fn a_failed_ahead_behind_count_costs_an_indicator_not_a_dialog() {
    let mut app = app_with(1);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::DivergenceLoaded(Box::new(Err(UiError::new("counting failed", "")))),
    ));

    assert!(
        app.app.toasts.is_empty(),
        "a dialog about an arrow would be worse than no arrow"
    );
    assert!(app.app.repos[0].divergence.is_empty());
}

#[test]
fn ahead_and_behind_arrive_and_are_kept_per_branch() {
    let mut app = app_with(1);
    let mut counts = HashMap::new();
    counts.insert(
        "refs/heads/main".to_owned(),
        hidegit_core::model::Divergence {
            ahead: 2,
            behind: 1,
        },
    );

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::DivergenceLoaded(Box::new(Ok(counts))),
    ));

    let repo = &app.app.repos[0];
    assert_eq!(
        repo.divergence_of("refs/heads/main"),
        Some(hidegit_core::model::Divergence {
            ahead: 2,
            behind: 1
        })
    );
    assert_eq!(
        repo.divergence_of("refs/heads/never-pushed"),
        None,
        "absent is not the same as level with a remote"
    );
}

#[test]
fn selecting_a_stash_that_is_no_longer_there_does_nothing() {
    // The list can shrink under the selection — a `git stash pop` in a
    // terminal, picked up by the watcher — and an index past the end must not
    // panic or load someone else's diff.
    let mut app = app_with(1);
    app.app.repos[0].stashes = vec![stash_entry(0, "only one")];

    let _ = app.update(Message::Repo(0, RepoMessage::Selected(Selection::Stash(5))));

    assert!(!matches!(app.app.repos[0].detail, DetailPane::Loading));
}

#[test]
fn a_stashs_diff_is_accepted_when_it_arrives() {
    // Found by eye: the pane sat on "Loading…" for ever, because the staleness
    // guard only recognised `Selection::Commit` and a stash arrives through the
    // same path — it *is* a commit.
    let mut app = app_with(1);
    let entry = stash_entry(0, "half-finished lane colours");
    let id = entry.id;
    app.app.repos[0].stashes = vec![entry];
    app.app.repos[0].selection = Some(Selection::Stash(0));

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::DetailLoaded(Box::new(Ok(CommitLoad {
            id,
            detail: hidegit_core::model::CommitDetail {
                commit: commits(1).remove(0),
                changes: Vec::new(),
                stats: Default::default(),
            },
            diff: Diff::default(),
        }))),
    ));

    assert!(
        matches!(app.app.repos[0].detail, DetailPane::Commit { .. }),
        "the diff has to land, not be discarded as stale"
    );
}

#[test]
fn a_diff_for_a_stash_the_user_has_moved_on_from_is_still_discarded() {
    let mut app = app_with(1);
    app.app.repos[0].stashes = vec![stash_entry(0, "one"), stash_entry(1, "two")];
    app.app.repos[0].selection = Some(Selection::Stash(1));

    // The id belongs to entry 0, but entry 1 is open.
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::DetailLoaded(Box::new(Ok(CommitLoad {
            id: stash_entry(0, "one").id,
            detail: hidegit_core::model::CommitDetail {
                commit: commits(1).remove(0),
                changes: Vec::new(),
                stats: Default::default(),
            },
            diff: Diff::default(),
        }))),
    ));

    assert!(!matches!(
        app.app.repos[0].detail,
        DetailPane::Commit { .. }
    ));
}

#[test]
fn a_stash_refresh_replaces_the_whole_list() {
    let mut app = app_with(1);
    app.app.repos[0].stashes = vec![stash_entry(0, "stale")];

    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Refreshed(Box::new(Ok(Refreshed {
            head: opened(1).head,
            refs: Refs::default(),
            state: RepoState::Clean,
            status: Some(WorktreeStatus::default()),
            stashes: vec![stash_entry(0, "fresh")],
            remotes: Vec::new(),
            submodules: Vec::new(),
            worktrees: Vec::new(),
            areas: Vec::new(),
            total: 1,
            first_page: commits(1),
        }))),
    ));

    let stashes = &app.app.repos[0].stashes;
    assert_eq!(stashes.len(), 1);
    assert_eq!(stashes[0].message, "fresh");
}

#[test]
fn a_refresh_replaces_the_worktree_list_too() {
    // `git worktree add` in another terminal holds a branch this checkout
    // can no longer switch to, and a stale list makes that refusal look
    // like a bug in hideGit.
    let mut app = app_with(1);
    assert_eq!(
        app.app.repos[0].worktrees.len(),
        0,
        "the fixture starts bare"
    );

    let added = hidegit_core::model::Worktree {
        path: PathBuf::from("/elsewhere/side"),
        head: None,
        is_current: false,
        is_main: false,
        locked: None,
        prunable: false,
    };
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Refreshed(Box::new(Ok(Refreshed {
            head: opened(1).head,
            refs: Refs::default(),
            state: RepoState::Clean,
            status: Some(WorktreeStatus::default()),
            stashes: Vec::new(),
            remotes: Vec::new(),
            submodules: Vec::new(),
            worktrees: vec![added],
            areas: Vec::new(),
            total: 1,
            first_page: commits(1),
        }))),
    ));

    assert_eq!(
        app.app.repos[0].worktrees.len(),
        1,
        "the refresh brought the worktree that appeared while hideGit was open"
    );
}

#[test]
fn a_refresh_replaces_the_submodule_list_too() {
    // A submodule that moved has to stop looking current the moment the
    // watcher notices, which means the refresh path has to carry them and
    // not only the open path.
    let mut app = app_with(1);
    let stale = hidegit_core::model::Submodule {
        name: "vendor/lib".to_owned(),
        path: PathBuf::from("vendor/lib"),
        url: "https://example.invalid/lib.git".to_owned(),
        branch: None,
        recorded: ObjectId::from_hex(&"a".repeat(40)),
        checked_out: ObjectId::from_hex(&"a".repeat(40)),
    };
    app.app.repos[0].submodules = vec![stale.clone()];

    let moved = hidegit_core::model::Submodule {
        checked_out: ObjectId::from_hex(&"b".repeat(40)),
        ..stale
    };
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Refreshed(Box::new(Ok(Refreshed {
            head: opened(1).head,
            refs: Refs::default(),
            state: RepoState::Clean,
            status: Some(WorktreeStatus::default()),
            stashes: Vec::new(),
            remotes: Vec::new(),
            submodules: vec![moved],
            worktrees: Vec::new(),
            areas: Vec::new(),
            total: 1,
            first_page: commits(1),
        }))),
    ));

    let submodules = &app.app.repos[0].submodules;
    assert_eq!(submodules.len(), 1);
    assert_eq!(
        submodules[0].state(),
        hidegit_core::model::SubmoduleState::Moved,
        "the refresh brought the new checkout, not the one the open read"
    );
}

#[test]
fn selecting_a_staging_row_remembers_which_list_it_came_from() {
    // The same path can be staged and changed at once, so the row identity
    // has to carry its section rather than just its index.
    let mut app = app_with(3);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::Selected(Selection::WorkingDirectory),
    ));
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::StatusLoaded(Box::new(Ok(StatusLoad {
            status: dirty(),
            staged: Diff::default(),
            unstaged: Diff::default(),
            ..StatusLoad::default()
        }))),
    ));

    let row = crate::state::StagingRow {
        section: crate::state::Section::Unstaged,
        index: 0,
    };
    let _ = app.update(Message::Repo(0, RepoMessage::StagingRowSelected(row)));

    let DetailPane::WorkingDirectory { selected, .. } = &app.app.active_repo().unwrap().detail
    else {
        panic!("the staging view is open");
    };
    assert_eq!(*selected, Some(row));
}

#[test]
fn the_diff_mode_toggles_and_is_remembered() {
    let mut app = app_with(3);
    assert_eq!(
        app.app.active_repo().unwrap().diff_mode,
        crate::state::DiffMode::Unified
    );

    let _ = app.update(Message::Repo(0, RepoMessage::DiffModeToggled));
    assert_eq!(
        app.app.active_repo().unwrap().diff_mode,
        crate::state::DiffMode::SideBySide
    );

    let _ = app.update(Message::DiffFitted { is_narrow: true });
    let _ = app.update(Message::Repo(0, RepoMessage::DiffModeToggled));
    let mode = app.app.repos[0].diff_mode;
    assert_eq!(mode, crate::state::DiffMode::SideBySide, "nobody saw it");
    assert!(!app.app.front().can_split);
}

#[test]
fn dragging_the_scrollbar_to_the_end_lands_on_the_last_screenful() {
    // Not on the last row at the top of an empty window: the scrollable
    // range is the history minus one screenful.
    let mut app = app_with(100);
    app.app.repos[0].graph.viewport_rows = 10;

    let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolledTo(1.0)));
    assert_eq!(app.app.repos[0].graph.scroll, 90.0);

    let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolledTo(0.0)));
    assert_eq!(app.app.repos[0].graph.scroll, 0.0);

    let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolledTo(0.5)));
    assert_eq!(app.app.repos[0].graph.scroll, 45.0);
}

#[test]
fn a_fraction_outside_the_bar_is_clamped_rather_than_trusted() {
    // The pointer goes past both ends of the track while dragging.
    let mut app = app_with(100);
    app.app.repos[0].graph.viewport_rows = 10;

    let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolledTo(4.0)));
    assert_eq!(app.app.repos[0].graph.scroll, 90.0);

    let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolledTo(-2.0)));
    assert_eq!(app.app.repos[0].graph.scroll, 0.0);
}

#[test]
fn a_history_that_fits_on_screen_does_not_scroll() {
    let mut app = app_with(5);
    app.app.repos[0].graph.viewport_rows = 40;

    let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolledTo(1.0)));
    assert_eq!(app.app.repos[0].graph.scroll, 0.0);
}
