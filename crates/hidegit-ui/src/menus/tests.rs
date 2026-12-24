//! The button with the menus, by keyboard and pointer, and what macOS is given.

use gpui::{AppContext as _, Modifiers, TestAppContext, VisualTestContext, point, px};
use hidegit_app::Hidegit;
use hidegit_app::message::{Message, RepoMessage};

use super::*;
use crate::shell::Shell;
use crate::{keys, press_keys, sample};

struct Bench<'a> {
    model: Entity<Model>,
    cx: &'a mut VisualTestContext,
}

fn bench(cx: &mut TestAppContext, state: Hidegit) -> Bench<'_> {
    cx.update(|cx| {
        crate::init(cx);
        keys::bind(&Keymap::default(), cx);
    });
    let model = cx.new(|cx| Model::fixed(state, cx));
    let (_, cx) = cx.add_window_view({
        let model = model.clone();
        |window, cx| {
            install(&model, window, cx);
            Shell::new(model, window, cx)
        }
    });
    cx.run_until_parked();
    Bench { model, cx }
}

impl Bench<'_> {
    fn at(&mut self, selector: &'static str) -> gpui::Point<gpui::Pixels> {
        let bounds = self.cx.debug_bounds(selector);
        bounds
            .unwrap_or_else(|| panic!("{selector} was not drawn"))
            .center()
    }

    fn click(&mut self, selector: &'static str) {
        let at = self.at(selector);
        self.cx.simulate_click(at, Modifiers::default());
        self.cx.run_until_parked();
    }

    fn sent(&mut self) -> Vec<Message> {
        self.model
            .read_with(self.cx, |model, _| model.sent().to_vec())
    }

    fn is_open(&mut self) -> bool {
        self.cx.debug_bounds("menu").is_some()
    }

    fn run(&mut self, action: &dyn Action) {
        self.cx
            .update(|window, cx| window.dispatch_action(action.boxed_clone(), cx));
        self.cx.run_until_parked();
    }
}

fn is_push(message: Option<&Message>) -> bool {
    matches!(
        message,
        Some(Message::Repo(0, RepoMessage::PushRequested { .. }))
    )
}

/// The first is the application's own, and the repository's the fifth.
#[gpui::test]
#[cfg_attr(target_os = "macos", ignore = "its menus have no button")]
fn an_entry_is_chosen_with_the_keyboard(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    press_keys(bench.cx, "tab enter down down down down down right");
    // Fetch, pull, push.
    press_keys(bench.cx, "down down enter");
    assert!(is_push(bench.sent().last()));
    assert!(!bench.is_open());
}

#[gpui::test]
#[cfg_attr(target_os = "macos", ignore = "its menus have no button")]
fn left_goes_back_one_menu_and_escape_closes_it(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    let before = bench.sent().len();
    press_keys(bench.cx, "tab enter down right left down right escape");
    assert!(bench.is_open(), "only the one beside it");
    press_keys(bench.cx, "escape");
    assert!(!bench.is_open());
    assert_eq!(bench.sent().len(), before);
}

#[gpui::test]
#[cfg_attr(target_os = "macos", ignore = "its menus have no button")]
fn the_pointer_opens_what_it_is_over_and_chooses_in_it(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.click("bar-menus");
    let row = bench.at("menu-item-4");
    bench
        .cx
        .simulate_mouse_move(row, None, Modifiers::default());
    bench.cx.run_until_parked();
    // The third of the menu that opened, whose rows go by the same names.
    bench.click("menu-item-2");
    assert!(is_push(bench.sent().last()));
    assert!(!bench.is_open());

    bench.click("bar-menus");
    bench
        .cx
        .simulate_mouse_move(row, None, Modifiers::default());
    bench.cx.run_until_parked();
    // On the menu it hangs from, which stays, and then beside both.
    bench.cx.simulate_click(row, Modifiers::default());
    bench.cx.run_until_parked();
    assert!(bench.is_open());
    let before = bench.sent().len();
    let beside = bench.at("bar-search");
    bench
        .cx
        .simulate_mouse_move(beside, None, Modifiers::default());
    bench.cx.simulate_click(beside, Modifiers::default());
    bench.cx.run_until_parked();
    assert!(!bench.is_open());
    assert_eq!(
        bench.sent().len(),
        before,
        "and nothing under it is pressed"
    );
}

#[gpui::test]
#[cfg_attr(target_os = "macos", ignore = "its menus have no button")]
fn copy_and_paste_are_for_the_field_that_had_the_keyboard(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    let composer = bench.cx.debug_bounds("composer").expect("it is drawn");
    let subject = point(composer.center().x, composer.top() + px(24.));
    bench.cx.simulate_click(subject, Modifiers::default());
    bench.cx.simulate_input("a subject");
    bench.click("bar-menus");
    // Edit, and the last of it: everything is selected, and typed over.
    press_keys(bench.cx, "down down down right end enter");
    bench.cx.simulate_input("x");
    let subject = bench.model.read_with(bench.cx, |model, _| {
        model.state().app.repos[0].draft.subject.clone()
    });
    assert_eq!(subject, "x");
}

#[gpui::test]
fn nothing_runs_behind_what_has_to_be_answered(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::planning());
    let before = bench.sent().len();
    bench.run(&Choose("push".into()));
    assert_eq!(bench.sent().len(), before);
}

fn about_window(cx: &VisualTestContext) -> Option<gpui::WindowHandle<about::About>> {
    let mut windows = cx.windows().into_iter();
    windows.find_map(|window| window.downcast())
}

#[gpui::test]
fn about_opens_once_and_leaves_this_window_working(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.run(&About);
    assert_eq!(bench.cx.windows().len(), 2);
    bench.run(&About);
    assert_eq!(bench.cx.windows().len(), 2, "the same one");

    let window = about_window(bench.cx).expect("it is one of them");
    let mut about = VisualTestContext::from_window(window.into(), bench.cx);
    about.simulate_keystrokes("escape");
    about.run_until_parked();
    assert_eq!(bench.cx.windows().len(), 1);
    assert!(about_window(bench.cx).is_none());
    bench.run(&Choose("push".into()));
    assert!(!bench.sent().is_empty(), "the main window is still there");

    bench.run(&About);
    assert_eq!(bench.cx.windows().len(), 2, "and it opens again");
}

/// Windows closes it, if the press gets that far.
#[gpui::test]
#[cfg_attr(not(target_os = "windows"), ignore = "the system draws its button")]
fn a_press_on_the_close_button_of_about_is_left_to_windows(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.run(&About);
    let window = about_window(bench.cx).expect("it is open");
    let mut about = VisualTestContext::from_window(window.into(), bench.cx);
    about.run_until_parked();
    let position = about.debug_bounds("caption-close").unwrap().center();
    let press = gpui::MouseDownEvent {
        position,
        ..Default::default()
    };
    let press = gpui::InputEvent::to_platform_input(press);
    let done = about.update(|window, cx| window.dispatch_event(press, cx));
    assert!(done.propagate);
}

/// macOS prints the first chord bound to an entry's action, and turns off an
/// entry whose action nothing listens for.
#[gpui::test]
fn macos_is_given_shortcuts_and_what_is_off(cx: &mut TestAppContext) {
    let bench = bench(cx, sample::changed());
    let menus = bench.cx.read(|cx| native(&now(&bench.model, true, cx)));
    let mut entries = Vec::new();
    for item in menus.iter().flat_map(|menu| &menu.items) {
        if let MenuItem::Action { name, action, .. } = item {
            entries.push((name.clone(), action.boxed_clone()));
        }
    }
    let of = |wanted: &str| {
        let mut entries = entries.iter();
        let found = entries.find(|(name, _)| name.as_ref() == wanted);
        found
            .unwrap_or_else(|| panic!("there is no {wanted}"))
            .1
            .boxed_clone()
    };
    bench.cx.update(|window, cx| {
        assert!(window.is_action_available(of("Push").as_ref(), cx));
        assert!(!window.is_action_available(&Unavailable, cx));
        // No field has the keyboard.
        assert!(!window.is_action_available(of("Copy").as_ref(), cx));
        let keys = |wanted: &str| keys_of(of(wanted).as_ref(), cx);
        assert_eq!(keys("Push").as_deref(), Some(&*chord_label("Cmd+Shift+U")));
        assert_eq!(keys("Settings…").as_deref(), Some(&*chord_label("Cmd+,")));
        assert_eq!(keys("Undo the last commit"), None);
    });

    let mut closed = sample::repository();
    closed.app.repos.clear();
    closed.app.active = None;
    let none = cx.new(|cx| Model::fixed(closed, cx));
    let menus = cx.read(|cx| native(&now(&none, true, cx)));
    let mut items = menus.iter().flat_map(|menu| &menu.items);
    let off = items.any(|item| {
        matches!(item, MenuItem::Action { name, action, .. }
            if name.as_ref() == "Push" && action.partial_eq(&Unavailable))
    });
    assert!(off);
}

/// It is hideGit's to do, whatever has the keyboard, and nothing may have it.
#[gpui::test]
#[cfg_attr(target_os = "macos", ignore = "its menus have no button")]
fn what_needs_no_field_is_there_whatever_has_the_keyboard(cx: &mut TestAppContext) {
    for blurred in [false, true] {
        let mut bench = bench(cx, sample::changed());
        bench.click("bar-menus");
        press_keys(bench.cx, "escape");
        if blurred {
            bench.cx.update(|window, cx| window.blur(cx));
        }
        bench.click("bar-menus");
        press_keys(bench.cx, "down right enter");
        let about = about_window(bench.cx);
        let about = about.unwrap_or_else(|| panic!("blurred: {blurred}"));
        let closed = about.update(bench.cx, |_, window, _| window.remove_window());
        closed.expect("it is open");
    }
}
