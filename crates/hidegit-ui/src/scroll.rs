//! Scrolling with the keyboard what the wheel scrolls.

use gpui::{Div, KeyDownEvent, ScrollHandle, Stateful, point, prelude::*, px};
use hidegit_app::keyboard::key::{Key, Named};
use hidegit_app::shortcuts;

use crate::keys::Press;
use crate::theme::Theme;

const LINE: f32 = 40.;

/// Puts `element` in the tab order, and lets the keys that move around scroll
/// `handle` while it has the keyboard. It needs a border, which shows that.
pub(crate) fn reachable(
    element: Stateful<Div>,
    handle: ScrollHandle,
    theme: Theme,
) -> Stateful<Div> {
    element
        .tab_index(0)
        .focus_visible(move |style| style.border_color(theme.accent))
        .on_action({
            let handle = handle.clone();
            move |press: &Press, window, cx| match shortcuts::parse(&press.0) {
                Some((Key::Named(key), modifiers)) if !modifiers.command() && by(&handle, key) => {
                    window.refresh();
                }
                _ => cx.propagate(),
            }
        })
        // The window has no use for these, so nothing listens for them.
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let key = match event.keystroke.key.as_str() {
                "home" => Named::Home,
                "end" => Named::End,
                "left" => Named::ArrowLeft,
                "right" => Named::ArrowRight,
                _ => return,
            };
            if !event.keystroke.modifiers.modified() && by(&handle, key) {
                cx.stop_propagation();
                window.refresh();
            }
        })
}

/// Scrolls as far as `key` says, and says whether it is a key that scrolls.
pub(crate) fn by(handle: &ScrollHandle, key: Named) -> bool {
    let page = handle.bounds().size.height * 0.8;
    let most = handle.max_offset();
    let (x, y) = match key {
        Named::ArrowDown => (px(0.), px(-LINE)),
        Named::ArrowUp => (px(0.), px(LINE)),
        Named::ArrowRight => (px(-LINE), px(0.)),
        Named::ArrowLeft => (px(LINE), px(0.)),
        Named::PageDown => (px(0.), -page),
        Named::PageUp => (px(0.), page),
        Named::End => (px(0.), -most.y),
        Named::Home => (px(0.), most.y),
        _ => return false,
    };
    let at = handle.offset();
    handle.set_offset(point(
        (at.x + x).clamp(-most.x, px(0.)),
        (at.y + y).clamp(-most.y, px(0.)),
    ));
    true
}
