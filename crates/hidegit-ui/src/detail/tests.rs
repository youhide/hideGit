//! The right side of the window, driven by the pointer: a commit, a diff to stage
//! from, and blame.

use gpui::{Modifiers, Pixels, Point, TestAppContext, VisualTestContext, point};
use hidegit_app::Hidegit;
use hidegit_app::state::{DiffMode, Section};
use std::path::Path;

use super::*;
use crate::sample;

struct Bench<'a> {
    model: Entity<Model>,
    view: Entity<Detail>,
    cx: &'a mut VisualTestContext,
}

fn bench(cx: &mut TestAppContext, state: Hidegit) -> Bench<'_> {
    cx.update(crate::init);
    let model = cx.new(|cx| Model::fixed(state, cx));
    let (view, cx) = cx.add_window_view({
        let model = model.clone();
        |window, cx| Detail::new(model, window, cx)
    });
    Bench { model, view, cx }
}

impl Bench<'_> {
    fn at(&mut self, selector: &'static str) -> Point<Pixels> {
        self.cx.run_until_parked();
        self.cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} was not drawn"))
            .center()
    }

    fn drawn(&mut self, selector: &'static str) -> bool {
        self.cx.run_until_parked();
        self.cx.debug_bounds(selector).is_some()
    }

    fn press(&mut self, selector: &'static str, button: MouseButton) {
        let at = self.at(selector);
        self.cx
            .simulate_mouse_down(at, button, Modifiers::default());
        self.cx.simulate_mouse_up(at, button, Modifiers::default());
        self.cx.run_until_parked();
    }

    fn click(&mut self, selector: &'static str) {
        self.press(selector, MouseButton::Left);
    }

    fn sent(&mut self) -> Vec<RepoMessage> {
        self.model.read_with(self.cx, |model, _| {
            let repo = |message: &Message| match message {
                Message::Repo(0, RepoMessage::EditingChanged(_)) => None,
                Message::Repo(0, message) => Some(message.clone()),
                _ => None,
            };
            model.sent().iter().filter_map(repo).collect()
        })
    }

    fn picked(&mut self) -> Vec<(usize, usize)> {
        self.model.read_with(self.cx, |model, _| {
            match &model.state().app.repos[0].detail {
                DetailPane::WorkingDirectory { lines, .. } => lines.iter().copied().collect(),
                _ => Vec::new(),
            }
        })
    }

    fn clipboard(&mut self) -> Option<String> {
        self.cx.read_from_clipboard().and_then(|item| item.text())
    }
}

fn staged_side() -> Hidegit {
    let mut state = sample::changed();
    if let DetailPane::WorkingDirectory { selected, .. } = &mut state.app.repos[0].detail {
        *selected = Some(hidegit_app::state::StagingRow {
            section: Section::Staged,
            index: 1,
        });
    }
    state
}

// ---- the working directory ----
//
// The rows of the open diff: 0 is the first hunk, 3 and 4 the line that was
// replaced, 5 is context, 6 to 8 the second replacement, 12 the second hunk.

#[gpui::test]
fn pressing_the_gutter_picks_a_line_and_lets_it_go(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.click("diff-gutter-3");
    assert_eq!(bench.picked(), [(0, 2)]);
    bench.click("diff-gutter-3");
    assert!(bench.picked().is_empty());
    bench.click("diff-gutter-5");
    assert!(bench.picked().is_empty(), "nothing to stage in context");
}

#[gpui::test]
fn dragging_down_the_gutter_picks_the_lines_it_skips_too(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    let (from, to) = (bench.at("diff-gutter-3"), bench.at("diff-gutter-8"));
    let none = Modifiers::default();
    bench.cx.simulate_mouse_down(from, MouseButton::Left, none);
    bench.cx.simulate_mouse_move(to, MouseButton::Left, none);
    bench.cx.simulate_mouse_up(to, MouseButton::Left, none);
    assert_eq!(bench.picked(), [(0, 2), (0, 3), (0, 5), (0, 6), (0, 7)]);

    // The button is up: moving over lines does nothing now.
    let elsewhere = bench.at("diff-gutter-14");
    bench.cx.simulate_mouse_move(elsewhere, None, none);
    assert_eq!(bench.picked().len(), 5);
}

#[gpui::test]
fn picked_lines_take_the_place_of_the_file_and_of_their_hunk(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    assert!(bench.drawn("stage-file") && bench.drawn("stage-hunk-0"));
    bench.click("diff-gutter-3");
    assert!(!bench.drawn("stage-file") && !bench.drawn("stage-hunk-0"));
    assert!(bench.drawn("stage-hunk-1"), "nothing is picked in this one");

    bench.click("stage-lines");
    assert!(matches!(
        bench.sent().last(),
        Some(RepoMessage::SelectedLinesStageRequested)
    ));
}

#[gpui::test]
fn a_hunk_is_staged_and_discarding_one_asks_first(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.click("stage-hunk-1");
    assert!(matches!(
        bench.sent().last(),
        Some(RepoMessage::HunkStageRequested(1))
    ));
    bench.click("discard-hunk-0");
    assert!(matches!(
        bench.sent().last(),
        Some(RepoMessage::HunkDiscardRequested(0))
    ));
    let asks = bench
        .model
        .read_with(bench.cx, |model, _| model.state().app.confirming.is_some());
    assert!(asks, "discarding cannot be undone");
}

#[gpui::test]
fn the_staged_half_only_goes_back(cx: &mut TestAppContext) {
    let mut bench = bench(cx, staged_side());
    assert!(!bench.drawn("discard-hunk-0"), "it is safe in the index");
    bench.click("stage-file");
    assert!(matches!(
        bench.sent().last(),
        Some(RepoMessage::UnstageRequested(paths)) if paths == &[Path::new("src/graph.rs")]
    ));
}

#[gpui::test]
fn the_switch_opens_the_other_half_of_the_same_file(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.click("half-1");
    assert!(matches!(
        bench.sent().last(),
        Some(RepoMessage::StagingRowSelected(row))
            if row.section == Section::Staged && row.index == 1
    ));
}

#[gpui::test]
fn the_right_button_copies_lines(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.press("diff-row-13", MouseButton::Right);
    bench.click("menu-item-0");
    assert_eq!(
        bench.clipboard().as_deref(),
        Some("    fn close(&mut self, lane: usize) {")
    );

    bench.click("diff-gutter-16");
    bench.click("diff-gutter-17");
    bench.press("diff-row-16", MouseButton::Right);
    bench.click("menu-item-1");
    let copied = bench.clipboard().unwrap_or_default();
    assert_eq!(copied.lines().count(), 2, "{copied}");
}

// ---- side by side ----

#[gpui::test]
fn each_side_picks_its_own_line(cx: &mut TestAppContext) {
    let mut state = sample::changed();
    state.app.repos[0].diff_mode = DiffMode::SideBySide;
    let mut bench = bench(cx, state);
    bench.click("diff-gutter-3");
    assert_eq!(bench.picked(), [(0, 3)], "the line that is new");
    bench.click("diff-gutter-old-3");
    assert_eq!(bench.picked(), [(0, 2), (0, 3)]);
}

#[gpui::test]
fn the_view_goes_from_one_column_to_two(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::commit());
    assert!(!bench.drawn("diff-gutter-old-3"));
    bench.click("diff-mode");
    assert!(bench.drawn("diff-gutter-old-3"));
}

// ---- a commit ----

#[gpui::test]
fn escape_clears_the_filter_and_then_leaves_it(cx: &mut TestAppContext) {
    let bench = bench(cx, sample::commit());
    bench.view.update_in(bench.cx, |view, window, cx| {
        view.filter.focus_handle(cx).focus(window, cx);
    });
    bench.cx.simulate_input("lanes");
    for has_keys in [true, false] {
        bench.cx.simulate_keystrokes("escape");
        bench.cx.run_until_parked();
        let left = bench.view.update_in(bench.cx, |view, window, cx| {
            let field = view.filter.read(cx).text().to_owned();
            let is_focused = view.filter.focus_handle(cx).is_focused(window);
            (field, view.files.len(), is_focused)
        });
        assert_eq!(left, (String::new(), 4, has_keys));
    }
}

#[gpui::test]
fn pressing_a_filtered_file_opens_that_one(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::commit());
    bench.view.update_in(bench.cx, |view, window, cx| {
        view.filter.focus_handle(cx).focus(window, cx);
    });
    bench.cx.simulate_input("DOCS png");
    assert!(!bench.drawn("commit-file-0"));
    bench.click("commit-file-3");
    assert!(matches!(
        bench.sent().last(),
        Some(RepoMessage::FileSelected(3))
    ));
}

#[gpui::test]
fn nothing_matching_is_said_right_below_the_filter(cx: &mut TestAppContext) {
    let mut state = sample::commit();
    state.app.repos[0].file_filter = "nothing like it".to_owned();
    let mut bench = bench(cx, state);
    let files = bench.at("commit-files");
    assert!(bench.at("commit-files-none").y < files.y - px(100.));
}

#[gpui::test]
fn the_hash_is_copied_whole(cx: &mut TestAppContext) {
    let state = sample::commit();
    let id = state.app.repos[0].graph.commits[0].id.to_string();
    let mut bench = bench(cx, state);
    let before = bench.at("commit-hash");
    bench.click("commit-hash");
    assert_eq!(bench.clipboard(), Some(id));

    // It says so where it was pressed, for a moment, and nothing moves.
    assert!(bench.drawn("commit-hash-copied"));
    assert_eq!(bench.at("commit-hash"), before);
    let moment = std::time::Duration::from_secs(3);
    bench.cx.executor().advance_clock(moment);
    assert!(!bench.drawn("commit-hash-copied"));
}

#[gpui::test]
fn a_stash_has_no_actions_of_a_commit(cx: &mut TestAppContext) {
    let mut state = sample::commit();
    assert!(!state.app.repos[0].stashes.is_empty());
    state.app.repos[0].selection = Some(Selection::Stash(0));
    let mut stash = bench(cx, state);
    assert!(stash.drawn("commit-message"));
    assert!(!stash.drawn("commit-actions"));
}

#[gpui::test]
fn dragging_the_divider_widens_the_files(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::commit());
    let at = bench.at("files-divider");
    let none = Modifiers::default();
    bench.cx.simulate_mouse_down(at, MouseButton::Left, none);
    let held = bench.model.read_with(bench.cx, |model, _| {
        model.state().app.layout.dragging(Split::Files)
    });
    assert!(held);
    bench
        .cx
        .simulate_mouse_up(at + point(px(10.), px(0.)), MouseButton::Left, none);
}

// ---- blame ----

#[gpui::test]
fn only_a_file_with_a_past_can_be_blamed(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::commit());
    bench.click("diff-more");
    bench.click("menu-item-0");
    assert!(matches!(
        bench.sent().last(),
        Some(RepoMessage::BlameRequested { path, .. }) if path == Path::new("src/graph.rs")
    ));

    // A file the commit added.
    bench.click("commit-file-2");
    let before = bench.sent().len();
    bench.click("diff-more");
    bench.click("menu-item-0");
    assert_eq!(bench.sent().len(), before);
}

#[gpui::test]
fn blame_names_a_commit_once_per_block_and_goes_to_it(cx: &mut TestAppContext) {
    let state = sample::blamed();
    let second = state.app.repos[0].graph.commits[1].id;
    let mut bench = bench(cx, state);
    assert!(bench.drawn("blame") && !bench.drawn("diff"));
    assert!(!bench.drawn("blame-commit-1"), "still the first block");
    assert!(bench.drawn("blame-commit-3"));
    bench.click("blame-commit-5");
    assert!(matches!(
        bench.sent().last(),
        Some(RepoMessage::Selected(Selection::Commit(id))) if *id == second
    ));
}

#[gpui::test]
fn closing_blame_gives_the_diff_back(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::blamed());
    bench.click("blame-close");
    assert!(bench.drawn("diff") && !bench.drawn("blame"));
}

#[gpui::test]
fn what_git_said_when_it_failed_can_be_read_to_the_end(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    let details = "fatal: it did not work\n".repeat(400);
    state.app.repos[0].detail = DetailPane::Failed(UiError::new("It did not work", details));
    let bench = bench(cx, state);
    bench.cx.run_until_parked();
    let pane = bench.cx.debug_bounds("detail").expect("drawn");
    let said = bench.cx.debug_bounds("failure-details").expect("drawn");
    assert!(said.bottom() <= pane.bottom(), "it scrolls inside the pane");
}

// ---- with nothing staged, where the boxes are for the commit ----

fn nothing_staged() -> Hidegit {
    let mut state = sample::changed();
    let repo = &mut state.app.repos[0];
    repo.status.staged.clear();
    state
}

/// The boxes of the files said what goes into the commit, and those of the lines did not.
#[gpui::test]
fn every_line_is_ticked_until_it_is_left_out(cx: &mut TestAppContext) {
    let mut bench = bench(cx, nothing_staged());
    assert!(!bench.drawn("stage-file") && !bench.drawn("stage-hunk-0"));
    assert!(!bench.drawn("discard-lines"), "none is left out");
    let left_out = |bench: &mut Bench<'_>| {
        bench.model.read_with(bench.cx, |model, _| {
            model.state().app.repos[0].lines_left_out().len()
        })
    };
    bench.click("diff-gutter-3");
    assert_eq!(left_out(&mut bench), 1);
    assert!(bench.drawn("discard-lines"));
    assert!(bench.picked().is_empty(), "nothing waits for a button");

    // Half ticked, so the first press fills it.
    bench.click("tick-hunk-0");
    assert_eq!(left_out(&mut bench), 0);
    bench.click("tick-hunk-0");
    assert!(left_out(&mut bench) > 1);
    bench.click("tick-hunk-1");
    assert_eq!(left_out(&mut bench), 0, "the file as a whole is left out");
    let files = bench.model.read_with(bench.cx, |model, _| {
        model.state().app.repos[0].changed_files()
    });
    let graph = files.iter().find(|file| file.path.ends_with("graph.rs"));
    assert_eq!(graph.unwrap().staged, hidegit_app::changes::Staged::Nothing);
}
