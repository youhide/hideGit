//! The menus of [`hidegit_app::menus`]: the bar at the top of the screen on
//! macOS, and one menu that holds them all where a window has none.

use gpui::{
    Action, AnyWindowHandle, App, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, Menu,
    MenuItem, OsAction, PromptButton, PromptHandle, PromptLevel, PromptResponse, Render,
    RenderablePromptHandle, Role, SharedString, SystemMenuType, Window, actions, div, prelude::*,
    px,
};
use hidegit_app::commands::COMMANDS;
use hidegit_app::keymap::Keymap;
use hidegit_app::menus::{self, Line, Standard};
use hidegit_app::shortcuts::chord_label;

use crate::components::{Accessible as _, Button};
use crate::keys;
use crate::layers;
use crate::menu;
use crate::model::Model;
use crate::text_field;
use crate::theme::ActiveTheme;

actions!(
    hidegit,
    [
        /// Says what this is and which version.
        About,
        /// Leaves hideGit.
        Quit,
        Hide,
        HideOthers,
        ShowAll,
        CloseWindow,
        Minimize,
        Zoom,
        BringAllToFront,
        /// Nothing listens for it. macOS turns an entry off when nothing does,
        /// and asks about the kind of action alone, so an entry that is off
        /// carries this one.
        Unavailable
    ]
);

/// Whether the menus hang from a button, for want of a place of their own.
pub(crate) const HAS_BUTTON: bool = !cfg!(target_os = "macos");

/// Runs a menu's entry, by its id.
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = hidegit, no_json)]
pub struct Choose(pub SharedString);

/// Tells GPUI which chord runs an entry: it is what macOS prints beside it.
///
/// Bound before the window's own keys, which win when one is pressed. When the
/// window has no use for the key either, [`Choose`] finds the same reason.
pub(crate) fn bind_chords(keymap: &Keymap, cx: &mut App) {
    for command in COMMANDS {
        if let Some(chord) = keymap.chord_for(command) {
            keys::listen(chord, &Choose(command.id.into()), cx);
        }
    }
}

/// Answers what the menus ask for, and on macOS puts them at the top of the
/// screen. `window` is the one with the repositories in it.
pub(crate) fn install(model: &Entity<Model>, window: &Window, cx: &mut App) {
    listen(model, window.window_handle(), cx);
    if !cfg!(target_os = "macos") {
        cx.set_prompt_builder(prompt);
        cx.bind_keys([KeyBinding::new("ctrl-q", Quit, None)]);
        return;
    }
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-m", Minimize, None),
    ]);
    let mut shown = now(model, true, cx);
    show(&shown, cx);
    cx.observe(model, move |model, cx| {
        let menus = now(&model, true, cx);
        if menus != shown {
            show(&menus, cx);
            shown = menus;
        }
    })
    .detach();
}

fn show(menus: &[menus::Menu], cx: &mut App) {
    cx.set_menus(native(menus));
    #[cfg(target_os = "macos")]
    name_return();
}

/// GPUI gives macOS the name of a key it has no character for, and the menu
/// would say ENTER where others show ↩. A binding cannot hold the character
/// itself: GPUI splits what it is given at white space, and Return is some.
#[cfg(target_os = "macos")]
fn name_return() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSString;

    let Some(bar) =
        MainThreadMarker::new().and_then(|on| NSApplication::sharedApplication(on).mainMenu())
    else {
        return;
    };
    for menu in bar.itemArray().iter().filter_map(|top| top.submenu()) {
        for entry in menu.itemArray() {
            if entry.keyEquivalent().to_string() == "enter" {
                entry.setKeyEquivalent(&NSString::from_str("\r"));
            }
        }
    }
}

/// The menus as the application stands.
fn now(model: &Entity<Model>, mac: bool, cx: &App) -> Vec<menus::Menu> {
    let state = model.read(cx).state();
    let (app, covered) = (&state.app, layers::covers(state));
    menus::build(app.active, covered, &app.keymap, &app.text, mac)
}

fn listen(model: &Entity<Model>, main: AnyWindowHandle, cx: &mut App) {
    cx.on_action({
        let model = model.downgrade();
        move |chosen: &Choose, cx| {
            let Some(model) = model.upgrade() else { return };
            let state = model.read(cx).state();
            if layers::covers(state) {
                return;
            }
            let Some(message) = menus::message(&chosen.0, state.app.active) else {
                return;
            };
            // The window may be what is asking, and is busy until it has.
            cx.defer(move |cx| {
                let _ = main.update(cx, |_, window, cx| {
                    model.update(cx, |model, cx| model.send(message, window, cx));
                });
            });
        }
    });
    let model = model.downgrade();
    cx.on_action(move |_: &About, cx| {
        let Some(model) = model.upgrade() else { return };
        cx.defer(move |cx| {
            let text = model.read(cx).state().app.text.clone();
            let version = env!("CARGO_PKG_VERSION");
            let detail = text.fill("menu.about.detail", &[("version", &version)]);
            let close = text.get("menu.about.close").to_owned();
            let _ = main.update(cx, |_, window, cx| {
                // Whatever is answered, there is nothing more to do.
                drop(window.prompt(
                    PromptLevel::Info,
                    "hideGit",
                    Some(&detail),
                    &[PromptButton::ok(close)],
                    cx,
                ));
            });
        });
    });
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &BringAllToFront, cx| cx.activate(true));
    cx.on_action(|_: &CloseWindow, cx| in_front(cx, Window::remove_window));
    cx.on_action(|_: &Minimize, cx| in_front(cx, |window| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| in_front(cx, |window| window.zoom_window()));
}

/// Does something to the window in front, which may be the settings.
fn in_front(cx: &mut App, what: fn(&mut Window)) {
    cx.defer(move |cx| {
        if let Some(window) = cx.active_window() {
            let _ = window.update(cx, |_, window, _| what(window));
        }
    });
}

fn action(what: Standard) -> Box<dyn Action> {
    match what {
        Standard::About => Box::new(About),
        // The system fills it in, and there is nothing to run.
        Standard::Services => Box::new(Unavailable),
        Standard::Hide => Box::new(Hide),
        Standard::HideOthers => Box::new(HideOthers),
        Standard::ShowAll => Box::new(ShowAll),
        Standard::Quit => Box::new(Quit),
        Standard::CloseWindow => Box::new(CloseWindow),
        Standard::Undo => Box::new(text_field::Undo),
        Standard::Redo => Box::new(text_field::Redo),
        Standard::Cut => Box::new(text_field::Cut),
        Standard::Copy => Box::new(text_field::Copy),
        Standard::Paste => Box::new(text_field::Paste),
        Standard::SelectAll => Box::new(text_field::SelectAll),
        Standard::Minimize => Box::new(Minimize),
        Standard::Zoom => Box::new(Zoom),
        Standard::BringAllToFront => Box::new(BringAllToFront),
    }
}

/// Whether it is done to the text being typed, and to nothing without any.
fn edits(what: Standard) -> bool {
    use Standard::{Copy, Cut, Paste, Redo, SelectAll, Undo};
    matches!(what, Undo | Redo | Cut | Copy | Paste | SelectAll)
}

/// The menus as GPUI hands them to macOS.
fn native(menus: &[menus::Menu]) -> Vec<Menu> {
    let item = |line: &Line| match line {
        Line::Separator => MenuItem::separator(),
        Line::Item {
            id, label, enabled, ..
        } => {
            if *enabled {
                MenuItem::action(label.clone(), Choose((*id).into()))
            } else {
                MenuItem::action(label.clone(), Unavailable).disabled(true)
            }
        }
        Line::Standard {
            what: Standard::Services,
            label,
        } => MenuItem::os_submenu(label.clone(), SystemMenuType::Services),
        Line::Standard { what, label } => MenuItem::Action {
            name: label.clone().into(),
            action: action(*what),
            os_action: match what {
                Standard::Undo => Some(OsAction::Undo),
                Standard::Redo => Some(OsAction::Redo),
                Standard::Cut => Some(OsAction::Cut),
                Standard::Copy => Some(OsAction::Copy),
                Standard::Paste => Some(OsAction::Paste),
                Standard::SelectAll => Some(OsAction::SelectAll),
                _ => None,
            },
            checked: false,
            disabled: false,
        },
    };
    let menus = menus.iter();
    menus
        .map(|menu| Menu::new(menu.title.clone()).items(menu.lines.iter().map(item)))
        .collect()
}

/// All of them in one menu that hangs from a button, each a menu of its own.
pub(crate) fn popup(
    model: &Entity<Model>,
    menu: menu::Menu,
    window: &Window,
    cx: &App,
) -> menu::Menu {
    // What is cut or pasted is in the field the menu took the keyboard from.
    let before = window.focused(cx);
    now(model, false, cx).into_iter().fold(menu, |menu, one| {
        let items = one.lines.iter().map(|line| match line {
            Line::Separator => None,
            Line::Item {
                id,
                label,
                chord,
                enabled,
            } => {
                let run = runs(Box::new(Choose((*id).into())), before.clone());
                let item = menu::MenuItem::new(label.clone(), run).disabled(!enabled);
                Some(match chord {
                    Some(chord) => item.keys(chord_label(chord)),
                    None => item,
                })
            }
            Line::Standard { what, label } => {
                let action = action(*what);
                let heard = !edits(*what)
                    || before.as_ref().is_some_and(|before| {
                        window.is_action_available_in(action.as_ref(), before, cx)
                    });
                let keys = keys_of(action.as_ref(), cx);
                let run = runs(action, before.clone());
                let item = menu::MenuItem::new(label.clone(), run).disabled(!heard);
                Some(match keys {
                    Some(keys) => item.keys(keys),
                    None => item,
                })
            }
        });
        menu.submenu(one.title, items.collect())
    })
}

/// Gives the keyboard back, and runs the action from there.
fn runs(
    action: Box<dyn Action>,
    before: Option<FocusHandle>,
) -> impl Fn(&mut Window, &mut App) + 'static {
    move |window, cx| {
        if let Some(before) = &before {
            window.focus(before, cx);
        }
        window.dispatch_action(action.boxed_clone(), cx);
    }
}

/// The first key bound to an action, spelled as the shortcut reference does.
fn keys_of(action: &dyn Action, cx: &App) -> Option<String> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let binding = keymap.bindings_for_action(action).next()?;
    let [stroke] = binding.keystrokes() else {
        return None;
    };
    let held = stroke.modifiers();
    let mut keys = String::new();
    for (held, name) in [
        (held.control || held.platform, "Cmd+"),
        (held.alt, "Alt+"),
        (held.shift, "Shift+"),
    ] {
        if held {
            keys += name;
        }
    }
    Some(chord_label(&(keys + &stroke.key().to_uppercase())))
}

/// A question the system would ask on macOS, asked in the window.
struct Prompt {
    message: SharedString,
    detail: Option<SharedString>,
    answers: Vec<SharedString>,
    focus: FocusHandle,
}

fn prompt(
    _: PromptLevel,
    message: &str,
    detail: Option<&str>,
    answers: &[PromptButton],
    handle: PromptHandle,
    window: &mut Window,
    cx: &mut App,
) -> RenderablePromptHandle {
    let answers = answers.iter().map(|answer| answer.label().clone());
    let prompt = cx.new(|cx| Prompt {
        message: message.to_owned().into(),
        detail: detail.map(|detail| detail.to_owned().into()),
        answers: answers.collect(),
        focus: cx.focus_handle(),
    });
    handle.with_view(prompt, window, cx)
}

impl EventEmitter<PromptResponse> for Prompt {}

impl Focusable for Prompt {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Prompt {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let answers = self.answers.iter().enumerate().map(|(at, answer)| {
            let button = Button::new(("prompt-answer", at), answer.clone())
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(PromptResponse(at))));
            if at == 0 { button.primary() } else { button }
        });
        div()
            .size_full()
            .bg(gpui::black().opacity(0.4))
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .id("prompt")
                    .debug_selector(|| "prompt".into())
                    .role(Role::Dialog)
                    .modal()
                    .track_focus(&self.focus)
                    // Escape and Enter both leave: there is one answer.
                    .on_key_down(cx.listener(|_, event: &gpui::KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "escape" | "enter") {
                            cx.stop_propagation();
                            cx.emit(PromptResponse(0));
                        }
                    }))
                    .w(px(360.))
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.divider)
                    .bg(theme.bar)
                    .shadow_lg()
                    .text_sm()
                    .text_color(theme.text)
                    .child(
                        div()
                            .text_base()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(self.message.clone()),
                    )
                    .children(self.detail.clone())
                    .child(div().flex().justify_end().gap_2().children(answers)),
            )
    }
}

#[cfg(test)]
mod tests;
