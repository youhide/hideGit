//! The overview, and the list in the bar.

use gpui::{Modifiers, TestAppContext, VisualTestContext};
use hidegit_app::Hidegit;
use hidegit_app::keymap::Keymap;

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
    assert!(bench.draws("workspace"));
    let heard = bench.heard();
    for said in [
        "8 repositories · 3 with changes · 2 to push · 1 to pull",
        "api, feature/login, 3 files, 2 to push",
        "app, main, None, 4 to pull",
        "infra, Rebasing, 1 file, Up to date",
        "tools, Belongs to another user",
        "worker, Reading…",
    ] {
        assert!(heard.contains(said), "“{said}” is not in {heard}");
    }
    let api = bench.cx.debug_bounds("workspace-member-0").unwrap();
    bench.cx.simulate_click(api.center(), Modifiers::default());
    bench.cx.run_until_parked();
    assert!(matches!(bench.last(), Message::OpenRepository(path) if path.ends_with("api")));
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
