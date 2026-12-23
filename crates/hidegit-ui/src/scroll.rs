//! Scrolling with the keyboard what the wheel scrolls, and the bar that says how much
//! more there is.

use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Canvas, Div, ElementId, Entity, Hitbox, HitboxBehavior, KeyDownEvent, ListState,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, ScrollHandle, Stateful,
    UniformListScrollHandle, Window, canvas, fill, point, prelude::*, px, size,
};
use hidegit_app::keyboard::key::{Key, Named};
use hidegit_app::shortcuts;

use crate::keys::Press;
use crate::theme::Theme;

const LINE: f32 = 40.;

/// Puts `element` in the tab order, and lets the keys that move around scroll
/// `handle` while it has the keyboard. It needs a border, which shows that.
pub(crate) fn reachable(
    element: Stateful<Div>,
    handle: impl Scrolls,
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
pub(crate) fn by(handle: &impl Scrolls, key: Named) -> bool {
    let page = handle.seen() * 0.8;
    let (at, most) = handle.at();
    let to = match key {
        Named::ArrowDown => at + px(LINE),
        Named::ArrowUp => at - px(LINE),
        Named::PageDown => at + page,
        Named::PageUp => at - page,
        Named::Home => px(0.),
        Named::End => {
            handle.end();
            return true;
        }
        Named::ArrowRight | Named::ArrowLeft => {
            let is_right = key == Named::ArrowRight;
            handle.aside(px(if is_right { LINE } else { -LINE }));
            return true;
        }
        _ => return false,
    };
    handle.go(to.clamp(px(0.), most.max(px(0.))));
    true
}

/// What the keys and a scrollbar scroll.
pub(crate) trait Scrolls: Clone + 'static {
    /// How far it is scrolled, and how far it can be. Both downwards from nothing.
    fn at(&self) -> (Pixels, Pixels);
    fn go(&self, to: Pixels);
    /// How high the part of it is that is seen.
    fn seen(&self) -> Pixels;
    fn end(&self) {
        self.go(self.at().1);
    }
    /// Scrolls to the right, where there is something.
    fn aside(&self, _by: Pixels) {}
    /// The keeping still of its height, while somebody holds the bar.
    fn held(&self, _is_held: bool) {}
}

impl Scrolls for ScrollHandle {
    fn at(&self) -> (Pixels, Pixels) {
        (-self.offset().y, self.max_offset().y)
    }

    fn go(&self, to: Pixels) {
        self.set_offset(point(self.offset().x, -to));
    }

    fn seen(&self) -> Pixels {
        self.bounds().size.height
    }

    fn aside(&self, by: Pixels) {
        let (at, most) = (self.offset(), self.max_offset().x);
        self.set_offset(point((at.x - by).clamp(-most, px(0.)), at.y));
    }
}

impl Scrolls for UniformListScrollHandle {
    fn at(&self) -> (Pixels, Pixels) {
        self.0.borrow().base_handle.at()
    }

    fn go(&self, to: Pixels) {
        self.0.borrow().base_handle.go(to);
    }

    fn seen(&self) -> Pixels {
        self.0.borrow().base_handle.seen()
    }
}

impl Scrolls for ListState {
    fn at(&self) -> (Pixels, Pixels) {
        let at = -self.scroll_px_offset_for_scrollbar().y;
        (at, self.max_offset_for_scrollbar().y)
    }

    fn go(&self, to: Pixels) {
        self.set_offset_from_scrollbar(point(px(0.), -to));
    }

    fn seen(&self) -> Pixels {
        self.viewport_bounds().size.height
    }

    fn end(&self) {
        // How high the lines before it are is only known once they were drawn.
        self.scroll_to_end();
    }

    fn held(&self, is_held: bool) {
        match is_held {
            true => self.scrollbar_drag_started(),
            false => self.scrollbar_drag_ended(),
        }
    }
}

/// How wide the bar is, and the strip at the edge where it can be taken.
const BAR: f32 = 6.;
const STRIP: f32 = 12.;
/// How long it stays after something was scrolled.
const STAYS: Duration = Duration::from_millis(900);

#[derive(Default)]
struct Held {
    /// Where in the bar the pointer took it.
    from: Option<Pixels>,
    /// Where it was scrolled to when it was drawn last, and when that changed.
    last: Pixels,
    moved: Option<Instant>,
    is_over: bool,
    /// Whether something waits to take it away again.
    waits: bool,
}

/// A thin bar over the right edge of what `what` scrolls, for the last child of an element
/// that is `relative` and as large. It takes no room, and is there while the pointer is
/// over the element or something was just scrolled.
pub(crate) fn bar(
    id: impl Into<ElementId>,
    what: impl Scrolls,
    theme: Theme,
    window: &mut Window,
    cx: &mut App,
) -> Canvas<Hitbox> {
    let held = window.use_keyed_state(id, cx, |_, _| Held::default());
    let before = |bounds: Bounds<Pixels>, window: &mut Window, _: &mut App| {
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    };
    canvas(before, move |bounds, whole, window, cx| {
        paint(&what, &held, bounds, &whole, theme, window, cx);
    })
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Where the bar is in `bounds`: its top and its height.
fn thumb(bounds: Bounds<Pixels>, (at, most): (Pixels, Pixels)) -> (Pixels, Pixels) {
    let height = bounds.size.height;
    let long = (height * (height / (height + most)))
        .max(px(24.))
        .min(height);
    (bounds.top() + (height - long) * (at / most), long)
}

fn paint<S: Scrolls>(
    what: &S,
    held: &Entity<Held>,
    bounds: Bounds<Pixels>,
    whole: &Hitbox,
    theme: Theme,
    window: &mut Window,
    cx: &mut App,
) {
    let (at, most) = what.at();
    if most <= px(0.5) || bounds.size.height <= px(0.) {
        return;
    }
    let (top, long) = thumb(bounds, (at.clamp(px(0.), most), most));
    let left = bounds.right() - px(BAR + 2.);
    let bar = Bounds::new(point(left, top), size(px(BAR), long));
    let strip = Bounds::new(
        point(bounds.right() - px(STRIP), bounds.top()),
        size(px(STRIP), bounds.size.height),
    );
    let is_over = whole.is_hovered(window);
    let shown = held.update(cx, |held, _| {
        if held.last != at {
            held.moved = Some(Instant::now());
            held.last = at;
        }
        held.is_over = is_over;
        let is_fresh = held.moved.is_some_and(|moved| moved.elapsed() < STAYS);
        (
            is_over || is_fresh || held.from.is_some(),
            is_fresh,
            held.from.is_some(),
        )
    });
    let (is_shown, is_fresh, is_held) = shown;
    if is_shown {
        let is_near = is_held || strip.contains(&window.mouse_position()) && is_over;
        let color = theme.muted.opacity(if is_near { 0.9 } else { 0.6 });
        window.paint_quad(fill(bar, color).corner_radii(px(BAR / 2.)));
    }
    let view = window.current_view();
    if is_fresh && !is_over && !is_held && !held.read(cx).waits {
        // Nothing else would draw the window when it is time for it to go.
        held.update(cx, |held, _| held.waits = true);
        let held = held.clone();
        window
            .spawn(cx, async move |cx| {
                cx.background_executor().timer(STAYS).await;
                let over = cx.update(|_, cx| {
                    held.update(cx, |held, _| held.waits = false);
                    cx.notify(view);
                });
                over.ok();
            })
            .detach();
    }

    let to = {
        let what = what.clone();
        move |y: Pixels, from: Pixels| {
            let room = bounds.size.height - long;
            let part = ((y - from - bounds.top()) / room).clamp(0., 1.);
            what.go(most * part);
        }
    };
    window.on_mouse_event({
        let (what, held, whole) = (what.clone(), held.clone(), whole.clone());
        let to = to.clone();
        move |event: &MouseDownEvent, phase, window, cx| {
            let is_here = strip.contains(&event.position) && whole.is_hovered(window);
            if !phase.capture() || event.button != MouseButton::Left || !is_here {
                return;
            }
            // Taken where it is, or brought to where the press is.
            let from = match bar.dilate(px(2.)).contains(&event.position) {
                true => event.position.y - top,
                false => long / 2.,
            };
            what.held(true);
            to(event.position.y, from);
            held.update(cx, |held, _| held.from = Some(from));
            cx.stop_propagation();
            cx.notify(view);
        }
    });
    window.on_mouse_event({
        let (held, whole) = (held.clone(), whole.clone());
        move |event: &MouseMoveEvent, phase, window, cx| {
            if !phase.capture() {
                return;
            }
            let (from, was_over) = (held.read(cx).from, held.read(cx).is_over);
            if let Some(from) = from {
                to(event.position.y, from);
                cx.stop_propagation();
                cx.notify(view);
            } else if whole.is_hovered(window) != was_over {
                cx.notify(view);
            }
        }
    });
    window.on_mouse_event({
        let (what, held) = (what.clone(), held.clone());
        move |_: &MouseUpEvent, phase, _, cx| {
            if phase.capture() && held.read(cx).from.is_some() {
                what.held(false);
                held.update(cx, |held, _| held.from = None);
                cx.stop_propagation();
                cx.notify(view);
            }
        }
    });
}
