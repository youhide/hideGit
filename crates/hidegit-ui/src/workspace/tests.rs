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
