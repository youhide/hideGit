//! A pull request in the window.

use gpui::{Modifiers, TestAppContext, VisualTestContext};
use hidegit_app::Hidegit;
use hidegit_app::keymap::Keymap;
use hidegit_app::state::Selection;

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

fn with(change: impl FnOnce(&mut PullRequestDetail)) -> Hidegit {
    let mut state = sample::pull_requests();
    let DetailPane::PullRequest(detail) = &mut state.app.repos[0].detail else {
        unreachable!("the sample has one open");
    };
    change(detail);
    state
}

#[gpui::test]
fn it_says_how_it_stands_and_opens_on_the_web(cx: &mut TestAppContext) {
    let (model, cx) = bench(cx, sample::pull_requests());
    for fact in [
        "pr.checks.failing",
        "pr.review.changes",
        "pr.merge.conflicting",
        "pull-request-reviews",
    ] {
        assert!(cx.debug_bounds(fact).is_some(), "{fact}");
    }
    let open = cx.debug_bounds("pull-request-open").unwrap().center();
    cx.simulate_click(open, Modifiers::default());
    let sent = model.read_with(cx, |model, _| model.sent().last().cloned());
    assert!(matches!(
        sent,
        Some(Message::Repo(0, RepoMessage::PrOpenRequested(41)))
    ));
}

#[gpui::test]
fn one_that_ended_no_longer_says_whether_it_would_merge(cx: &mut TestAppContext) {
    let state = with(|detail| {
        detail.lifecycle = Lifecycle::Merged;
        detail.reviews.clear();
        detail.pr.checks = CheckState::None;
    });
    let (_, cx) = bench(cx, state);
    assert!(cx.debug_bounds("pr.merge.conflicting").is_none());
    assert!(cx.debug_bounds("pull-request-reviews").is_none());
    assert!(cx.debug_bounds("pr.checks.none").is_some());
}

#[test]
fn signs_differ_by_more_than_their_colour() {
    fn differ(signs: &[Sign]) {
        for (at, one) in signs.iter().enumerate() {
            for other in &signs[at + 1..] {
                assert_ne!(one.0, other.0, "{} and {}", one.2, other.2);
            }
        }
    }
    let states = [
        CheckState::Pending,
        CheckState::Passing,
        CheckState::Failing,
    ];
    differ(&states.map(|state| checks(state).unwrap()));
    let states = [
        ReviewState::Required,
        ReviewState::Approved,
        ReviewState::ChangesRequested,
    ];
    differ(&states.map(|state| review(state).unwrap()));
    differ(
        &[
            MergeState::Mergeable,
            MergeState::Conflicting,
            MergeState::Unknown,
        ]
        .map(merge),
    );
}

#[gpui::test]
fn it_is_read_opened_and_left_without_the_pointer(cx: &mut TestAppContext) {
    let (model, cx) = bench(cx, with(|detail| detail.body = "A line.\n".repeat(200)));
    let top = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.debug_bounds("pull-request-open").unwrap().top()
    };
    let start = top(cx);
    press_keys(cx, "enter pagedown");
    assert!(top(cx) < start);
    press_keys(cx, "home");
    assert_eq!(top(cx), start);

    press_keys(cx, "tab enter");
    let last = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        model.read_with(cx, |model, _| model.sent().last().cloned())
    };
    assert!(matches!(
        last(cx),
        Some(Message::Repo(0, RepoMessage::PrOpenRequested(41)))
    ));
    // Out of it, and then away from it.
    press_keys(cx, "escape escape");
    assert!(matches!(
        last(cx),
        Some(Message::Repo(
            0,
            RepoMessage::Selected(Selection::WorkingDirectory)
        ))
    ));
}
