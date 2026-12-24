//! The history, driven by the pointer.

use gpui::{Modifiers, ScrollDelta, TestAppContext, TouchPhase, VisualTestContext, point};
use hidegit_app::Hidegit;
use hidegit_app::layout::Layout;
use hidegit_app::state::GraphView;

use super::*;
use crate::sample;
use crate::shell::Shell;

struct Bench<'a> {
    model: Entity<Model>,
    cx: &'a mut VisualTestContext,
}

fn bench(cx: &mut TestAppContext, state: Hidegit) -> Bench<'_> {
    cx.update(crate::init);
    let model = cx.new(|cx| Model::fixed(state, cx));
    let (_, cx) = cx.add_window_view({
        let model = model.clone();
        |window, cx| Shell::new(model, window, cx)
    });
    cx.run_until_parked();
    Bench { model, cx }
}

fn wide(count: usize) -> Hidegit {
    let mut state = sample::history(count);
    state.app.layout.widen_history(true);
    state
}

impl Bench<'_> {
    fn bounds(&mut self, selector: &'static str) -> Bounds<Pixels> {
        self.cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} was not drawn"))
    }

    fn drawn(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn press(&mut self, at: gpui::Point<Pixels>) {
        let none = Modifiers::default();
        self.cx.simulate_mouse_down(at, MouseButton::Left, none);
        self.cx.run_until_parked();
    }

    fn drag(&mut self, at: gpui::Point<Pixels>) {
        let none = Modifiers::default();
        self.cx.simulate_mouse_move(at, MouseButton::Left, none);
        self.cx.run_until_parked();
    }

    fn release(&mut self, at: gpui::Point<Pixels>) {
        let none = Modifiers::default();
        self.cx.simulate_mouse_up(at, MouseButton::Left, none);
        self.cx.run_until_parked();
    }

    fn wheel(&mut self, lines: f32) {
        let position = self.bounds("history-list").center();
        self.cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Lines(point(0., lines)),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: Default::default(),
        });
        self.cx.run_until_parked();
    }

    fn graph<T>(&mut self, read: impl FnOnce(&GraphView) -> T) -> T {
        self.model
            .read_with(self.cx, |model, _| read(&model.state().app.repos[0].graph))
    }

    fn sent(&mut self) -> Vec<RepoMessage> {
        self.model.read_with(self.cx, |model, _| {
            let sent = model.sent().iter().cloned();
            sent.filter_map(|message| match message {
                Message::Repo(0, message) => Some(message),
                _ => None,
            })
            .filter(|message| !matches!(message, RepoMessage::ViewportChanged(_)))
            .collect()
        })
    }
}

#[gpui::test]
fn only_what_is_on_screen_is_drawn(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::history(100_000));
    let list = bench.bounds("history-list").size.height;
    let rows = bench.graph(|graph| graph.viewport_rows);
    assert_eq!(rows, (f32::from(list) / Form::COLUMN.row) as usize);

    assert!(bench.drawn("commit-0"));
    assert!(!bench.drawn("commit-40"));
}

#[gpui::test]
fn the_wheel_moves_the_same_distance_in_both_forms(cx: &mut TestAppContext) {
    for (state, form) in [
        (sample::history(1_000), Form::COLUMN),
        (wide(1_000), Form::WIDE),
    ] {
        let mut bench = bench(cx, state);
        let before = bench.bounds("commit-4").top();
        bench.wheel(-3.);
        let moved = before - bench.bounds("commit-4").top();
        assert!((moved - px(3. * ROW_HEIGHT)).abs() < px(0.01), "{moved:?}");
        let scroll = bench.graph(|graph| graph.scroll);
        assert!((scroll - 3. * ROW_HEIGHT / form.row).abs() < 0.001);
    }
}

#[gpui::test]
fn the_scrollbar_follows_the_pointer_out_of_the_list_and_lets_go(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::history(1_000));
    let bar = bench.bounds("history-scrollbar");
    let thumb = bench.bounds("history-thumb");
    let selected = bench.sent().len();

    bench.press(thumb.center());
    let last = bench.graph(|graph| 1_000 - graph.viewport_rows) as f32;
    bench.drag(bar.bottom_right() + point(px(200.), px(80.)));
    assert_eq!(bench.graph(|graph| graph.scroll), last);

    bench.drag(bar.center());
    let middle = bench.graph(|graph| graph.scroll);
    assert!((middle / last - 0.5).abs() < 0.02, "{middle} of {last}");

    bench.release(bar.center());
    let sent = bench.sent();
    bench.drag(bar.origin);
    assert_eq!(bench.sent().len(), sent.len(), "it was let go of");
    assert!(
        sent[selected..]
            .iter()
            .all(|message| matches!(message, RepoMessage::GraphScrolledTo(_))),
        "a press on the bar is not a press on the commit behind it"
    );
}

#[gpui::test]
fn a_press_on_the_track_brings_the_thumb_to_the_pointer(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::history(1_000));
    let there = bench.bounds("history-scrollbar").center();
    bench.press(there);
    let thumb = bench.bounds("history-thumb").center();
    assert!((thumb.y - there.y).abs() < px(1.));
}

#[gpui::test]
fn a_history_that_fits_has_no_scrollbar(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::history(4));
    assert!(bench.drawn("commit-3"));
    assert!(!bench.drawn("history-scrollbar"));
}

#[gpui::test]
fn a_branch_dropped_on_another_asks_what_to_do(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::history(100));
    let from = bench.bounds("ref-main").center();
    let to = bench.bounds("ref-feature/graph").center();
    bench.press(from);
    bench.drag(from + point(px(0.), px(-10.)));
    bench.drag(to);
    bench.release(to);
    assert!(matches!(
        bench.sent().last(),
        Some(RepoMessage::BranchDropped { source, target })
            if source == "main" && target == "feature/graph"
    ));
}

#[gpui::test]
fn a_branch_dropped_on_itself_or_on_nothing_asks_nothing(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::history(100));
    let from = bench.bounds("ref-main").center();
    let nothing = bench.bounds("commit-1").center();
    for to in [from, nothing] {
        bench.press(from);
        bench.drag(from + point(px(0.), px(-10.)));
        bench.drag(to);
        bench.release(to);
    }
    let dropped = |message: &RepoMessage| matches!(message, RepoMessage::BranchDropped { .. });
    assert!(!bench.sent().iter().any(dropped));
}

#[gpui::test]
fn a_tag_is_neither_dragged_nor_dropped_on(cx: &mut TestAppContext) {
    let mut state = sample::history(100);
    let graph = &mut state.app.repos[0].graph;
    graph.commits[2].refs = std::mem::take(&mut graph.commits[8].refs);
    let mut bench = bench(cx, state);
    let tag = bench.bounds("ref-v0.0.3").center();
    let branch = bench.bounds("ref-main").center();
    for (from, to) in [(tag, branch), (branch, tag)] {
        bench.press(from);
        bench.drag(from + point(px(0.), px(-10.)));
        bench.drag(to);
        bench.release(to);
    }
    let dropped = |message: &RepoMessage| matches!(message, RepoMessage::BranchDropped { .. });
    assert!(!bench.sent().iter().any(dropped));
}

#[gpui::test]
fn the_column_shows_one_name_and_that_is_the_branch_checked_out(cx: &mut TestAppContext) {
    let mut state = sample::history(100);
    let commit = &mut state.app.repos[0].graph.commits[0];
    let mut other = commit.refs[0].clone();
    for name in [&mut other.full, &mut other.short] {
        *name = name.replace("feature/graph", "an-earlier-one");
    }
    commit.refs.insert(0, other);
    let mut bench = bench(cx, state);
    assert!(bench.drawn("ref-feature/graph") && bench.drawn("more-refs-0"));
    assert!(!bench.drawn("ref-an-earlier-one"));
}

#[gpui::test]
fn a_press_on_a_badge_selects_its_commit(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::history(100));
    let id = bench.graph(|graph| graph.commits[3].id);
    let badge = bench.bounds("ref-main").center();
    bench.press(badge);
    bench.release(badge);
    let selects = |message: &RepoMessage| matches!(message, RepoMessage::Selected(Selection::Commit(at)) if *at == id);
    assert_eq!(bench.sent().iter().filter(|m| selects(m)).count(), 1);
}

#[gpui::test]
fn it_widens_over_the_window_and_a_double_click_goes_back(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::history(100));
    let column = bench.bounds("column").size.width;
    let button = bench.bounds("history-widen").center();
    bench.cx.simulate_click(button, Modifiers::default());
    bench.cx.run_until_parked();
    let shell = bench.bounds("shell").size.width;
    assert!(column < shell / 2.);
    assert_eq!(bench.bounds("column").size.width, shell);

    let commit = bench.bounds("commit-2").center();
    let down = |click_count| MouseDownEvent {
        button: MouseButton::Left,
        position: commit,
        modifiers: Modifiers::default(),
        click_count,
        first_mouse: false,
    };
    bench.cx.simulate_event(down(1));
    bench.release(commit);
    assert_eq!(
        bench.bounds("column").size.width,
        shell,
        "one click selects"
    );
    bench.cx.simulate_event(down(2));
    bench.release(commit);
    assert_eq!(bench.bounds("column").size.width, column);
}

#[gpui::test]
fn what_would_be_hidden_by_a_wide_history_is_not(cx: &mut TestAppContext) {
    let mut state = wide(100);
    state.app.repos[0].selection = Some(Selection::Stash(0));
    let mut bench = bench(cx, state);
    let column = bench.bounds("column").size.width;
    assert!(column < bench.bounds("shell").size.width / 2.);
}

#[gpui::test]
fn the_keyboard_keeps_the_selection_on_screen(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::history(1_000));
    for _ in 0..30 {
        let model = bench.model.clone();
        bench.cx.update(|window, cx| {
            model.update(cx, |model, cx| {
                let down = Message::Repo(0, RepoMessage::SelectionMoved(1));
                model.send(down, window, cx);
            });
        });
    }
    bench.cx.run_until_parked();
    let list = bench.bounds("history-list");
    let row = bench.bounds("commit-30");
    assert!(row.top() >= list.top() && row.bottom() <= list.bottom());
}

#[gpui::test]
fn the_name_of_an_area_keeps_its_room_in_a_narrow_column(cx: &mut TestAppContext) {
    let button = |cx: &mut TestAppContext, column: f32| {
        let mut state = sample::area_history(true);
        state.app.layout = Layout::restore(column, 280.);
        bench(cx, state).bounds("history-area")
    };
    let (narrow, usual) = (button(cx, 160.), button(cx, 520.));
    assert_eq!(narrow.size.width, usual.size.width);
}

/// What a commit says of its author goes into the columns as it is.
#[gpui::test]
fn any_name_can_be_drawn(cx: &mut TestAppContext) {
    let mut state = wide(40);
    let commits = &mut state.app.repos[0].graph.commits;
    let long = "a name that takes much more than its column".repeat(9);
    for (commit, name) in commits
        .iter_mut()
        .zip(["", "two\nlines\r\n", "👩‍💻 Zoë", "محمد", &long])
    {
        commit.author.name = name.to_owned();
    }
    let mut bench = bench(cx, state);
    assert!(bench.drawn("commit-4"));
}

fn reflog_messages(bench: &mut Bench<'_>) -> Vec<String> {
    let sent = bench.sent();
    let sent = sent.iter().filter(|m| matches!(m, RepoMessage::Reflog(_)));
    sent.map(|m| format!("{m:?}")).collect()
}

#[gpui::test]
fn the_reflog_is_a_button_of_the_history(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::history(40));
    let button = bench.bounds("history-reflog").center();
    bench.cx.simulate_click(button, Modifiers::default());
    bench.cx.run_until_parked();
    assert_eq!(reflog_messages(&mut bench), ["Reflog(Requested)"]);
}

/// It has one form, so that the commit chosen in it can be read beside it.
#[gpui::test]
fn the_reflog_is_beside_the_commit_that_is_open_in_it(cx: &mut TestAppContext) {
    let mut state = sample::reflog(false);
    state.app.layout.widen_history(true);
    let mut bench = bench(cx, state);
    assert!(bench.drawn("reflog") && !bench.drawn("history-list"));
    assert!(bench.drawn("commit-message"));
    let entry = bench.bounds("reflog-entry-0").center();
    bench.cx.simulate_click(entry, Modifiers::default());
    bench.cx.run_until_parked();
    assert_eq!(reflog_messages(&mut bench), ["Reflog(Chosen(0))"]);
}

#[gpui::test]
fn a_press_of_the_other_button_offers_what_brings_a_commit_back(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::reflog(false));
    let entry = bench.bounds("reflog-entry-2").center();
    let none = Modifiers::default();
    bench
        .cx
        .simulate_mouse_down(entry, MouseButton::Right, none);
    bench.cx.run_until_parked();
    let asked = |m: &RepoMessage| matches!(m, RepoMessage::CommitActionsRequested(_));
    assert!(bench.sent().iter().any(asked));
}

#[gpui::test]
fn an_entry_whose_commit_is_gone_does_nothing(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::reflog(false));
    let entry = bench.bounds("reflog-entry-4").center();
    bench.cx.simulate_click(entry, Modifiers::default());
    bench.cx.run_until_parked();
    assert!(reflog_messages(&mut bench).is_empty());
}
