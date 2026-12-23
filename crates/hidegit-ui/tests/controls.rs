//! Each control, driven through GPUI's own event path: a press lands where the
//! control was drawn, and a key goes through the focus and the key bindings.

use std::time::Duration;

use gpui::{
    App, Context, DismissEvent, Entity, Focusable as _, KeyBinding, KeyUpEvent, Keystroke,
    Modifiers, Render, SharedString, Subscription, TestAppContext, VisualTestContext, Window,
    actions, div, point, prelude::*, px,
};
use hidegit_ui::components::{Button, Checkbox, Checked, IconButton, Segmented, Stepper, Toggle};
use hidegit_ui::icons::Icon;
use hidegit_ui::menu::{Menu, MenuItem};
use hidegit_ui::secondary;
use hidegit_ui::text_field::{TextField, TextFieldEvent};

actions!(controls, [NextControl]);

/// One control on an otherwise empty window, and what it reported.
struct Bench {
    draw: fn(&mut Bench, &mut Context<Bench>) -> gpui::AnyElement,
    said: Vec<SharedString>,
}

impl Bench {
    fn say(this: &Entity<Self>, what: impl Into<SharedString>, cx: &mut App) {
        this.update(cx, |this, _| this.said.push(what.into()));
    }
}

impl Render for Bench {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let control = (self.draw)(self, cx);
        div()
            .size_full()
            .on_action(cx.listener(|_, _: &NextControl, window, cx| window.focus_next(cx)))
            .child(div().p_4().flex().child(control))
    }
}

fn bench(
    cx: &mut TestAppContext,
    draw: fn(&mut Bench, &mut Context<Bench>) -> gpui::AnyElement,
) -> (Entity<Bench>, &mut VisualTestContext) {
    cx.update(|cx| {
        hidegit_ui::init(cx);
        cx.bind_keys([KeyBinding::new("tab", NextControl, None)]);
    });
    cx.add_window_view(|_, _| Bench {
        draw,
        said: Vec::new(),
    })
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} was not drawn"));
    cx.simulate_click(bounds.center(), Modifiers::default());
}

fn said(bench: &Entity<Bench>, cx: &mut VisualTestContext) -> Vec<String> {
    bench.read_with(cx, |bench, _| {
        bench.said.iter().map(ToString::to_string).collect()
    })
}

#[gpui::test]
fn a_button_answers_the_pointer_and_the_keyboard(cx: &mut TestAppContext) {
    let (view, cx) = bench(cx, |_, cx| {
        let this = cx.entity();
        Button::new("go", "Go")
            .on_click(move |_, _, cx| Bench::say(&this, "go", cx))
            .into_any_element()
    });
    click(cx, "go");
    assert_eq!(said(&view, cx), ["go"]);

    view.update_in(cx, |_, window, cx| {
        window.blur(cx);
        window.focus_next(cx);
    });
    // Like the pointer, a key presses on the way down and clicks on the way up.
    cx.simulate_keystrokes("enter");
    assert_eq!(said(&view, cx), ["go"]);
    cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").expect("a key"),
    });
    assert_eq!(said(&view, cx), ["go", "go"], "Enter presses it too");
}

#[gpui::test]
fn a_button_that_copies_says_so_for_a_moment(cx: &mut TestAppContext) {
    let (view, cx) = bench(cx, |_, cx| {
        let this = cx.entity();
        Button::new("copy", "Copy details")
            .copies("Copied")
            .on_click(move |_, _, cx| Bench::say(&this, "copy", cx))
            .into_any_element()
    });
    let before = cx.debug_bounds("copy");
    assert!(cx.debug_bounds("copy-copied").is_none());
    click(cx, "copy");
    cx.run_until_parked();
    assert_eq!(said(&view, cx), ["copy"]);
    assert!(cx.debug_bounds("copy-copied").is_some());
    assert_eq!(cx.debug_bounds("copy"), before, "and is as wide as it was");

    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    assert!(cx.debug_bounds("copy-copied").is_none());
}

#[gpui::test]
fn a_disabled_button_does_nothing(cx: &mut TestAppContext) {
    let (view, cx) = bench(cx, |_, cx| {
        let this = cx.entity();
        Button::new("go", "Go")
            .disabled(true)
            .on_click(move |_, _, cx| Bench::say(&this, "go", cx))
            .into_any_element()
    });
    click(cx, "go");
    assert!(said(&view, cx).is_empty());
}

#[gpui::test]
fn an_icon_button_is_pressed(cx: &mut TestAppContext) {
    let (view, cx) = bench(cx, |_, cx| {
        let this = cx.entity();
        IconButton::new("more", Icon::More, "More actions")
            .on_click(move |_, _, cx| Bench::say(&this, "more", cx))
            .into_any_element()
    });
    click(cx, "more");
    assert_eq!(said(&view, cx), ["more"]);
}

#[gpui::test]
fn a_toggle_reports_the_state_it_should_take(cx: &mut TestAppContext) {
    let (view, cx) = bench(cx, |_, cx| {
        let this = cx.entity();
        Toggle::new("alerts", "Alerts", true, move |on, _, cx| {
            Bench::say(&this, on.to_string(), cx);
        })
        .into_any_element()
    });
    click(cx, "alerts");
    assert_eq!(said(&view, cx), ["false"]);
}

#[gpui::test]
fn a_partly_checked_box_completes_before_it_clears(cx: &mut TestAppContext) {
    let (view, cx) = bench(cx, |_, cx| {
        let this = cx.entity();
        let boxed = |id: &'static str, checked| {
            let this = this.clone();
            Checkbox::new(id, id, checked, move |on, _, cx| {
                Bench::say(&this, format!("{id} {on}"), cx);
            })
        };
        div()
            .flex()
            .gap_2()
            .child(boxed("none", Checked::No))
            .child(boxed("some", Checked::Partly))
            .child(boxed("all", Checked::Yes))
            .into_any_element()
    });
    for id in ["none", "some", "all"] {
        click(cx, id);
    }
    assert_eq!(said(&view, cx), ["none true", "some true", "all false"]);
}

#[gpui::test]
fn choosing_what_is_already_chosen_says_nothing(cx: &mut TestAppContext) {
    let (view, cx) = bench(cx, |_, cx| {
        let this = cx.entity();
        Segmented::new("tabs", ["Changes", "History"], 0, move |i, _, cx| {
            Bench::say(&this, i.to_string(), cx);
        })
        .into_any_element()
    });
    click(cx, "tabs-0");
    click(cx, "tabs-1");
    assert_eq!(said(&view, cx), ["1"]);
}

#[gpui::test]
fn a_stepper_steps_both_ways(cx: &mut TestAppContext) {
    let (view, cx) = bench(cx, |_, cx| {
        let this = cx.entity();
        Stepper::new("size", "14", "Smaller", "Larger", move |by, _, cx| {
            Bench::say(&this, by.to_string(), cx);
        })
        .into_any_element()
    });
    click(cx, "size-less");
    click(cx, "size-more");
    assert_eq!(said(&view, cx), ["-1", "1"]);
}

/// A window with a menu open in it.
struct MenuBench {
    menu: Option<Entity<Menu>>,
    chosen: Vec<&'static str>,
    _closed: Subscription,
}

impl Render for MenuBench {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.menu.clone())
    }
}

fn menu_bench(cx: &mut TestAppContext) -> (Entity<MenuBench>, &mut VisualTestContext) {
    cx.update(hidegit_ui::init);
    cx.add_window_view(|window, cx| {
        let this: Entity<MenuBench> = cx.entity();
        let choose = |what: &'static str| {
            let this = this.clone();
            move |_: &mut Window, cx: &mut App| this.update(cx, |this, _| this.chosen.push(what))
        };
        let menu = cx.new(|cx| {
            Menu::new(cx)
                .at(point(px(20.), px(20.)))
                .item(MenuItem::new("First", choose("first")))
                .item(MenuItem::new("Off", choose("off")).disabled(true))
                .separator()
                .item(MenuItem::new("Last", choose("last")))
        });
        menu.focus_handle(cx).focus(window, cx);
        let closed = cx.subscribe(&menu, |this: &mut MenuBench, _, _: &DismissEvent, cx| {
            this.menu = None;
            cx.notify();
        });
        MenuBench {
            menu: Some(menu),
            chosen: Vec::new(),
            _closed: closed,
        }
    })
}

#[gpui::test]
fn arrows_skip_what_cannot_be_chosen(cx: &mut TestAppContext) {
    let (view, cx) = menu_bench(cx);
    cx.simulate_keystrokes("down down enter");
    view.read_with(cx, |view, _| {
        assert_eq!(view.chosen, ["last"]);
        assert!(view.menu.is_none(), "choosing closes it");
    });
}

#[gpui::test]
fn arrows_wrap_upwards(cx: &mut TestAppContext) {
    let (view, cx) = menu_bench(cx);
    cx.simulate_keystrokes("up up up enter");
    // Last, first, and round to last again.
    view.read_with(cx, |view, _| assert_eq!(view.chosen, ["last"]));
}

#[gpui::test]
fn a_menu_is_chosen_from_with_the_pointer(cx: &mut TestAppContext) {
    let (view, cx) = menu_bench(cx);
    click(cx, "menu-item-1");
    view.read_with(cx, |view, _| {
        assert!(view.chosen.is_empty(), "a disabled entry does nothing");
        assert!(view.menu.is_some(), "and does not close the menu");
    });
    click(cx, "menu-item-0");
    view.read_with(cx, |view, _| assert_eq!(view.chosen, ["first"]));
}

#[gpui::test]
fn escape_and_a_press_outside_close_a_menu(cx: &mut TestAppContext) {
    let (view, inner) = menu_bench(cx);
    inner.simulate_keystrokes("escape");
    view.read_with(inner, |view, _| assert!(view.menu.is_none()));

    let (view, inner) = menu_bench(cx);
    inner.simulate_click(point(px(600.), px(500.)), Modifiers::default());
    view.read_with(inner, |view, _| {
        assert!(view.menu.is_none());
        assert!(view.chosen.is_empty());
    });
}

/// A window with a field in it, focused, and what the field reported.
struct FieldBench {
    field: Entity<TextField>,
    events: Vec<TextFieldEvent>,
    _heard: Subscription,
}

impl Render for FieldBench {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(div().w(px(300.)).h(px(120.)).child(self.field.clone()))
    }
}

fn field_bench(
    cx: &mut TestAppContext,
    multiline: bool,
) -> (Entity<FieldBench>, &mut VisualTestContext) {
    cx.update(hidegit_ui::init);
    cx.add_window_view(|window, cx| {
        let field = cx.new(|cx| {
            let field = TextField::new("Summary", window, cx);
            if multiline { field.multiline() } else { field }
        });
        field.focus_handle(cx).focus(window, cx);
        let heard = cx.subscribe(&field, |this: &mut FieldBench, _, event, _| {
            this.events.push(*event);
        });
        FieldBench {
            field,
            events: Vec::new(),
            _heard: heard,
        }
    })
}

fn text(bench: &Entity<FieldBench>, cx: &mut VisualTestContext) -> String {
    bench.read_with(cx, |bench, cx| bench.field.read(cx).text().to_owned())
}

#[gpui::test]
fn typing_lands_at_the_caret(cx: &mut TestAppContext) {
    let (view, cx) = field_bench(cx, false);
    cx.simulate_input("helo");
    cx.simulate_keystrokes("left");
    cx.simulate_input("l");
    assert_eq!(text(&view, cx), "hello");
}

/// The placeholder is drawn where the text would be, and has places of its own.
#[gpui::test]
fn typing_after_a_press_on_the_placeholder(cx: &mut TestAppContext) {
    let (view, cx) = field_bench(cx, false);
    cx.simulate_click(point(px(150.), px(10.)), Modifiers::default());
    cx.simulate_input("hello");
    assert_eq!(text(&view, cx), "hello");
}

#[gpui::test]
fn the_caret_steps_over_whole_characters(cx: &mut TestAppContext) {
    let (view, cx) = field_bench(cx, false);
    // A letter with a combining accent, and a family of four code points.
    cx.simulate_input("ae\u{301}👨‍👩‍👧z");
    cx.simulate_keystrokes("left backspace");
    assert_eq!(text(&view, cx), "ae\u{301}z");
    cx.simulate_keystrokes("backspace");
    assert_eq!(text(&view, cx), "az");
}

#[gpui::test]
fn a_selection_is_replaced_and_deleted_whole(cx: &mut TestAppContext) {
    let (view, cx) = field_bench(cx, false);
    cx.simulate_input("fix: old");
    cx.simulate_keystrokes("shift-left shift-left shift-left");
    cx.simulate_input("new");
    assert_eq!(text(&view, cx), "fix: new");
    cx.simulate_keystrokes(secondary!("a"));
    cx.simulate_keystrokes("backspace");
    assert_eq!(text(&view, cx), "");
}

#[gpui::test]
fn cut_and_paste_go_through_the_clipboard(cx: &mut TestAppContext) {
    let (view, cx) = field_bench(cx, false);
    cx.simulate_input("ab");
    cx.simulate_keystrokes(secondary!("a"));
    cx.simulate_keystrokes(secondary!("x"));
    assert_eq!(text(&view, cx), "");
    cx.simulate_keystrokes(secondary!("v"));
    cx.simulate_keystrokes(secondary!("v"));
    assert_eq!(text(&view, cx), "abab");
}

/// A token is drawn as dots, three bytes for each of its own, and stays put.
#[gpui::test]
fn a_secret_is_edited_like_any_text_and_is_given_to_nobody(cx: &mut TestAppContext) {
    let (view, cx) = field_bench(cx, false);
    view.update_in(cx, |bench, window, cx| {
        let field = cx.new(|cx| TextField::new("Token", window, cx).secret());
        field.focus_handle(cx).focus(window, cx);
        bench.field = field;
    });
    cx.simulate_input("ghp two");
    cx.simulate_keystrokes("left backspace");
    assert_eq!(text(&view, cx), "ghp to");

    // A press past the end puts the caret at the end, and not past it.
    cx.simulate_click(point(px(250.), px(10.)), Modifiers::default());
    cx.simulate_input("!");
    assert_eq!(text(&view, cx), "ghp to!");

    cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".to_owned()));
    cx.simulate_keystrokes(secondary!("a"));
    cx.simulate_keystrokes(secondary!("c"));
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("before"));
    let printed = view.read_with(cx, |bench, cx| format!("{:?}", bench.field.read(cx)));
    assert!(!printed.contains("ghp"), "{printed}");
}

#[gpui::test]
fn undo_takes_back_a_word_at_a_time(cx: &mut TestAppContext) {
    let (view, cx) = field_bench(cx, false);
    cx.simulate_input("one two");
    cx.simulate_keystrokes(secondary!("z"));
    assert_eq!(text(&view, cx), "one ");
    cx.simulate_keystrokes(secondary!("z"));
    cx.simulate_keystrokes(secondary!("z"));
    assert_eq!(text(&view, cx), "");
    cx.simulate_keystrokes(secondary!("shift-z"));
    cx.simulate_keystrokes(secondary!("shift-z"));
    cx.simulate_keystrokes(secondary!("shift-z"));
    assert_eq!(text(&view, cx), "one two");
}

#[gpui::test]
fn enter_confirms_one_line_and_breaks_several(cx: &mut TestAppContext) {
    let (view, inner) = field_bench(cx, false);
    inner.simulate_input("a");
    inner.simulate_keystrokes("enter");
    assert_eq!(text(&view, inner), "a");
    view.read_with(inner, |view, _| {
        assert_eq!(
            view.events,
            [TextFieldEvent::Edited, TextFieldEvent::Confirmed]
        );
    });

    let (view, inner) = field_bench(cx, true);
    inner.simulate_input("a");
    inner.simulate_keystrokes("enter");
    inner.simulate_input("b");
    assert_eq!(text(&view, inner), "a\nb");
    view.read_with(inner, |view, _| {
        assert!(!view.events.contains(&TextFieldEvent::Confirmed));
    });
    inner.simulate_keystrokes(secondary!("enter"));
    view.read_with(inner, |view, _| {
        assert_eq!(view.events.last(), Some(&TextFieldEvent::Confirmed));
    });
}

#[gpui::test]
fn up_and_down_move_between_lines(cx: &mut TestAppContext) {
    let (view, cx) = field_bench(cx, true);
    cx.simulate_input("one");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("two");
    cx.simulate_keystrokes("home up");
    cx.simulate_input("1");
    assert_eq!(text(&view, cx), "1one\ntwo");
    cx.simulate_keystrokes("down down");
    cx.simulate_input("!");
    assert_eq!(text(&view, cx), "1one\ntwo!");
}

#[gpui::test]
fn a_pasted_break_becomes_a_space_in_one_line(cx: &mut TestAppContext) {
    let (view, cx) = field_bench(cx, false);
    cx.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("a\r\nb\u{7}".into()));
    });
    cx.simulate_keystrokes(secondary!("v"));
    assert_eq!(text(&view, cx), "a b");
}

#[gpui::test]
fn a_disabled_field_keeps_its_text(cx: &mut TestAppContext) {
    let (view, cx) = field_bench(cx, false);
    cx.simulate_input("kept");
    view.update(cx, |view, cx| {
        view.field
            .update(cx, |field, cx| field.set_disabled(true, cx));
    });
    cx.simulate_input("more");
    cx.simulate_keystrokes("backspace");
    assert_eq!(text(&view, cx), "kept");
}

#[gpui::test]
fn typing_carries_on_after_text_is_set_from_outside(cx: &mut TestAppContext) {
    let (view, cx) = field_bench(cx, false);
    cx.simulate_input("mine");
    view.update(cx, |view, cx| {
        view.field
            .update(cx, |field, cx| field.set_text("theirs", cx));
    });
    cx.simulate_input("!");
    assert_eq!(text(&view, cx), "theirs!");
}
