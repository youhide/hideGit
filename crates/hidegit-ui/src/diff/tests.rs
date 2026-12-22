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

#[gpui::test]
fn a_long_diff_is_readable_before_it_is_coloured(cx: &mut TestAppContext) {
    let file = long("let a = 1;");
    assert!(file_lines(&file) < COLOURED_AT_ONCE);
    let hunks = "@@ -1,400 +1,400 @@\n".to_owned() + &" let a = 1;\n".repeat(400);
    let file = sample::diff_of("src/graph.rs", ChangeStatus::Modified, &hunks);

    cx.update(crate::init);
    let model = cx.new(|cx| Model::fixed(with(file), cx));
    let view = cx.new(|cx| DiffView::new(model, cx));
    let first = |cx: &mut TestAppContext| view.read_with(cx, |view, _| view.lines[0][0].clone());
    let plain = first(cx);
    assert_eq!(plain.text, "let a = 1;");
    cx.run_until_parked();
    assert_ne!(first(cx), plain, "coloured by now");
}

fn file_lines(file: &FileDiff) -> usize {
    match &file.content {
        FileDiffContent::Text { hunks } => hunks.iter().map(|hunk| hunk.lines.len()).sum(),
        _ => 0,
    }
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
fn a_diff_no_grammar_survives_is_shown_plain_however_long_it_is(cx: &mut TestAppContext) {
    use hidegit_app::contained::TRIPWIRE;

    for count in [2, COLOURED_AT_ONCE + 1] {
        let ordinary = " let a = 1;\n".repeat(count);
        let hunks = format!("@@ -1,{0} +1,{0} @@\n{ordinary} {TRIPWIRE}\n", count + 1);
        let file = sample::diff_of("src/graph.rs", ChangeStatus::Modified, &hunks);
        cx.update(crate::init);
        let model = cx.new(|cx| Model::fixed(with(file), cx));
        let view = cx.new(|cx| DiffView::new(model, cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.lines[0].len(), count + 1);
            let plain = code::hunks(Path::new(""), view.hunks(), &view.theme);
            assert_eq!(view.lines, plain, "{count} lines");
        });
    }
}
