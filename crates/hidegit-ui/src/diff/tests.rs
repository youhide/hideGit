//! What the view keeps when the repository is read again.

use gpui::{TestAppContext, VisualTestContext};
use hidegit_app::Hidegit;

use super::*;
use crate::sample;

const LONG: usize = 60;

/// `src/graph.rs` with enough hunks to scroll through.
fn long(marker: &str) -> FileDiff {
    let hunks: String = (0..LONG)
        .map(|at| {
            let line = at * 10 + 1;
            format!("@@ -{line},3 +{line},3 @@\n one\n-two\n+{marker}\n three\n")
        })
        .collect();
    sample::diff_of("src/graph.rs", ChangeStatus::Modified, &hunks)
}

fn with(file: FileDiff) -> Hidegit {
    let mut state = sample::changed();
    if let DetailPane::WorkingDirectory { unstaged, .. } = &mut state.app.repos[0].detail {
        unstaged.files = vec![file];
    }
    state
}

fn bench(
    cx: &mut TestAppContext,
    state: Hidegit,
) -> (Entity<Model>, Entity<DiffView>, &mut VisualTestContext) {
    cx.update(crate::init);
    let model = cx.new(|cx| Model::fixed(state, cx));
    let (view, cx) = cx.add_window_view({
        let model = model.clone();
        |_, cx| DiffView::new(model, cx)
    });
    cx.run_until_parked();
    (model, view, cx)
}

fn step(model: &Entity<Model>, times: usize, cx: &mut VisualTestContext) {
    for _ in 0..times {
        model.update_in(cx, |model, window, cx| {
            model.send(Message::Repo(0, RepoMessage::HunkStepped(1)), window, cx);
        });
    }
    cx.run_until_parked();
}

fn top(view: &Entity<DiffView>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |view, _| view.list.logical_scroll_top().item_ix)
}

#[gpui::test]
fn stepping_brings_the_hunk_into_view(cx: &mut TestAppContext) {
    let (model, view, cx) = bench(cx, with(long("a")));
    step(&model, 20, cx);
    // Five rows to a hunk, its heading included.
    assert_eq!(top(&view, cx), 100);
    assert!(cx.debug_bounds("hunk-20").is_some());
}

#[gpui::test]
fn the_same_file_read_again_keeps_its_place_and_another_does_not(cx: &mut TestAppContext) {
    let (model, view, cx) = bench(cx, with(long("a")));
    step(&model, 20, cx);

    let replace = |file: FileDiff, cx: &mut VisualTestContext| {
        view.update(cx, |view, cx| {
            view.model.update(cx, |model, cx| {
                *model = Model::fixed(with(file), cx);
                cx.notify();
            });
        });
        cx.run_until_parked();
    };
    replace(long("b"), cx);
    assert_eq!(top(&view, cx), 100);

    replace(
        FileDiff {
            path: "src/other.rs".into(),
            ..long("b")
        },
        cx,
    );
    assert_eq!(top(&view, cx), 0);
}

/// `ticks` is how much of the colouring the window waits for: none, or all.
fn coloured(
    cx: &mut TestAppContext,
    file: FileDiff,
    ticks: usize,
) -> (Entity<DiffView>, Vec<Vec<Line>>) {
    cx.update(crate::init);
    cx.executor().set_block_on_ticks(ticks..=ticks);
    let model = cx.new(|cx| Model::fixed(with(file), cx));
    let view = cx.new(|cx| DiffView::new(model, cx));
    let first = view.read_with(cx, |view, _| view.lines.clone());
    (view, first)
}

#[gpui::test]
fn a_diff_is_readable_before_it_is_coloured_unless_that_is_quick(cx: &mut TestAppContext) {
    let (view, first) = coloured(cx, long("let a = 1;"), 0);
    cx.run_until_parked();
    let then = view.read_with(cx, |view, _| view.lines.clone());
    assert_ne!(then, first, "coloured by now");
    let text = |lines: &[Vec<Line>]| -> Vec<_> {
        lines
            .iter()
            .flatten()
            .map(|line| line.text.clone())
            .collect()
    };
    assert_eq!(text(&then), text(&first));

    let (_, at_once) = coloured(cx, long("let a = 1;"), 1_000);
    assert_eq!(at_once, then, "never plain");
}

#[gpui::test]
fn a_file_that_is_not_tracked_shows_what_it_holds_and_offers_no_part_of_it(
    cx: &mut TestAppContext,
) {
    let (_, view, cx) = bench(cx, sample::untracked());
    assert!(cx.debug_bounds("hunk-0").is_some());
    assert!(
        cx.debug_bounds("stage-hunk-0").is_none(),
        "only whole files"
    );
    view.read_with(cx, |view, _| assert!(!view.lines.is_empty()));
}

#[gpui::test]
fn a_picture_is_drawn_and_goes_when_another_file_opens(cx: &mut TestAppContext) {
    let (model, _, cx) = bench(cx, sample::picture(false));
    assert!(cx.debug_bounds("pictures").is_some());
    model.update_in(cx, |model, window, cx| {
        model.send(Message::Repo(0, RepoMessage::FileSelected(0)), window, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("pictures").is_none());
    assert!(cx.debug_bounds("hunk-0").is_some());
}

#[gpui::test]
fn a_diff_no_grammar_survives_is_shown_plain_whichever_thread_finds_out(cx: &mut TestAppContext) {
    use hidegit_app::contained::TRIPWIRE;

    let count = 40;
    let ordinary = " let a = 1;\n".repeat(count);
    let hunks = format!("@@ -1,{0} +1,{0} @@\n{ordinary} {TRIPWIRE}\n", count + 1);
    for ticks in [0, 1_000] {
        let file = sample::diff_of("src/graph.rs", ChangeStatus::Modified, &hunks);
        let (view, _) = coloured(cx, file, ticks);
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.lines[0].len(), count + 1);
            let plain = code::hunks(Path::new(""), view.hunks(), &view.theme);
            assert_eq!(view.lines, plain, "{ticks} ticks");
        });
    }
}

/// Each half had a word or two to a line beside the files of a commit.
#[gpui::test]
fn two_columns_that_do_not_fit_are_one_and_come_back(cx: &mut TestAppContext) {
    let mut state = with(long("x"));
    state.app.repos[0].diff_mode = DiffMode::SideBySide;
    let (model, view, cx) = bench(cx, state);
    let column = model.read_with(cx, |model, _| model.state().app.layout.sidebar());
    let drawn = |cx: &mut VisualTestContext, room: f32| {
        cx.simulate_resize(gpui::size(px(column + 1. + room), px(400.)));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let top = view.rows[view.list.logical_scroll_top().item_ix];
            (view.mode, top)
        })
    };
    assert_eq!(drawn(cx, 800.).0, DiffMode::SideBySide);
    step(&model, 2, cx);
    let hunk = Row::Hunk(2);
    assert_eq!(drawn(cx, 800.), (DiffMode::SideBySide, hunk));
    assert_eq!(drawn(cx, 699.), (DiffMode::Unified, hunk));
    // Held at the limit, it does not go back and forth.
    assert_eq!(drawn(cx, 701.), (DiffMode::Unified, hunk));
    assert_eq!(drawn(cx, 724.), (DiffMode::SideBySide, hunk));
    assert_eq!(drawn(cx, 701.), (DiffMode::SideBySide, hunk));
    let chosen = model.read_with(cx, |model, _| model.state().app.repos[0].diff_mode);
    assert_eq!(chosen, DiffMode::SideBySide);
}

/// In the middle of a hunk too, where the rows of the two are not the same ones.
#[test]
fn a_line_is_found_again_in_the_other_way_to_draw_it() {
    let hunks = long("x");
    let FileDiffContent::Text { hunks } = &hunks.content else {
        panic!("it has lines");
    };
    let [one, two] = [DiffMode::Unified, DiffMode::SideBySide].map(|mode| diff::rows(hunks, mode));
    for (from, to) in [(&one, &two), (&two, &one)] {
        for row in from {
            assert!(to.iter().any(|other| meet(*row, *other)), "{row:?}");
        }
    }
}

/// Decoded it takes many times what the file does, and nothing else would forget it.
#[gpui::test]
fn a_picture_that_was_shown_is_forgotten(cx: &mut TestAppContext) {
    let (model, view, cx) = bench(cx, sample::picture(false));
    let shown = view.read_with(cx, |view, _| view.pictures.clone().unwrap());
    let is_kept = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            shown
                .each_ref()
                .map(|one| crate::pictures::is_kept(one.as_ref().unwrap(), cx))
        })
    };
    cx.run_until_parked();
    assert_eq!(is_kept(cx), [true, true]);

    // Whatever else happens, it stays the one that was made.
    model.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let after = view.read_with(cx, |view, _| view.pictures.clone().unwrap());
    assert!(Arc::ptr_eq(
        after[0].as_ref().unwrap(),
        shown[0].as_ref().unwrap()
    ));

    model.update(cx, |model, cx| {
        *model = Model::fixed(sample::commit(), cx);
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(is_kept(cx), [false, false]);
}

/// What was sent about lines, from the first on.
fn picked(model: &Entity<Model>, cx: &mut VisualTestContext) -> Vec<(Vec<Place>, bool)> {
    model.read_with(cx, |model, _| {
        let sent = model.sent().iter();
        let lines = sent.filter_map(|message| match message {
            Message::Repo(_, RepoMessage::LinesPicked(places, on)) => Some((places.clone(), *on)),
            _ => None,
        });
        lines.collect()
    })
}

#[gpui::test]
fn lines_are_taken_with_the_keyboard(cx: &mut TestAppContext) {
    for mode in [DiffMode::Unified, DiffMode::SideBySide] {
        let mut state = with(long("a"));
        state.app.repos[0].diff_mode = mode;
        cx.update(|cx| {
            crate::init(cx);
            crate::keys::bind(&hidegit_app::keymap::Keymap::default(), cx);
        });
        let model = cx.new(|cx| Model::fixed(state, cx));
        let (_, cx) = cx.add_window_view({
            let model = model.clone();
            |window, cx| crate::shell::Shell::new(model, window, cx)
        });
        cx.run_until_parked();

        cx.simulate_keystrokes("enter down space");
        // Its two lines in the first hunk are 1 and 2, and it began on the first.
        let ticked = model.read_with(cx, |model, _| {
            model.state().app.repos[0].is_line_ticked((0, 2))
        });
        let sent = picked(&model, cx);
        assert_eq!(sent.last(), Some(&(vec![(0, 2)], ticked)), "{mode:?}");

        cx.simulate_keystrokes("shift-down");
        assert_eq!(picked(&model, cx).last(), Some(&(vec![(1, 1)], ticked)));
        cx.simulate_keystrokes("up up up up space");
        assert_eq!(picked(&model, cx).last().unwrap().0, [(0, 1)]);

        // Out again, and the arrows are for the files.
        let before = picked(&model, cx).len();
        cx.simulate_keystrokes("escape shift-down");
        assert_eq!(picked(&model, cx).len(), before);
    }
}

fn abridged() -> Hidegit {
    let mut state = with(long("a"));
    let hidden = FileDiff {
        content: FileDiffContent::Abridged {
            hunks: long("a").content.hunks()[..2].to_vec(),
            before: std::collections::BTreeMap::new(),
        },
        ..long("a")
    };
    let diff = hidegit_core::model::Diff {
        files: vec![hidden],
        ..Default::default()
    };
    let _ = state.update(Message::Repo(0, RepoMessage::WhitespaceToggled));
    let read = RepoMessage::WhitespaceRead(1, Box::new(Ok(diff)));
    let _ = state.update(Message::Repo(0, read));
    state
}

#[gpui::test]
fn what_hides_whitespace_says_so_and_has_no_boxes(cx: &mut TestAppContext) {
    let (model, view, cx) = bench(cx, abridged());
    assert!(view.read_with(cx, |view, _| view.is_abridged()));
    assert!(cx.debug_bounds("whitespace-note").is_some());
    assert!(cx.debug_bounds("hunk-1").is_some() && cx.debug_bounds("hunk-2").is_none());
    assert!(view.read_with(cx, |view, _| view.takes_lines().is_none()));
    let gutter = cx.debug_bounds("diff-gutter-2").unwrap().center();
    cx.simulate_click(gutter, gpui::Modifiers::default());
    assert!(picked(&model, cx).is_empty());

    let show = cx.debug_bounds("show-whitespace").unwrap();
    cx.simulate_click(show.center(), gpui::Modifiers::default());
    model.read_with(cx, |model, _| {
        let last = model.sent().last();
        assert!(matches!(
            last,
            Some(Message::Repo(0, RepoMessage::WhitespaceToggled))
        ));
    });
}
