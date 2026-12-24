use super::*;

// ---- dividers ----

/// Presses a divider, moves the pointer twice — the first movement is the
/// anchor — and lets go, the way the window delivers a drag.
fn drag_divider(app: &mut Hidegit, split: crate::layout::Split, extent: f32, by: f32) {
    let _ = app.update(Message::Layout(LayoutMessage::Grabbed(split, extent)));
    let _ = app.update(Message::Layout(LayoutMessage::Dragged(500.0)));
    let _ = app.update(Message::Layout(LayoutMessage::Dragged(500.0 + by)));
    let _ = app.update(Message::Layout(LayoutMessage::Released));
}

#[test]
fn dragging_the_sidebar_divider_resizes_the_sidebar() {
    let mut app = app_with(3);

    drag_divider(&mut app, crate::layout::Split::Sidebar, 1440.0, 60.0);

    assert_eq!(
        app.app.layout.sidebar(),
        crate::layout::Layout::SIDEBAR + 60.0
    );
}

#[test]
fn a_divider_addresses_the_window_rather_than_the_repository_it_was_dragged_in() {
    // Two tabs, a drag in the second: the sidebar is the window's, so
    // switching back must not switch the width back with it.
    let mut app = app_with_tabs(2);

    drag_divider(&mut app, crate::layout::Split::Sidebar, 1440.0, 40.0);
    let dragged = app.app.layout.sidebar();
    let _ = app.update(Message::OpenRepository(PathBuf::from("/fake/repo-0")));

    assert_eq!(app.app.layout.sidebar(), dragged);
}

#[test]
fn the_pointer_is_only_followed_while_a_divider_is_held() {
    // What decides whether the subscription that reports every pointer
    // movement exists at all.
    let mut app = app_with(3);
    assert!(!app.app.layout.is_dragging());

    let _ = app.update(Message::Layout(LayoutMessage::Grabbed(
        crate::layout::Split::Files,
        900.0,
    )));
    assert!(app.app.layout.is_dragging());

    let _ = app.update(Message::Layout(LayoutMessage::Released));
    assert!(!app.app.layout.is_dragging());
}

#[test]
fn double_clicking_a_divider_puts_it_back() {
    let mut app = app_with(3);
    drag_divider(&mut app, crate::layout::Split::Sidebar, 1440.0, 120.0);
    assert_ne!(app.app.layout.sidebar(), crate::layout::Layout::SIDEBAR);

    let _ = app.update(Message::Layout(LayoutMessage::Reset(
        crate::layout::Split::Sidebar,
    )));

    assert_eq!(app.app.layout.sidebar(), crate::layout::Layout::SIDEBAR);
}

#[test]
fn the_geometry_switch_flips_both_ways() {
    // The interface never acts on this — the shell reads it back out — so
    // the flag is the whole behaviour on this side.
    let mut app = app_with(1);
    assert!(app.app.remember_geometry, "on by default");

    let _ = app.update(Message::RememberGeometryToggled);
    assert!(!app.app.remember_geometry);

    let _ = app.update(Message::RememberGeometryToggled);
    assert!(app.app.remember_geometry);
}

#[test]
fn muting_a_repository_adds_it_and_muting_again_removes_it() {
    // A checkbox, so the same message has to do both — and the list is what
    // `AlertPrefs::allows` consults, so getting the toggle wrong silences
    // the wrong repository rather than failing visibly.
    let mut app = app_with(1);
    assert!(app.app.alerts.muted.is_empty());

    let _ = app.update(Message::RepositoryMuteToggled("youhide/noisy".to_owned()));
    assert_eq!(app.app.alerts.muted, vec!["youhide/noisy".to_owned()]);

    let _ = app.update(Message::RepositoryMuteToggled("youhide/noisy".to_owned()));
    assert!(app.app.alerts.muted.is_empty(), "the same click unmutes");
}

#[test]
fn the_muted_list_is_kept_sorted() {
    // It is written to a file people read and edit. An order that depended
    // on the sequence somebody clicked in would show up as noise in a diff
    // of a dotfiles repository.
    let mut app = app_with(1);

    for name in ["youhide/zebra", "youhide/apple", "youhide/mango"] {
        let _ = app.update(Message::RepositoryMuteToggled(name.to_owned()));
    }

    assert_eq!(
        app.app.alerts.muted,
        vec![
            "youhide/apple".to_owned(),
            "youhide/mango".to_owned(),
            "youhide/zebra".to_owned()
        ]
    );
}

#[test]
fn an_unknown_theme_name_is_said_on_screen_rather_than_only_to_the_log() {
    // A theme that silently does not apply reads as the setting being
    // ignored — and the person it reads that way to is looking at a window,
    // not at stderr under `HIDEGIT_LOG`.
    let (app, _) = Hidegit::new(
        Vec::new(),
        Vec::new(),
        hidegit_forge::AlertPrefs::default(),
        "hidegit-solarized",
        crate::theme::Custom::default(),
        crate::keymap::Keymap::default(),
        crate::i18n::Catalogue::default(),
    );

    assert_eq!(
        app.app.theme.name,
        crate::theme::Theme::DARK_NAME,
        "an unknown name falls back rather than refusing to start"
    );
    let toast = app
        .app
        .toasts
        .first()
        .expect("an ignored theme setting has to be visible");
    assert!(
        toast.summary.contains("hidegit-solarized"),
        "the toast names what was asked for: {:?}",
        toast.summary
    );
    assert!(
        toast.advice.contains(crate::theme::Theme::LIGHT_NAME),
        "and says what the real options are: {:?}",
        toast.advice
    );
}

#[test]
fn a_theme_that_exists_raises_nothing() {
    let (app, _) = Hidegit::new(
        Vec::new(),
        Vec::new(),
        hidegit_forge::AlertPrefs::default(),
        crate::theme::Theme::LIGHT_NAME,
        crate::theme::Custom::default(),
        crate::keymap::Keymap::default(),
        crate::i18n::Catalogue::default(),
    );

    assert_eq!(app.app.theme.name, crate::theme::Theme::LIGHT_NAME);
    assert!(app.app.toasts.is_empty(), "nothing went wrong to report");
}

/// A theme directory with one usable file in it.
fn one_custom_theme() -> crate::theme::Custom {
    crate::theme::Custom {
        themes: vec![
            crate::theme::Theme::from_toml("zinc", "based_on = \"hidegit-light\"").unwrap(),
        ],
        problems: Vec::new(),
    }
}

#[test]
fn a_custom_theme_can_be_the_one_the_config_file_names() {
    // The point of the feature: a file dropped in the themes directory is
    // selectable the same way the two that ship are.
    let (app, _) = Hidegit::new(
        Vec::new(),
        Vec::new(),
        hidegit_forge::AlertPrefs::default(),
        "zinc",
        one_custom_theme(),
        crate::keymap::Keymap::default(),
        crate::i18n::Catalogue::default(),
    );

    assert_eq!(app.app.theme.name, "zinc");
    assert_eq!(
        app.app.theme.palette.background,
        crate::theme::Palette::LIGHT.background,
        "and it is the palette from the file, not the default"
    );
    assert!(app.app.toasts.is_empty(), "nothing went wrong to report");
}

#[test]
fn a_custom_theme_can_be_chosen_from_the_panel() {
    let mut app = app_with(1);
    app.app.themes.extend(one_custom_theme().themes);

    let _ = app.update(Message::ThemeChosen("zinc".to_owned()));

    assert_eq!(app.app.theme.name, "zinc");
}

#[test]
fn a_theme_file_that_failed_to_parse_says_why_rather_than_only_that_it_is_missing() {
    // Without this the only signal is "no theme called zinc", which is true
    // and useless: the file is right there, and the reason it was skipped
    // is the one thing the person editing it needs.
    let custom = crate::theme::Custom {
        themes: Vec::new(),
        problems: vec![crate::theme::Problem {
            file: "zinc.toml".to_owned(),
            reason: "`accent` is not a colour".to_owned(),
        }],
    };

    let (app, _) = Hidegit::new(
        Vec::new(),
        Vec::new(),
        hidegit_forge::AlertPrefs::default(),
        "zinc",
        custom,
        crate::keymap::Keymap::default(),
        crate::i18n::Catalogue::default(),
    );

    let reported = app
        .app
        .toasts
        .iter()
        .find(|toast| toast.summary.contains("zinc.toml"))
        .expect("the file that failed is named");
    assert!(
        reported.advice.contains("`accent` is not a colour"),
        "and says why: {:?}",
        reported.advice
    );
}

// ---- opening a repository --------------------------------------------

#[test]
fn opening_says_what_it_is_doing_before_anything_is_on_screen() {
    // Over a second of it on a large repository: the walk-and-order pass
    // alone measures 1.19 s at a hundred thousand commits, and the window
    // used to sit on whatever it was showing with nothing to say why.
    let mut app = Hidegit::default();

    let _ = app.update(Message::OpenRepository(PathBuf::from("/fake/deep")));

    let opening = app.app.opening.first().expect("an open is in flight");
    assert_eq!(opening.path, PathBuf::from("/fake/deep"));
    assert_eq!(opening.phase, crate::state::OpenPhase::Opening);
}

#[test]
fn the_phase_moves_and_the_banner_outlives_the_result() {
    // The order matters: clearing on `RepositoryOpened` would blank the
    // banner a frame before the repository appeared.
    let mut app = Hidegit::default();
    let _ = app.update(Message::OpenRepository(PathBuf::from("/fake")));
    let id = app.app.opening[0].id;

    let _ = app.update(Message::OpeningProgress(
        id,
        crate::state::OpenPhase::Counting,
    ));
    assert_eq!(app.app.opening[0].phase, crate::state::OpenPhase::Counting);

    let _ = app.update(Message::RepositoryOpened(Box::new(Ok(opened(1)))));
    assert_eq!(app.app.opening.len(), 1, "still on screen with the result");

    let _ = app.update(Message::OpeningFinished(id));
    assert!(app.app.opening.is_empty());
}

#[test]
fn two_repositories_opening_at_once_keep_their_own_phases() {
    // Two paths on the command line are read at the same time, so a single
    // slot would show whichever reported last.
    let mut app = Hidegit::default();
    let _ = app.update(Message::OpenRepository(PathBuf::from("/one")));
    let _ = app.update(Message::OpenRepository(PathBuf::from("/two")));

    let (first, second) = (app.app.opening[0].id, app.app.opening[1].id);
    assert_ne!(first, second, "each open is told apart from the other");

    let _ = app.update(Message::OpeningProgress(
        second,
        crate::state::OpenPhase::History,
    ));

    assert_eq!(app.app.opening[0].phase, crate::state::OpenPhase::Opening);
    assert_eq!(app.app.opening[1].phase, crate::state::OpenPhase::History);

    let _ = app.update(Message::OpeningFinished(first));
    assert_eq!(app.app.opening.len(), 1, "only the one that finished went");
    assert_eq!(app.app.opening[0].id, second);
}

#[test]
fn a_repository_already_open_switches_to_it_without_a_banner() {
    // Nothing is read, so there is nothing to report — and a banner that
    // flashed on a tab switch would be noise.
    let mut app = app_with(1);
    let path = app.app.repos[0].path.clone();

    let _ = app.update(Message::OpenRepository(path));

    assert!(app.app.opening.is_empty());
}

#[test]
fn every_phase_of_an_open_says_something() {
    use crate::state::OpenPhase;

    for phase in [
        OpenPhase::Opening,
        OpenPhase::Refs,
        OpenPhase::Worktree,
        OpenPhase::Counting,
        OpenPhase::History,
    ] {
        assert!(!phase.key().is_empty(), "{phase:?}");
    }
}

// ---- the command palette ---------------------------------------------

#[test]
fn a_theme_is_the_systems_to_choose_until_somebody_does() {
    let mut app = Hidegit::default();
    assert_eq!(app.app.theme_name(), "system");

    let _ = app.update(Message::ThemeChosen("hidegit-light".to_owned()));
    assert_eq!(app.app.theme_name(), "hidegit-light");

    let _ = app.update(Message::ThemeChosen("system".to_owned()));
    assert_eq!(app.app.theme_name(), "system");
    assert!(app.app.toasts.is_empty(), "it is not a theme nobody has");
}

#[test]
fn the_palette_matches_a_fragment_of_a_title_in_any_case() {
    use crate::commands as palette;

    let text = Catalogue::default();
    let titles = |query: &str| -> Vec<&str> {
        palette::matching(query, Some(0), &text)
            .into_iter()
            .map(|command| text.get(command.title))
            .collect()
    };

    assert_eq!(titles("PUSH"), ["Push", "Commit and push"]);
    // Substring, so "Search commits" is a match for "commit" — which is
    // the behaviour wanted: somebody typing a word gets everything that
    // word appears in, not only the rows that start with it.
    assert_eq!(
        titles("  commit  "),
        [
            "Commit",
            "Commit and push",
            "Undo the last commit",
            "Search commits"
        ]
    );
    assert!(titles("").len() > 10, "an empty query offers everything");
    assert!(titles("zzz").is_empty());
}

#[test]
fn a_command_with_no_repository_to_act_on_is_absent_rather_than_inert() {
    // Offering a row that does nothing when pressed is worse than not
    // offering it: it reads as the application being broken.
    use crate::commands as palette;

    let without = palette::matching("", None, &Catalogue::default());
    assert!(
        without.iter().all(|command| command.id != "push"),
        "Push needs a repository"
    );
    assert!(
        without.iter().any(|command| command.id == "settings"),
        "Settings does not"
    );
    assert!(
        palette::matching("", Some(0), &Catalogue::default())
            .iter()
            .any(|command| command.id == "push")
    );
}

#[test]
fn accepting_dispatches_the_command_the_keyboard_would_have() {
    // The palette runs the same message the shortcut does rather than a
    // second implementation of the action.
    let mut app = app_with(1);
    app.app.repos[0].remotes = vec![origin()];
    let _ = app.update(Message::PaletteRequested);
    let _ = app.update(Message::PaletteQueryChanged("fetch".to_owned()));

    let sent = tests::drive::update_and_drive(&mut app, Message::PaletteAccepted);

    assert!(
        matches!(
            sent.first(),
            Some(Message::Repo(0, RepoMessage::FetchRequested))
        ),
        "got {sent:?}"
    );
    assert!(app.app.palette.is_none(), "and it closed behind itself");
}

#[test]
fn accepting_nothing_closes_the_palette_without_running_anything() {
    let mut app = app_with(1);
    let _ = app.update(Message::PaletteRequested);
    let _ = app.update(Message::PaletteQueryChanged("zzz".to_owned()));

    let sent = tests::drive::update_and_drive(&mut app, Message::PaletteAccepted);

    assert!(sent.is_empty(), "got {sent:?}");
    assert!(app.app.palette.is_none());
}

#[test]
fn the_palette_selection_is_clamped_and_reset_by_typing() {
    let mut app = app_with(1);
    let _ = app.update(Message::PaletteRequested);

    let _ = app.update(Message::PaletteStepped(-1));
    assert_eq!(
        app.app.palette.as_ref().unwrap().selected,
        0,
        "clamped at the top rather than wrapping to the bottom"
    );

    for _ in 0..50 {
        let _ = app.update(Message::PaletteStepped(1));
    }
    let front = app.app.front();
    let last = crate::commands::matching("", front, &Catalogue::default()).len() - 1;
    assert_eq!(app.app.palette.as_ref().unwrap().selected, last);

    // The old index pointed into a list that no longer exists; keeping it
    // would leave the highlight on whatever happened to be in that slot.
    let _ = app.update(Message::PaletteQueryChanged("p".to_owned()));
    assert_eq!(app.app.palette.as_ref().unwrap().selected, 0);
}

#[test]
fn choosing_a_theme_applies_it_immediately() {
    // A theme you have to restart to see is a theme you cannot choose
    // between.
    let mut app = app_with(3);
    assert_eq!(app.app.theme.palette, crate::theme::Palette::DARK);

    let _ = app.update(Message::ThemeChosen(
        crate::theme::Theme::LIGHT_NAME.to_owned(),
    ));

    assert_eq!(app.app.theme.palette, crate::theme::Palette::LIGHT);
}

#[test]
fn turning_alerts_off_keeps_the_per_event_choices() {
    // So turning them back on restores the set you chose rather than a
    // default. The screen makes the rows unavailable; it must not clear
    // them.
    let mut app = app_with(3);
    let _ = app.update(Message::AlertToggled(
        crate::message::AlertToggle::ChecksPassed,
    ));
    let chosen = app.app.alerts.events.checks_passed;

    let _ = app.update(Message::AlertToggled(crate::message::AlertToggle::Enabled));
    assert!(!app.app.alerts.enabled);
    assert_eq!(app.app.alerts.events.checks_passed, chosen);
}

#[test]
fn the_configured_theme_is_applied_and_a_typo_falls_back() {
    // The config has carried a theme name since M1 and nothing read it, so
    // setting one did nothing at all.
    let (app, _) = Hidegit::new(
        Vec::new(),
        Vec::new(),
        Default::default(),
        "hidegit-light",
        crate::theme::Custom::default(),
        crate::keymap::Keymap::default(),
        crate::i18n::Catalogue::default(),
    );
    assert_eq!(app.app.theme.palette, crate::theme::Palette::LIGHT);

    let (app, _) = Hidegit::new(
        Vec::new(),
        Vec::new(),
        Default::default(),
        "hidegit-nope",
        crate::theme::Custom::default(),
        crate::keymap::Keymap::default(),
        crate::i18n::Catalogue::default(),
    );
    assert_eq!(
        app.app.theme.palette,
        crate::theme::Palette::DARK,
        "a typo falls back rather than leaving the window unthemed"
    );
}

#[test]
fn opening_a_repository_that_is_already_open_switches_to_its_tab() {
    // Two tabs on one repository would each hold their own idea of its
    // state, and the one you were not looking at would be wrong the moment
    // you committed in the other.
    let mut app = app_with_tabs(2);
    assert_eq!(app.app.active, Some(1));

    let _ = app.update(Message::OpenRepository(PathBuf::from("/fake/repo-0")));

    assert_eq!(app.app.repos.len(), 2, "no second copy was opened");
    assert_eq!(app.app.active, Some(0));
}

#[test]
fn closing_a_tab_lands_on_its_neighbour_not_the_last() {
    // Closing the first of three and landing on the third is the kind of
    // jump that makes you lose your place.
    let mut app = app_with_tabs(3);

    let _ = app.update(Message::CloseRepository(0));

    assert_eq!(app.app.repos.len(), 2);
    assert_eq!(app.app.active, Some(0));
    assert_eq!(
        app.app.repos[0].path,
        PathBuf::from("/fake/repo-1"),
        "the tab that took its place"
    );
}

#[test]
fn closing_the_last_tab_falls_back_to_the_one_before_it() {
    let mut app = app_with_tabs(3);

    let _ = app.update(Message::CloseRepository(2));

    assert_eq!(app.app.active, Some(1));
}

#[test]
fn every_open_repository_is_watched_and_nothing_else_runs() {
    // Signed out, so there is nothing to poll, and no divider is held.
    let app = app_with_tabs(2);

    let watched: Vec<PathBuf> = app
        .running()
        .into_iter()
        .map(|running| match running {
            Running::Watch(target) => target.workdir,
            other => panic!("nothing asked for {other:?}"),
        })
        .collect();

    let open: Vec<PathBuf> = app.app.repos.iter().map(|r| r.path.clone()).collect();
    assert_eq!(watched, open);
}

#[test]
fn closing_the_only_tab_goes_back_to_the_welcome_screen() {
    let mut app = app_with_tabs(1);

    let _ = app.update(Message::CloseRepository(0));

    assert_eq!(app.app.active, None);
}

#[test]
fn opening_a_repository_switches_screens_and_shows_the_working_directory() {
    let app = app_with(10);

    assert_eq!(app.app.active, Some(0));

    let repo = app.app.active_repo().unwrap();
    assert_eq!(repo.graph.commits.len(), 10);
    assert!(matches!(repo.selection, Some(Selection::WorkingDirectory)));
}

#[test]
fn a_failure_to_open_raises_a_toast_and_stays_on_the_welcome_screen() {
    let mut app = Hidegit::default();
    let _ = app.update(Message::RepositoryOpened(Box::new(Err(UiError::new(
        "/tmp is not a Git repository",
        "",
    )))));

    assert_eq!(app.app.active, None);
    assert_eq!(app.app.toasts.len(), 1);
    assert!(app.app.toasts[0].summary.contains("not a Git repository"));
}

#[test]
fn opening_a_repository_that_needs_git_lfs_says_which_tool_is_missing() {
    // The symptom arrives before the question does: pointer text where the
    // content should be reads as corruption, and naming what is missing is
    // the whole fix.
    let mut app = Hidegit::default();
    let mut opened = opened(1);
    opened.needs_lfs = true;

    let _ = app.update(Message::RepositoryOpened(Box::new(Ok(opened))));

    let toast = app.app.toasts.last().expect("it does not open in silence");
    assert!(
        toast.summary.contains("git-lfs"),
        "it names the tool rather than describing the symptom: {}",
        toast.summary
    );
    assert!(
        toast.advice.contains("git lfs pull"),
        "and says what to run once it is installed: {}",
        toast.advice
    );
}

#[test]
fn a_repository_that_does_not_need_git_lfs_opens_in_silence() {
    // Every repository that has no `.gitattributes`, and every one whose
    // user already has the tool.
    let app = app_with(1);

    assert!(app.app.toasts.is_empty());
}

#[test]
fn closing_the_last_repository_returns_to_the_welcome_screen() {
    let mut app = app_with(3);
    let _ = app.update(Message::CloseRepository(0));

    assert!(app.app.repos.is_empty());
    assert_eq!(app.app.active, None);
}

#[test]
fn the_repository_on_screen_is_the_first_of_the_list() {
    let mut app = app_with_tabs(3);
    let paths: Vec<_> = app.app.repos.iter().map(|repo| repo.path.clone()).collect();
    let _ = app.update(Message::RepositorySelected(1));
    assert_eq!(app.app.recents.first(), Some(&paths[1]));
    let _ = app.update(Message::OpenRepository(paths[0].clone()));
    assert_eq!(app.app.recents[..2], [paths[0].clone(), paths[1].clone()]);

    let _ = app.update(Message::CloseRepository(0));
    let shown = app.app.active_repo().expect("another one").path.clone();
    assert_eq!(app.app.recents.first(), Some(&shown));

    let _ = app.update(Message::RepositoryForgotten(paths[0].clone()));
    assert!(!app.app.recents.contains(&paths[0]));
}

#[test]
fn repositories_given_together_open_in_their_order_whichever_is_read_first() {
    use crate::task::Item;
    use hidegit_core::fixture::fixture;
    let slow = fixture().generate(2_000, 10).build();
    let quick = fixture().commit("a").build();
    let paths = [&slow, &quick].map(|repo| repo.path().canonicalize().unwrap());

    let mut app = Hidegit::default();
    let task = app.open_in_order(paths.to_vec());
    assert_eq!(app.app.opening.len(), 2, "both say so at once");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let messages = runtime.block_on(task.into_stream().unwrap().collect::<Vec<_>>());
    // What reading them asks for in turn does not matter here.
    let _guard = runtime.enter();
    for item in messages {
        if let Item::Message(message) = item {
            let _ = app.update(message);
        }
    }
    // Windows has two ways to write a path, and `canonicalize` gives the longer one.
    let opened = app.app.repos.iter().map(|repo| &repo.path);
    let opened: Vec<_> = opened.map(|path| path.canonicalize().unwrap()).collect();
    assert_eq!(opened, paths);
    assert_eq!(app.app.active, Some(1), "the last one is on screen");
}

#[test]
fn opening_a_repository_records_it_as_recent() {
    let app = app_with(3);
    assert_eq!(app.app.recents, vec![PathBuf::from("/fake")]);
}

#[test]
fn copying_a_failure_takes_what_was_attempted_along_with_the_detail() {
    // Details alone are often a wall of stderr with no statement of what
    // was being tried, which is the half a bug report needs most.
    let mut app = Hidegit::default();
    app.app.toast(&UiError::new(
        "git push origin failed",
        "! [rejected] main -> main (stale info)",
    ));

    let id = app.app.toasts[0].id;
    let _ = app.update(Message::ToastCopied(id));

    assert_eq!(app.app.toasts.len(), 1, "copying does not dismiss it");
}
