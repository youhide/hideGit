//! Where things are on the way, and that they are there at once for who wants that.

use gpui::{Context, Entity, Render, TestAppContext, VisualTestContext, Window};

use super::*;
use crate::components::{Segmented, Toggle};

struct Stage {
    at: usize,
    done: Option<f32>,
}

impl Render for Stage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let labels = ["Changes", "All of the history", "More"];
        let shown = div().debug_selector(|| "shown".into()).size(px(20.));
        div()
            .w(px(400.))
            .child(arrives("arrives", 8., shown))
            .child(Segmented::new("tabs", labels, self.at, |_, _, _| {}))
            .child(Toggle::new("toggle", "On", self.at > 0, |_, _, _| {}))
            .child(
                div()
                    .relative()
                    .h(px(20.))
                    .child(progress("bar", self.done, gpui::red())),
            )
    }
}

fn stage(cx: &mut TestAppContext, still: bool) -> (Entity<Stage>, &mut VisualTestContext) {
    cx.update(|cx| {
        crate::init(cx);
        cx.set_reduce_motion(still);
        cx.set_global(crate::Theme::new(&crate::theme::Palette::DRACULA));
    });
    cx.add_window_view(|_, _| Stage { at: 0, done: None })
}

fn after(cx: &mut VisualTestContext, milliseconds: u64) {
    cx.executor()
        .advance_clock(Duration::from_millis(milliseconds));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

fn left(cx: &mut VisualTestContext, of: &'static str) -> f32 {
    f32::from(cx.debug_bounds(of).expect("it is drawn").left())
}

fn top(cx: &mut VisualTestContext, of: &'static str) -> f32 {
    f32::from(cx.debug_bounds(of).expect("it is drawn").top())
}

#[gpui::test]
fn what_arrives_comes_the_last_pixels_and_stays(cx: &mut TestAppContext) {
    let (_, cx) = stage(cx, false);
    let first = top(cx, "shown");
    after(cx, 30);
    let next = top(cx, "shown");
    after(cx, 200);
    assert!(first > next && next > 0., "{first} {next}");
    assert!(top(cx, "shown").abs() < 0.01);
}

#[gpui::test]
fn the_mark_glides_to_the_choice(cx: &mut TestAppContext) {
    let (stage, cx) = stage(cx, false);
    after(cx, 300);
    assert!((left(cx, "tabs-chosen") - left(cx, "tabs-0")).abs() < 0.01);
    stage.update(cx, |stage, cx| {
        stage.at = 1;
        cx.notify();
    });
    cx.run_until_parked();
    after(cx, 60);
    let on_the_way = left(cx, "tabs-chosen");
    let (from, to) = (left(cx, "tabs-0"), left(cx, "tabs-1"));
    assert!(from < on_the_way && on_the_way < to, "{on_the_way}");
    for _ in 0..40 {
        after(cx, 16);
    }
    let there = cx.debug_bounds("tabs-chosen").expect("it is drawn");
    let choice = cx.debug_bounds("tabs-1").expect("it is drawn");
    assert!((f32::from(there.left()) - to).abs() < 0.5);
    assert!((f32::from(there.size.width - choice.size.width)).abs() < 0.5);
}

#[gpui::test]
fn less_motion_is_none(cx: &mut TestAppContext) {
    let (stage, cx) = stage(cx, true);
    assert!(top(cx, "shown").abs() < 0.01);
    stage.update(cx, |stage, cx| {
        (stage.at, stage.done) = (2, Some(0.5));
        cx.notify();
    });
    cx.run_until_parked();
    assert!((left(cx, "tabs-chosen") - left(cx, "tabs-2")).abs() < 0.01);
    let bar = cx.debug_bounds("bar").expect("it is drawn");
    assert!((f32::from(bar.size.width) - 200.).abs() < 0.01);
}
