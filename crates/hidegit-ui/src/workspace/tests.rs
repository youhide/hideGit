//! The overview, and the list in the bar.

use gpui::{Modifiers, TestAppContext, VisualTestContext};
use hidegit_app::Hidegit;
use hidegit_app::keymap::Keymap;
use hidegit_app::message::RepoMessage;
use hidegit_app::state::Selection;

use super::*;
use crate::shell::Shell;
use crate::{keys, press_keys, sample};

struct Bench<'a> {
    model: Entity<Model>,
    shell: Entity<Shell>,
    cx: &'a mut VisualTestContext,
}

fn bench(cx: &mut TestAppContext, state: Hidegit) -> Bench<'_> {
    cx.update(|cx| {
        crate::init(cx);
        keys::bind(&Keymap::default(), cx);
    });
    let model = cx.new(|cx| Model::fixed(state, cx));
    let (shell, cx) = cx.add_window_view({
        let model = model.clone();
        |window, cx| Shell::new(model, window, cx)
    });
    cx.run_until_parked();
    Bench { model, shell, cx }
}

impl Bench<'_> {
    fn last(&mut self) -> Message {
        let sent = self
            .model
            .read_with(self.cx, |model, _| model.sent().last().cloned());
        sent.expect("nothing was sent")
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector);
        let place = bounds.unwrap_or_else(|| panic!("{selector} is not drawn"));
        self.cx.simulate_click(place.center(), Modifiers::default());
        self.cx.run_until_parked();
    }

    fn draws(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    /// Everything a screen reader gets.
    fn heard(&mut self) -> String {
        self.cx.simulate_accessibility_activation();
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
        let tree = self.cx.update(|window, _| window.debug_a11y_tree_json());
        tree.expect("there is a tree")
    }
}

#[gpui::test]
fn the_overview_has_a_row_for_each_and_goes_there(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::workspace());
    assert!(bench.draws("workspace") && !bench.draws("what-next"));
    let heard = bench.heard();
    for said in [
        "8 repositories",
        "3 with changes",
        "2 to push",
        "1 to pull",
        "api, feature/login, 3 files, 2 to push",
        "app, main, None, 4 to pull",
        "infra, Rebasing, 1 file, Up to date",
        "tools, Belongs to another user",
        "worker, Reading…",
    ] {
        assert!(heard.contains(said), "“{said}” is not in {heard}");
    }
    // The one around the others is in the bar.
    assert!(!bench.draws("workspace-member-0"));
    bench.click("workspace-member-1");
    assert!(matches!(bench.last(), Message::OpenRepository(path) if path.ends_with("api")));
}

#[gpui::test]
fn it_is_there_whatever_the_outer_one_has_to_commit(cx: &mut TestAppContext) {
    let mut state = sample::workspace();
    let changes = sample::changed().app.repos[0].status.clone();
    assert!(!changes.is_clean());
    state.app.repos[0].status = changes;
    let mut bench = bench(cx, state);
    assert!(bench.draws("workspace") && !bench.draws("commit-summary"));

    // Its own changes are the second of three.
    bench.click("view-1");
    let last = bench.last();
    let shown = RepoMessage::Selected(Selection::WorkingDirectory);
    assert_eq!(
        format!("{last:?}"),
        format!("{:?}", Message::Repo(0, shown))
    );
}

#[gpui::test]
fn a_part_of_the_line_narrows_the_table(cx: &mut TestAppContext) {
    let mut state = sample::workspace();
    let _ = state.update(WorkspaceMessage::Filtered(Some(Need::Pull)).into());
    let mut bench = bench(cx, state);
    // Only `app` has something to pull.
    let rows = (0..9).map(|at| format!("workspace-member-{at}"));
    let drawn = rows.filter(|row| bench.draws(row.clone().leak())).count();
    assert_eq!((drawn, bench.draws("workspace-member-2")), (1, true));
    bench.click("workspace-need-0");
    assert!(format!("{:?}", bench.last()).contains("Filtered(Some(Commit))"));
}

#[gpui::test]
fn a_round_can_be_begun_and_stopped_and_says_what_came_of_it(cx: &mut TestAppContext) {
    let mut before = bench(cx, sample::workspace());
    before.click("workspace-pull-all");
    assert!(format!("{:?}", before.last()).contains("Begun(Pull)"));

    let mut during = bench(cx, sample::workspace_round(false));
    let heard = during.heard();
    for said in ["Pulling: 2 of 7", "Receiving objects 420/1000", "Waiting"] {
        assert!(heard.contains(said), "“{said}” is not in {heard}");
    }
    assert!(!during.draws("workspace-pull-all"));
    during.click("workspace-cancel");
    assert!(format!("{:?}", during.last()).contains("Stopped"));

    let mut after = bench(cx, sample::workspace_round(true));
    let heard = after.heard();
    for said in [
        "1 pulled · 4 left as they were · 1 failed",
        "Left as it was: 3 files are not committed",
        "Pulled 4 commits",
    ] {
        assert!(heard.contains(said), "“{said}” is not in {heard}");
    }
    // What is up to date says so in its column.
    assert!(!after.draws("workspace-note-3") && after.draws("workspace-note-8"));
    after.click("workspace-dismiss");
    assert!(format!("{:?}", after.last()).contains("Dismissed"));
}

#[gpui::test]
fn three_views_fit_the_narrowest_column_in_both_languages(cx: &mut TestAppContext) {
    use hidegit_app::i18n::Catalogue;
    use hidegit_app::layout::Layout;

    for language in ["en", "pt-BR"] {
        for width in [160., 230., 260., 290., 300.] {
            let mut state = sample::workspace();
            state.app.text = Catalogue::for_locale(language);
            state.app.repos[0].status = sample::changed().app.repos[0].status.clone();
            state.app.layout = Layout::restore(width, 300.);
            let bench = bench(cx, state);
            let column = bench.cx.debug_bounds("column").unwrap();
            let mut end = column.left();
            for view in ["view-0", "view-1", "view-2"] {
                let view = bench.cx.debug_bounds(view).unwrap();
                assert!(view.left() >= end, "{language} at {width}");
                end = view.right();
            }
            assert!(end < column.right(), "{language} at {width}");
        }
    }
}

#[gpui::test]
fn one_that_is_not_a_workspace_looks_as_before(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    assert!(!bench.draws("workspace") && bench.draws("what-next"));
}

#[gpui::test]
fn the_list_has_the_members_and_finds_them(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::workspace());
    let bar = bench
        .shell
        .read_with(bench.cx, |shell, _| shell.bar().clone());
    bar.update_in(bench.cx, |bar, window, cx| {
        bar.open_repositories(window, cx)
    });
    bench.cx.run_until_parked();
    // A heading, the outer one, eight members, a heading and two recent ones.
    assert!(bench.draws("picker-row-9"));
    bench.cx.simulate_input("site sea");
    press_keys(bench.cx, "enter");
    let last = bench.last();
    assert!(
        matches!(&last, Message::OpenRepository(path) if path.ends_with("site-search")),
        "{last:?}"
    );
}

#[gpui::test]
fn those_that_are_not_there_yet_say_where_they_come_from(cx: &mut TestAppContext) {
    let mut during = bench(cx, sample::arriving());
    let heard = during.heard();
    for said in [
        "Getting: 2 of 4",
        "https://example.invalid/team/docs.git",
        "The first commit is yours to make",
        "asks for a password",
        "sets one up.",
    ] {
        assert!(heard.contains(said), "“{said}” is not in {heard}");
    }
    assert!(!during.draws("coming-bring-1"), "one round at a time");
    during.click("first-commit");
    assert!(format!("{:?}", during.last()).contains("WorkingDirectory"));

    let mut state = sample::arriving();
    let workspace = &mut state.app.workspaces[0];
    workspace.coming.remove(0);
    workspace.coming[1].step = None;
    let mut after = bench(cx, state);
    after.click("coming-bring-0");
    let sent = format!("{:?}", after.last());
    assert!(sent.contains("Brought") && sent.contains("docs"), "{sent}");
    // And adding more to it.
    let mut quiet = bench(cx, sample::workspace());
    quiet.click("workspace-add");
    assert!(format!("{:?}", quiet.last()).contains("Asked { is_new: false }"));
}

#[gpui::test]
fn the_dialog_takes_addresses_and_says_what_becomes_of_a_folder(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::gathering());
    let heard = bench.heard();
    // A folder is written the way the system writes it, and what is heard is JSON.
    let at = |name: &str| {
        let path = std::path::Path::new("/work").join(name);
        path.display().to_string().replace('\\', r"\\")
    };
    for said in [
        format!("{} stays as it is", at("app")),
        "Not committed there: 3. Commits not pushed: 2".to_owned(),
        format!("{} is moved here with everything in it", at("infra")),
    ] {
        assert!(heard.contains(&said), "“{said}” is not in {heard}");
    }
    assert!(!bench.draws("gather-move-2"), "it has other worktrees");
    bench.click("gather-move-1");
    assert!(format!("{:?}", bench.last()).contains("Moved(1, true)"));
    bench.click("layer-confirm");
    assert!(format!("{:?}", bench.last()).contains("Accepted"));
    press_keys(bench.cx, "escape");
    assert!(format!("{:?}", bench.last()).contains("Dismissed"));
}

#[gpui::test]
fn what_the_list_has_is_offered_with_its_address(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::missing());
    let heard = bench.heard();
    for said in [
        "3 repositories of workspace.toml are not here",
        "“../infra”: not a folder of this workspace",
        "“tools”: not an address of a server",
        "git@git.example.invalid:team/docs.git, branch next",
    ] {
        assert!(heard.contains(said), "“{said}” is not in {heard}");
    }
    assert!(!bench.draws("coming-forget-0"), "it would be back");
    // Nothing is there that these would be about.
    assert!(!heard.contains("Fetched") && !bench.draws("workspace-fetch-all"));
    bench.click("coming-bring-1");
    let sent = format!("{:?}", bench.last());
    assert!(
        sent.contains("Brought") && sent.contains("team/app.git"),
        "{sent}"
    );
    assert!(!bench.draws("list-all"), "one round at a time");
    let mut again = self::bench(cx, sample::missing());
    again.click("list-all");
    assert!(format!("{:?}", again.last()).contains("AllAsked"));
}

#[gpui::test]
fn every_address_is_shown_before_all_are_cloned(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::cloning());
    let heard = bench.heard();
    for said in [
        "Clone 3 repositories?",
        "https://git.example.invalid/team/api.git",
    ] {
        assert!(heard.contains(said), "“{said}” is not in {heard}");
    }
    bench.click("layer-confirm");
    assert!(format!("{:?}", bench.last()).contains("AllAccepted"));
    let mut bench = self::bench(cx, sample::cloning());
    press_keys(bench.cx, "escape");
    assert!(format!("{:?}", bench.last()).contains("AllDismissed"));
}

#[gpui::test]
fn saving_the_list_is_offered_until_all_are_in_it(cx: &mut TestAppContext) {
    let mut state = sample::workspace();
    let mut bench = bench(cx, sample::workspace());
    bench.click("list-save");
    assert!(format!("{:?}", bench.last()).contains("ListAsked"));

    let workspace = &mut state.app.workspaces[0];
    let paths = workspace.members.iter();
    let paths = paths.map(|one| {
        format!(
            "[[repository]]\npath = '{}'\n",
            workspace.name_of(&one.path)
        )
    });
    let said: String = paths.collect();
    workspace.list = hidegit_core::listed::List::parse(&said);
    assert!(!self::bench(cx, state).draws("list-save"));
}

#[gpui::test]
fn those_on_one_branch_are_listed_with_what_is_changed_in_each(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::task());
    let heard = bench.heard();
    for said in [
        "3 repositories on this branch",
        "src/session.rs, changed, goes into the commit",
        "package.json, changed, stays out of the commit",
        "#31, ",
        "Commit in 2 repositories…",
    ] {
        assert!(heard.contains(said), "“{said}” is not in {heard}");
    }
    bench.click("task-file-1");
    assert!(bench.draws("task-file-close") && !bench.draws("workspace"));
    bench.click("task-file-close");
    assert!(bench.draws("workspace"));

    bench.click("task-member-0");
    assert!(bench.heard().contains("Commit in 1 repository…"));
    bench.click("task-commit");
    assert!(
        bench
            .heard()
            .contains("Only what is staged, 1 file: src/screens/login.tsx")
    );
    press_keys(bench.cx, "escape");
    assert!(format!("{:?}", bench.last()).contains("CommitDismissed"));
}

#[gpui::test]
fn beginning_a_task_says_what_is_in_the_way_of_each(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::task_start());
    let heard = bench.heard();
    for said in [
        "It has this branch, and goes to it",
        "12 files are not committed, and go along",
        "An operation in it is not finished",
    ] {
        assert!(heard.contains(said), "“{said}” is not in {heard}");
    }
    assert!(!bench.draws("task-join-3"), "it cannot go anywhere");
    assert!(!bench.draws("task-base-0"), "it is not made");
    bench.click("task-base-1");
    // A press got through to it before too, while the dialog was painted over it.
    let list = bench.cx.debug_bounds("picker").expect("the list is open");
    let quads = bench.cx.update(|window, _| window.painted_quads());
    let scale = bench.cx.update(|window, _| window.scale_factor());
    let is_list = |quad: &&gpui::Quad| quad.bounds.origin == list.origin.scale(scale);
    let of_list = quads.iter().filter(is_list).map(|quad| quad.order).min();
    let dialog = quads.iter().filter(|quad| {
        let size = quad.bounds.size;
        size.width > list.size.width.scale(scale) && size.height > list.size.height.scale(scale)
    });
    let of_dialog = dialog.map(|quad| quad.order).max();
    assert!(of_list > of_dialog, "{of_list:?} is below {of_dialog:?}");
    bench.click("picker-row-1");
    assert!(format!("{:?}", bench.last()).contains("Based(1, \"origin/next\")"));
    assert!(bench.heard().contains("from origin/next"));
    bench.click("layer-confirm");
    assert!(format!("{:?}", bench.last()).contains("StartAccepted"));
}

#[gpui::test]
fn without_a_task_one_can_be_begun(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::workspace());
    bench.click("task-start");
    assert!(format!("{:?}", bench.last()).contains("StartAsked"));
}

#[gpui::test]
fn the_pull_requests_of_a_task_say_where_each_is(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::task_pulls());
    let heard = bench.heard();
    for said in [
        "1 commit is not pushed, and would not be in it",
        "GitHub says: Resource not accessible by integration",
        "#31 is open already",
        "422: Validation failed",
        "Open 2 pull requests",
    ] {
        assert!(heard.contains(said), "“{said}” is not in {heard}");
    }
    assert!(!bench.draws("pulls-join-1"), "hideGit may not");
    bench.click("pulls-page-1");
    assert!(format!("{:?}", bench.last()).contains("PageOpened(1)"));
    bench.click("pulls-join-0");
    assert!(bench.heard().contains("Open 1 pull request"));
    bench.click("pulls-linked");
    assert!(format!("{:?}", bench.last()).contains("Linked(false)"));

    let mut signed_out = sample::task_pulls();
    signed_out.app.forge.identity = None;
    let mut away = self::bench(cx, signed_out);
    assert!(away.heard().contains("You are not signed in to GitHub"));
    press_keys(away.cx, "escape");
    assert!(format!("{:?}", away.last()).contains("Dismissed"));
}

/// The node of what is called `label`, as a screen reader gets it.
fn node(bench: &mut Bench<'_>, label: &str) -> String {
    let heard = bench.heard();
    let at = heard.find(&format!("\"label\": \"{label}\"")).expect(label);
    let start = heard[..at].rfind('{').unwrap();
    let end = heard[at..].find('}').unwrap();
    heard[start..at + end].to_owned()
}

#[gpui::test]
fn a_button_that_is_off_cannot_be_pressed_and_what_is_missing_is_said(cx: &mut TestAppContext) {
    let mut off = bench(cx, sample::gathering_nothing());
    let create = node(&mut off, "Create");
    // GPUI prints what can be done with it, and not that it is marked as off.
    assert!(!create.contains("Click"), "{create}");
    assert!(off.heard().contains("Add at least one repository."));
    let mut on = bench(cx, sample::gathering());
    let create = node(&mut on, "Create");
    assert!(create.contains("Click"), "{create}");
    assert!(!on.draws("dialog-lacks"));
}

#[gpui::test]
fn pressing_overview_again_leaves_the_file_of_a_task(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::task_file());
    bench.click("view-0");
    let sent = bench
        .model
        .read_with(bench.cx, |model, _| format!("{:?}", model.sent()));
    assert!(sent.contains("FileClosed"), "{sent}");
}

#[gpui::test]
fn the_view_that_is_chosen_is_the_way_back_from_what_is_over_it(cx: &mut TestAppContext) {
    let mut state = sample::changed();
    state.app.repos[0].selection = Some(Selection::WorkingDirectory);
    let mut bench = bench(cx, state);
    let _ = bench.model.update(bench.cx, |model, cx| {
        cx.notify();
        model.sent().len()
    });
    bench.click("view-0");
    let last = format!("{:?}", bench.last());
    assert!(last.contains("Selected(WorkingDirectory)"), "{last}");
}

#[gpui::test]
fn a_row_says_which_repository_it_is_in_the_smallest_window(cx: &mut TestAppContext) {
    use hidegit_app::i18n::Catalogue;
    use hidegit_app::layout::Layout;

    for language in ["en", "pt-BR"] {
        for (width, column) in [(900., 300.), (900., 520.), (1040., 300.), (1040., 520.)] {
            let mut state = sample::workspace();
            state.app.text = Catalogue::for_locale(language);
            state.app.layout = Layout::restore(column, 300.);
            let bench = bench(cx, state);
            bench.cx.simulate_resize(gpui::size(px(width), px(560.)));
            bench.cx.run_until_parked();
            let case = format!("{language}, {width} with {column}");
            let row = bench.cx.debug_bounds("workspace-member-1").unwrap();
            assert!(row.right() <= px(width), "{case}: {row:?}");
            let name = bench.cx.debug_bounds("workspace-name-1").unwrap();
            assert!(name.size.width >= px(100.), "{case}: {name:?}");
        }
    }
}

#[test]
fn a_column_leaves_before_the_name_does() {
    let all = Columns::within(PAGE);
    assert_eq!(
        (all.branch, all.has_remote, all.has_fetched),
        (BRANCH, true, true)
    );
    for room in 300..860 {
        #[allow(clippy::cast_precision_loss)]
        let room = room as f32;
        let columns = Columns::within(room);
        let name = room - AROUND - 2. * GAP - columns.together();
        assert!(
            name >= NAME_LEAST || columns.branch <= BRANCH_LEAST,
            "{room}"
        );
        assert!(columns.has_remote || !columns.has_fetched, "{room}");
    }
}

#[gpui::test]
fn the_buttons_of_a_task_stay_in_the_narrowest_column(cx: &mut TestAppContext) {
    use hidegit_app::i18n::Catalogue;
    use hidegit_app::layout::Layout;

    for language in ["en", "pt-BR"] {
        for width in [160., 200., 235., 300.] {
            let mut state = sample::task();
            state.app.text = Catalogue::for_locale(language);
            state.app.layout = Layout::restore(width, 300.);
            let bench = bench(cx, state);
            for button in ["task-commit", "task-push", "task-pulls"] {
                let button = bench.cx.debug_bounds(button).unwrap();
                assert!(
                    button.right() < px(width),
                    "{language}, {width}: {button:?}"
                );
            }
        }
    }
}

#[gpui::test]
fn the_arrows_go_through_the_files_of_a_task_and_escape_leaves_them(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::task());
    let open = |bench: &mut Bench<'_>| {
        bench.model.read_with(bench.cx, |model, _| {
            let open = model.state().app.overview()?.doing.open.as_ref()?;
            Some(open.file.display().to_string())
        })
    };
    press_keys(bench.cx, "down");
    assert_eq!(open(&mut bench).as_deref(), Some("src/session.rs"));
    // Over the name of the next repository, and no further than the last.
    press_keys(bench.cx, "down down down");
    assert_eq!(open(&mut bench).as_deref(), Some("package.json"));
    press_keys(bench.cx, "down down down");
    assert_eq!(open(&mut bench).as_deref(), Some("src/screens/login.tsx"));
    press_keys(bench.cx, "up");
    assert_eq!(open(&mut bench).as_deref(), Some("package.json"));
    press_keys(bench.cx, "escape");
    assert!(bench.draws("workspace"));
}

#[gpui::test]
fn a_row_that_tab_goes_to_comes_into_view(cx: &mut TestAppContext) {
    let bench = bench(cx, sample::workspace());
    bench.cx.simulate_resize(gpui::size(px(900.), px(360.)));
    bench.cx.run_until_parked();
    let end = |cx: &mut VisualTestContext| cx.debug_bounds("workspace-member-8").unwrap().bottom();
    assert!(end(bench.cx) > px(360.));
    let mut is_in_view = false;
    for _ in 0..40 {
        press_keys(bench.cx, "tab");
        is_in_view |= end(bench.cx) <= px(360.);
    }
    assert!(is_in_view);
}

#[gpui::test]
fn tab_brings_the_rows_of_a_dialog_into_view(cx: &mut TestAppContext) {
    for (state, list, last) in [
        (sample::task_start(), "task-rows", "task-join-7"),
        (sample::task_pulls(), "pulls-rows", "pulls-join-3"),
        (sample::gathering(), "gather-members", "gather-remove-3"),
    ] {
        let bench = bench(cx, state);
        bench.cx.simulate_resize(gpui::size(px(900.), px(420.)));
        bench.cx.run_until_parked();
        let end = |cx: &mut VisualTestContext, what| {
            let bounds = cx.debug_bounds(what);
            bounds
                .unwrap_or_else(|| panic!("{what} is not drawn"))
                .bottom()
        };
        let list = end(bench.cx, list);
        assert!(end(bench.cx, last) > list, "{last} is in view already");
        let mut is_in_view = false;
        for _ in 0..30 {
            press_keys(bench.cx, "tab");
            is_in_view |= end(bench.cx, last) <= list;
        }
        assert!(is_in_view, "{last}");
    }
}

#[gpui::test]
fn a_long_branch_to_start_from_leaves_room_for_the_name(cx: &mut TestAppContext) {
    let mut state = sample::task_start();
    let rows = &mut state.app.starting.as_mut().unwrap().rows;
    rows[1].base = Some(format!("origin/{}", "a-long-name-".repeat(12)));
    let bench = bench(cx, state);
    let mut wide = |what| bench.cx.debug_bounds(what).unwrap().size.width;
    let (line, base) = (wide("task-start-line-1"), wide("task-base-1"));
    assert!(
        base > line * 0.5 && base < line * 0.7,
        "{base:?} of {line:?}"
    );
}

#[gpui::test]
fn with_nothing_marked_the_buttons_of_a_task_say_what_is_missing(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::task());
    assert!(!bench.draws("task-lacks"));
    for member in ["task-member-0", "task-member-1", "task-member-2"] {
        bench.click(member);
    }
    let heard = bench.heard();
    assert!(heard.contains("Nothing to commit") && heard.contains("Mark at least one repository."));
    assert!(!node(&mut bench, "Pull requests…").contains("Click"));

    let mut pulls = self::bench(cx, sample::task_pulls());
    pulls.click("pulls-join-0");
    pulls.click("pulls-join-3");
    let heard = pulls.heard();
    assert!(
        heard.contains("\"Open pull requests\"") && !heard.contains("Open 0"),
        "{heard}"
    );
    assert!(heard.contains("Mark at least one repository."));
}

#[gpui::test]
fn the_words_beside_a_checkbox_do_what_it_does(cx: &mut TestAppContext) {
    let mut start = bench(cx, sample::task_start());
    start.click("task-start-name-1");
    assert!(format!("{:?}", start.last()).contains("Joined(1, false)"));
    let before = format!("{:?}", start.last());
    start.click("task-start-name-3");
    assert_eq!(
        format!("{:?}", start.last()),
        before,
        "it cannot go anywhere"
    );

    let mut pulls = self::bench(cx, sample::task_pulls());
    pulls.click("pulls-name-0");
    assert!(format!("{:?}", pulls.last()).contains("Joined(0, false)"));

    let mut task = self::bench(cx, sample::task());
    task.click("task-sign-off-words");
    assert!(format!("{:?}", task.last()).contains("SignOffToggled(true)"));
}

#[gpui::test]
fn the_menu_of_a_task_is_below_its_button(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::task());
    let button = bench.cx.debug_bounds("task-more").unwrap();
    bench.click("task-more");
    let menu = bench.cx.debug_bounds("menu").expect("the menu is open");
    assert!(menu.top() >= button.bottom(), "{menu:?} is over {button:?}");
    assert!(bench.heard().contains("Start another task…"));
}

#[gpui::test]
fn the_mark_of_a_pull_request_that_is_open_is_about_the_links(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::task_pulls());
    assert!(
        bench
            .heard()
            .contains("#31 is open already, and its text gets the links")
    );
    bench.click("pulls-join-2");
    let heard = bench.heard();
    assert!(heard.contains("#31 is open already, and stays out of the links"));
    assert!(heard.contains("Open 2 pull requests"), "{heard}");
    bench.click("pulls-linked");
    assert!(!bench.draws("pulls-join-2"), "it decides nothing");
}

#[gpui::test]
fn there_is_nothing_to_choose_from_before_it_is_read(cx: &mut TestAppContext) {
    let mut state = sample::task_start();
    let row = &mut state.app.starting.as_mut().unwrap().rows[1];
    (row.base, row.bases) = (None, None);
    let mut bench = bench(cx, state);
    assert!(!bench.draws("task-base-1") && bench.draws("task-base-2"));
}
