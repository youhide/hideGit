//! The keyboard, and the pointer while a divider is held.
//!
//! What a key means is [`hidegit_app::app::Keys`]'s to say, with everything that
//! depends on: which layer is up, which chord is pending, what `[shortcuts]`
//! moved. GPUI has to be told beforehand which keys to listen for, so every chord
//! hideGit knows is bound to one action that carries the chord, and the question
//! is asked when it is pressed.

use std::rc::Rc;

use gpui::{
    Action, App, Div, Entity, FocusHandle, InteractiveElement as _, KeyBinding, KeyDownEvent,
    MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement as _, Role, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Window, canvas, div,
};
use hidegit_app::Message;
use hidegit_app::keyboard::Modifiers;
use hidegit_app::keyboard::key::{Key, Named};
use hidegit_app::keymap::Keymap;
use hidegit_app::message::{LayoutMessage, RepoMessage};
use hidegit_app::shortcuts;

use crate::menus;
use crate::model::Model;

/// The key context every hideGit binding applies in.
pub const CONTEXT: &str = "hideGit";

/// A chord was pressed, spelled as the shortcut reference spells it.
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = hidegit, no_json)]
pub struct Press(pub SharedString);

/// Listens for every chord hideGit ships with and every one the user added.
pub fn bind(keymap: &Keymap, cx: &mut App) {
    menus::bind_chords(keymap, cx);
    let mut chords: Vec<&str> = shortcuts::built_in_chords();
    chords.extend(keymap.chords());
    chords.sort_unstable();
    chords.dedup();

    for chord in chords {
        listen(chord, &Press(chord.to_owned().into()), cx);
    }
}

/// Binds a chord to an action, in every way a keyboard may report it.
pub(crate) fn listen(chord: &str, action: &dyn Action, cx: &mut App) {
    let context = gpui::KeyBindingContextPredicate::parse(CONTEXT)
        .map(Rc::new)
        .expect("the context is a plain identifier");
    let mut bindings = Vec::new();
    for keystroke in keystrokes(chord) {
        let (action, context) = (action.boxed_clone(), Some(context.clone()));
        match KeyBinding::load(&keystroke, action, context, false, None, cx) {
            Ok(binding) => bindings.push(binding),
            Err(error) => tracing::warn!(chord, %error, "this chord cannot be listened for"),
        }
    }
    cx.bind_keys(bindings);
}

/// A chord in GPUI's spelling, once for each way a keyboard may report it.
fn keystrokes(chord: &str) -> Vec<String> {
    let Some((key, modifiers)) = shortcuts::parse(chord) else {
        return Vec::new();
    };

    let mut prefix = String::new();
    if modifiers.command() {
        prefix += "secondary-";
    }

    let key = match key {
        Key::Named(named) => match named {
            Named::Enter => "enter",
            Named::Escape => "escape",
            Named::Space => "space",
            Named::Tab => "tab",
            Named::Backspace => "backspace",
            Named::Delete => "delete",
            Named::ArrowUp => "up",
            Named::ArrowDown => "down",
            Named::ArrowLeft => "left",
            Named::ArrowRight => "right",
            Named::PageUp => "pageup",
            Named::PageDown => "pagedown",
            Named::Home => "home",
            Named::End => "end",
        }
        .to_owned(),
        Key::Character(c) => c,
        Key::Unidentified => return Vec::new(),
    };

    let mut ways = vec![if modifiers.shift() {
        format!("{prefix}shift-{key}")
    } else {
        format!("{prefix}{key}")
    }];
    let is_letter = key.len() == 1 && key.chars().all(char::is_alphabetic);
    if modifiers.shift() && !is_letter && key.len() == 1 {
        // A layout may report the character Shift produced and drop the Shift.
        ways.push(format!("{prefix}{key}"));
    }
    if is_letter && !modifiers.shift() && !modifiers.command() {
        // `J` and `j` are one binding, with Shift held or Caps Lock on.
        ways.push(format!("shift-{key}"));
    }
    ways
}

/// Goes through the controls of a window that has no other use for Tab. The main one asks
/// the application first.
pub(crate) fn step_with_tab(event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
    if event.keystroke.key != "tab" {
        return;
    }
    cx.stop_propagation();
    if event.keystroke.modifiers.shift {
        window.focus_prev(cx);
    } else {
        window.focus_next(cx);
    }
}

/// Between a list and what is open from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    In,
    Out,
}

/// The outermost element of the window: everything else goes inside it.
///
/// `focus` is what has the keyboard when no field does. `step` moves the selection
/// of the list on screen, and says whether it did: when not, the history moves.
/// `turn` hears Enter and Escape when they mean nothing to the application.
///
/// It has a role, because what a screen reader is told has the keyboard is then the
/// selected row in it, and else nothing.
pub fn shell(
    model: &Entity<Model>,
    focus: &FocusHandle,
    step: impl Fn(i32, &mut Window, &mut App) -> bool + 'static,
    turn: impl Fn(Turn, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let pressed = {
        let (model, focus) = (model.clone(), focus.clone());
        move |press: &Press, window: &mut Window, cx: &mut App| {
            pressed(&model, &focus, &step, &turn, &press.0, window, cx);
        }
    };
    let unbound = {
        let model = model.clone();
        move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
            unbound(&model, event, window, cx);
        }
    };

    div()
        .id("window")
        .role(Role::Pane)
        .size_full()
        .relative()
        .key_context(CONTEXT)
        .track_focus(focus)
        .on_action(pressed)
        .on_key_down(unbound)
        .child(pointer(model.clone()))
}

fn pressed(
    model: &Entity<Model>,
    focus: &FocusHandle,
    step: &dyn Fn(i32, &mut Window, &mut App) -> bool,
    turn: &dyn Fn(Turn, &mut Window, &mut App),
    chord: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let Some((key, modifiers)) = shortcuts::parse(chord) else {
        return cx.propagate();
    };

    let app = model.read(cx);
    // `editing` turns true only once something has been typed, because focus was
    // once impossible to see. Here it can be seen, so a field gets its first
    // character as well as the rest. What moves around or leaves it still counts.
    let types = matches!(key, Key::Character(_) | Key::Named(Named::Space));
    if types && !modifiers.command() && app.is_typing(window) {
        return cx.propagate();
    }

    // They press the button or tick the checkbox that has the keyboard.
    let presses = matches!(key, Key::Named(Named::Space | Named::Enter));
    if presses && !modifiers.command() && !focus.is_focused(window) {
        return cx.propagate();
    }

    // Every control can be reached, in the order they are drawn.
    if key == Key::Named(Named::Tab) && !modifiers.command() && app.state().app.chord.is_none() {
        return if modifiers.shift() {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        };
    }

    let typing = app.is_typing(window);
    let message = app.state().keys().press(&key, modifiers);
    let moves = matches!(message, Message::Repo(_, RepoMessage::SelectionMoved(_)));
    if moves && !typing {
        // The keyboard is in the list then, which is where a screen reader looks for
        // the row that is selected.
        window.focus(focus, cx);
    }
    if let Message::Repo(_, RepoMessage::SelectionMoved(by)) = message
        && step(by, window, cx)
    {
        return;
    }
    if message.is_nothing() && !modifiers.command() {
        match key {
            Key::Named(Named::Enter) => return turn(Turn::In, window, cx),
            Key::Named(Named::Escape) => return turn(Turn::Out, window, cx),
            _ => {}
        }
    }
    if message.is_nothing() {
        // Not hideGit's after all, so whatever has focus may want it.
        return cx.propagate();
    }
    model.update(cx, |model, cx| model.send(message, window, cx));
}

/// A key nothing is bound to, which still ends a chord that was waiting for one.
fn unbound(model: &Entity<Model>, _event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
    let app = model.read(cx).state();
    if app.app.chord.is_none() {
        return;
    }
    let message = app.keys().press(&Key::Unidentified, Modifiers::default());
    cx.stop_propagation();
    model.update(cx, |model, cx| model.send(message, window, cx));
}

/// Reports the pointer from wherever in the window it is.
///
/// Heard by the window rather than by the divider: a fast drag leaves a divider a
/// few pixels wide behind at once, and has to keep moving it. And always, not only
/// while one is held: a tap lets go of it before the window is drawn again.
fn pointer(model: Entity<Model>) -> impl gpui::IntoElement {
    let is_held = |model: &Entity<Model>, cx: &App| model.read(cx).state().app.layout.is_dragging();
    let paint = move |_, (), window: &mut Window, _: &mut App| {
        window.on_mouse_event({
            let model = model.clone();
            move |event: &MouseMoveEvent, phase, window, cx| {
                if phase.capture() && is_held(&model, cx) {
                    let x = (event.position.x - crate::chrome::left(window)).into();
                    // Let go of where the window could not hear it.
                    let message = match event.pressed_button {
                        Some(MouseButton::Left) => LayoutMessage::Dragged(x),
                        _ => LayoutMessage::Released,
                    };
                    say(&model, message, window, cx);
                }
            }
        });
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase.capture() && event.button == MouseButton::Left && is_held(&model, cx) {
                say(&model, LayoutMessage::Released, window, cx);
            }
        });
    };
    canvas(|_, _, _| (), paint).absolute().size_0()
}

fn say(model: &Entity<Model>, message: LayoutMessage, window: &mut Window, cx: &mut App) {
    model.update(cx, |model, cx| {
        model.send(Message::Layout(message), window, cx);
    });
}

#[cfg(test)]
mod tests {
    use gpui::{Keystroke, OperatingSystem};

    use super::*;

    #[test]
    fn gpui_understands_every_chord_that_ships() {
        for chord in shortcuts::built_in_chords() {
            let ways = keystrokes(chord);
            assert!(!ways.is_empty(), "{chord} is bound to nothing");
            for way in ways {
                let understood = Keystroke::parse_with_os(&way, OperatingSystem::Mac).is_ok();
                assert!(understood, "{chord} became {way}");
            }
        }
    }

    #[test]
    fn a_chord_is_spelled_the_ways_a_keyboard_reports_it() {
        assert_eq!(keystrokes("Cmd+Shift+E"), ["secondary-shift-e"]);
        assert_eq!(keystrokes("J"), ["j", "shift-j"]);
        assert_eq!(
            keystrokes("Cmd+Shift+."),
            ["secondary-shift-.", "secondary-."]
        );
    }
}
