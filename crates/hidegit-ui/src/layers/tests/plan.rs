//! The rebase plan, by keyboard and by dragging.

use hidegit_app::state::RebaseEditor;
use hidegit_core::ops::{RebaseAction, RebasePreview};

use super::*;

impl Bench<'_> {
    fn planned<T>(&mut self, read: impl FnOnce(&RebaseEditor) -> T) -> T {
        self.app(|app| read(app.repos[0].plan.as_ref().expect("a plan is up")))
    }

    fn order(&mut self) -> Vec<String> {
        self.planned(|plan| plan.steps.iter().map(|s| s.commit.id.short(40)).collect())
    }

    fn action(&mut self, at: usize) -> RebaseAction {
        self.planned(|plan| plan.steps[at].action)
    }

    fn typed(&mut self, at: usize) -> String {
        self.planned(|plan| plan.steps[at].message.clone().unwrap_or_default())
    }
}

#[gpui::test]
fn the_letters_of_gits_todo_choose_what_happens(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::planning());
    bench.send(Message::Repo(0, RepoMessage::PlanRowSelected(0)));
    for (key, action) in [
        ("e", RebaseAction::Edit),
        ("s", RebaseAction::Squash),
        ("f", RebaseAction::Fixup),
        ("d", RebaseAction::Drop),
        ("shift-p", RebaseAction::Pick),
    ] {
        bench.keys(key);
        assert_eq!(bench.action(0), action);
    }
    bench.keys("down down up e");
    assert_eq!(bench.action(1), RebaseAction::Edit);
}

#[gpui::test]
fn the_actions_stay_under_the_pointer(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::planning());
    bench.send(Message::Repo(0, RepoMessage::PlanRowSelected(0)));
    let mut seen = Vec::new();
    for key in ["p", "r"] {
        bench.keys(key);
        seen.push((bench.at("plan-action-1"), bench.at("plan-row-1")));
    }
    assert_eq!(bench.action(0), RebaseAction::Reword);
    assert_eq!(seen[0], seen[1]);
}

#[gpui::test]
fn a_commit_is_moved_by_keyboard(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::planning());
    bench.send(Message::Repo(0, RepoMessage::PlanRowSelected(0)));
    let mut expected = bench.order();
    bench.keys("secondary-down secondary-down secondary-up");
    expected.swap(0, 1);
    assert_eq!(bench.order(), expected);
    bench.click("plan-up");
    expected.swap(0, 1);
    assert_eq!(bench.order(), expected);
    // Nowhere further to go.
    bench.click("plan-up");
    assert_eq!(bench.order(), expected);
}

#[gpui::test]
fn a_commit_is_dragged_to_where_it_is_let_go(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::planning());
    let mut expected = bench.order();
    let none = Modifiers::default();
    let left = gpui::MouseButton::Left;
    let (from, over, to) = (
        bench.at("plan-row-0"),
        bench.at("plan-row-2"),
        bench.at("plan-row-4"),
    );
    bench.cx.simulate_mouse_down(from, left, none);
    bench.cx.simulate_mouse_move(over, left, none);
    bench.cx.simulate_mouse_move(to, left, none);
    bench.cx.run_until_parked();
    let moved = expected.remove(0);
    expected.insert(4, moved);
    assert_eq!(bench.order(), expected, "it moves as it is dragged");

    bench.cx.simulate_mouse_up(to, left, none);
    bench.cx.simulate_mouse_move(over, None, none);
    bench.cx.run_until_parked();
    assert_eq!(bench.order(), expected);
    assert_eq!(
        bench.planned(|plan| (plan.selected, plan.dragging)),
        (4, None)
    );
}

#[gpui::test]
fn a_row_is_pressed_anywhere_along_it(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::planning());
    let card = bench.cx.debug_bounds("layer-card").unwrap();
    let row = bench.at("plan-row-1");
    let end = point(card.right() - px(30.), row.y);
    bench.cx.simulate_click(end, Modifiers::default());
    bench.cx.run_until_parked();
    assert_eq!(bench.planned(|plan| plan.selected), 1);
}

#[gpui::test]
fn a_drag_let_go_outside_the_window_is_over(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::planning());
    let before = bench.order();
    let none = Modifiers::default();
    let (from, to) = (bench.at("plan-row-0"), bench.at("plan-row-3"));
    bench
        .cx
        .simulate_mouse_down(from, gpui::MouseButton::Left, none);
    bench.cx.simulate_mouse_move(to, None, none);
    bench.cx.run_until_parked();
    assert_eq!(bench.order(), before);
    assert_eq!(bench.planned(|plan| plan.dragging), None);
}

#[gpui::test]
fn a_reword_is_typed_right_away_and_escape_goes_back_to_the_list(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::planning());
    bench.send(Message::Repo(0, RepoMessage::PlanRowSelected(0)));
    assert!(!bench.drawn("plan-message"));
    let was = bench.planned(|plan| plan.steps[0].commit.message());
    bench.keys("r");
    assert_eq!(bench.typed(0), was, "it starts from what there is");
    // Letters that would each do something in the list.
    bench.cx.simulate_input(" speed");
    assert_eq!(bench.typed(0), format!("{was} speed"));
    assert_eq!(bench.action(0), RebaseAction::Reword);

    bench.keys("escape");
    assert!(bench.drawn("plan-message"), "the plan is still up");
    bench.keys("secondary-down");
    assert_eq!(bench.typed(1), format!("{was} speed"));
    // Enter goes back in, and the message is still that commit's.
    bench.keys("enter");
    bench.cx.simulate_input("!");
    assert_eq!(bench.typed(1), format!("{was} speed!"));

    bench.keys("escape p");
    assert!(!bench.drawn("plan-message"));
    // Nothing is lost by changing one's mind twice.
    bench.keys("r");
    assert_eq!(bench.typed(1), format!("{was} speed!"));
}

#[gpui::test]
fn going_over_a_reword_does_not_go_into_it(cx: &mut TestAppContext) {
    // The sample rewords the third commit.
    let mut bench = bench(cx, sample::planning());
    bench.send(Message::Repo(0, RepoMessage::PlanRowSelected(1)));
    bench.keys("down");
    assert!(bench.drawn("plan-message"));
    bench.keys("down e");
    assert_eq!(bench.action(3), RebaseAction::Edit);
}

#[gpui::test]
fn the_plan_runs_only_when_git_would_take_it(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::planning());
    let started = |bench: &mut Bench<'_>| {
        bench
            .sent()
            .iter()
            .any(|m| matches!(m, Message::Repo(0, RepoMessage::PlanStarted)))
    };
    bench.send(Message::Repo(0, RepoMessage::PlanRowSelected(0)));
    bench.keys("s");
    bench.click("layer-confirm");
    assert!(!started(&mut bench));
    bench.keys("secondary-enter");
    assert!(bench.drawn("layer"), "refused, and still there");

    // From the message too.
    bench.keys("r secondary-enter");
    assert!(started(&mut bench));
    // It is looked up first what the rebase would replace, and no task runs here.
    let found = Box::new(Ok(Vec::new()));
    let looked = RepoMessage::OverwritesFound(found, Box::new(RepoMessage::PlanStarted));
    bench.send(Message::Repo(0, looked));
    bench.send(Message::Repo(
        0,
        RepoMessage::Allowed(Box::new(RepoMessage::PlanStarted)),
    ));
    assert!(!bench.drawn("layer"));
    assert_eq!(bench.app(|app| app.repos[0].rewords.len()), 2);
}

#[gpui::test]
fn closing_the_plan_runs_nothing(cx: &mut TestAppContext) {
    let mut by_key = bench(cx, sample::planning());
    by_key.keys("escape");
    assert!(!by_key.drawn("layer"));
    let mut by_button = bench(cx, sample::planning());
    by_button.click("layer-cancel");
    assert!(!by_button.drawn("layer"));
    assert!(by_button.app(|app| app.repos[0].rewords.is_empty()));
}

#[gpui::test]
fn nothing_behind_the_plan_is_reached(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::planning());
    let before = bench.sent().len();
    bench.keys("space j k secondary-shift-u secondary-p secondary-f tab");
    let sent = bench.sent().split_off(before);
    assert!(sent.is_empty(), "{sent:?}");
}

#[gpui::test]
fn a_long_plan_keeps_the_selected_commit_in_view(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::history(400));
    let commits = bench.app(|app| app.repos[0].graph.commits.clone());
    let preview = RebasePreview { commits, merges: 0 };
    let loaded = RepoMessage::RebasePlanLoaded(Box::new(Ok(("main".to_owned(), preview))));
    bench.send(Message::Repo(0, loaded));
    assert!(!bench.drawn("plan-row-60"));
    for _ in 0..60 {
        bench.keys("down");
    }
    let row = bench.cx.debug_bounds("plan-row-60").expect("it is drawn");
    let card = bench.cx.debug_bounds("layer-card").unwrap();
    assert!(row.bottom() < card.bottom() && row.top() > card.top());
}

/// A button that can go no further is off, and the keyboard once went with it to
/// the window behind the plan.
#[gpui::test]
fn the_buttons_of_the_plan_are_pressed_by_keyboard(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::planning());
    bench.send(Message::Repo(0, RepoMessage::PlanRowSelected(0)));
    let first = bench.order();
    let last = first.len() - 1;
    // The six things to do, then up, then down.
    bench.keys("tab tab tab space");
    assert_eq!(bench.action(0), RebaseAction::Edit);
    bench.keys("tab tab tab tab");
    for _ in 0..last {
        bench.keys("space");
    }
    assert_eq!(bench.planned(|plan| plan.selected), last);
    assert_eq!(bench.order()[last], first[0]);
    // Down is off now. Still in the plan: Tab begins again at the first one.
    bench.keys("tab space");
    assert_eq!(bench.action(last), RebaseAction::Pick);
    bench.keys("up");
    assert_eq!(bench.planned(|plan| plan.selected), last - 1);
    bench.keys("escape");
    assert!(!bench.drawn("layer-card"));
}
