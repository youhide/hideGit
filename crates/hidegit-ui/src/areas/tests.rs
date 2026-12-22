//! The headings, the button and what it opens.

use gpui::{Modifiers, TestAppContext, VisualTestContext};
use hidegit_app::Hidegit;
use hidegit_app::keymap::Keymap;

use gpui::point;

use super::*;
use crate::shell::Shell;
use crate::{keys, press_keys, sample};

fn bench(cx: &mut TestAppContext, state: Hidegit) -> (Entity<Model>, &mut VisualTestContext) {
    cx.update(|cx| {
        crate::init(cx);
        keys::bind(&Keymap::default(), cx);
    });
    let model = cx.new(|cx| Model::fixed(state, cx));
    let (_, cx) = cx.add_window_view({
        let model = model.clone();
        |window, cx| Shell::new(model, window, cx)
    });
    cx.run_until_parked();
    (model, cx)
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let place = cx.debug_bounds(selector);
    let place = place.unwrap_or_else(|| panic!("{selector} is not drawn"));
    cx.simulate_click(place.center(), Modifiers::default());
    cx.run_until_parked();
}

fn last(model: &Entity<Model>, cx: &mut VisualTestContext) -> String {
    model.read_with(cx, |model, _| format!("{:?}", model.sent().last()))
}

#[gpui::test]
fn the_heading_of_an_area_stages_what_is_below_it(cx: &mut TestAppContext) {
    let (model, cx) = bench(cx, sample::monorepo());
    // `apps/web` with two files, `packages/api` with two.
    assert!(cx.debug_bounds("change-area-0").is_some());
    let row = cx.debug_bounds("change-area-3").unwrap();
    let tick = point(row.left() + px(20.), row.center().y);
    cx.simulate_click(tick, Modifiers::default());
    cx.run_until_parked();
    let sent = last(&model, cx);
    assert!(
        sent.contains("StageRequested") && sent.contains("token.ts"),
        "{sent}"
    );
    assert!(
        !sent.contains("login.ts") && !sent.contains("nav.ts"),
        "{sent}"
    );
}

#[gpui::test]
fn the_button_narrows_each_view_on_its_own(cx: &mut TestAppContext) {
    let (model, cx) = bench(cx, sample::monorepo());
    click(cx, "changes-area");
    cx.simulate_input("api");
    press_keys(cx, "enter");
    let sent = last(&model, cx);
    assert!(
        sent.contains("ChangesNarrowed(Some(\"packages/api\"))"),
        "{sent}"
    );
    assert!(cx.debug_bounds("picker").is_none(), "it closed");
}

#[gpui::test]
fn in_the_history_every_area_is_offered(cx: &mut TestAppContext) {
    let (model, cx) = bench(cx, sample::area_history(true));
    // No lanes, and the commits of the area only.
    assert!(cx.debug_bounds("commit-1").is_some());
    click(cx, "history-area");
    cx.simulate_input("admin");
    press_keys(cx, "enter");
    let sent = last(&model, cx);
    assert!(
        sent.contains("HistoryNarrowed(Some(\"apps/admin\"))"),
        "{sent}"
    );
}

#[gpui::test]
fn a_repository_that_is_one_thing_looks_as_before(cx: &mut TestAppContext) {
    let (_, cx) = bench(cx, sample::changed());
    for absent in ["changes-area", "change-area-0"] {
        assert!(cx.debug_bounds(absent).is_none(), "{absent}");
    }
}
