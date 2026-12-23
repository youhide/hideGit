use gpui::{Context, Modifiers, Render, TestAppContext, div};

use super::*;

const ROW: f32 = 40.;

/// Ten rows with a control in each, of which the view shows two and a half.
struct Rows {
    scroll: ScrollHandle,
}

impl Render for Rows {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let rows = (0..10_usize).map(|at| {
            let control = div().id(("control", at)).tab_index(0).size(px(16.));
            let row = div().flex_none().h(px(ROW)).child(control);
            follows(("row", at), &self.scroll, row)
        });
        let list = div().id("list").track_scroll(&self.scroll);
        let list = list.w(px(100.)).h(px(100.)).overflow_y_scroll();
        // Not the children of what scrolls, but what is in one of them.
        list.child(div().flex().flex_col().children(rows))
    }
}

#[gpui::test]
fn what_tab_goes_to_comes_into_view(cx: &mut TestAppContext) {
    let scroll = ScrollHandle::new();
    let (_, cx) = cx.add_window_view({
        let scroll = scroll.clone();
        |_, _| Rows { scroll }
    });
    let mut tab = |back: bool| {
        // The key itself, because what follows it is only for the keyboard.
        cx.simulate_keystrokes("a");
        cx.update(|window, cx| match back {
            true => window.focus_prev(cx),
            false => window.focus_next(cx),
        });
        cx.run_until_parked();
        -scroll.offset().y
    };
    assert_eq!((tab(false), tab(false)), (px(0.), px(0.)));
    // The end of the third is at 120, and the view ends at 100.
    assert_eq!(tab(false), px(20. + MARGIN));
    assert_eq!(tab(false), px(60. + MARGIN));
    // The one before is in view.
    assert_eq!(tab(true), px(60. + MARGIN));
    assert_eq!(tab(true), px(ROW - MARGIN));
}

#[gpui::test]
fn a_press_moves_nothing(cx: &mut TestAppContext) {
    let scroll = ScrollHandle::new();
    let (_, cx) = cx.add_window_view({
        let scroll = scroll.clone();
        |_, _| Rows { scroll }
    });
    cx.simulate_click(point(px(8.), px(88.)), Modifiers::default());
    cx.run_until_parked();
    assert!(cx.update(|window, cx| window.focused(cx)).is_some());
    assert_eq!(scroll.offset().y, px(0.));
}
