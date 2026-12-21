//! A menu: under a button, or where the right button was pressed.
//!
//! It takes the keyboard while it is open, stays inside the window, and gives
//! way on Escape, on a press outside it, or once something is chosen.

use std::rc::Rc;

use gpui::{
    Anchor, App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, IntoElement,
    KeyDownEvent, MouseButton, Pixels, Point, Render, Role, SharedString, Window, anchored,
    deferred, div, prelude::*, px,
};

use crate::icons::{Icon, icon};
use crate::theme::ActiveTheme;

type OnChoose = Rc<dyn Fn(&mut Window, &mut App)>;

/// One line of a [`Menu`] that does something.
#[must_use]
pub struct MenuItem {
    label: SharedString,
    icon: Option<Icon>,
    keys: Option<SharedString>,
    danger: bool,
    disabled: bool,
    on_choose: OnChoose,
}

impl std::fmt::Debug for MenuItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("MenuItem").field(&self.label).finish()
    }
}

impl MenuItem {
    pub fn new(
        label: impl Into<SharedString>,
        on_choose: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            icon: None,
            keys: None,
            danger: false,
            disabled: false,
            on_choose: Rc::new(on_choose),
        }
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn keys(mut self, keys: impl Into<SharedString>) -> Self {
        self.keys = Some(keys.into());
        self
    }

    /// Marks an action that loses something.
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

#[derive(Debug)]
enum Entry {
    Item(MenuItem),
    Separator,
}

/// An open menu. Drop the entity to close it; it emits [`DismissEvent`] when it
/// wants to be.
#[derive(Debug)]
pub struct Menu {
    entries: Vec<Entry>,
    /// The highlighted entry. Nothing until the keyboard or the pointer picks.
    selected: Option<usize>,
    focus: FocusHandle,
    /// Where it hangs from: the parent element, or this point in the window.
    position: Option<Point<Pixels>>,
    chosen: bool,
}

impl EventEmitter<DismissEvent> for Menu {}

/// Focus the menu as soon as it is created: it has no keyboard until then.
impl Focusable for Menu {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Menu {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            entries: Vec::new(),
            selected: None,
            focus: cx.focus_handle(),
            position: None,
            chosen: false,
        }
    }

    /// Whether it closed because something in it was chosen.
    pub fn was_chosen(&self) -> bool {
        self.chosen
    }

    /// Opens at a point in the window, as a context menu does.
    #[must_use]
    pub fn at(mut self, position: Point<Pixels>) -> Self {
        self.position = Some(position);
        self
    }

    #[must_use]
    pub fn item(mut self, item: MenuItem) -> Self {
        self.entries.push(Entry::Item(item));
        self
    }

    #[must_use]
    pub fn separator(mut self) -> Self {
        self.entries.push(Entry::Separator);
        self
    }

    fn can_choose(&self, index: usize) -> bool {
        matches!(&self.entries[index], Entry::Item(item) if !item.disabled)
    }

    /// Moves the highlight to the next entry that can be chosen, wrapping.
    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.entries.len();
        let mut order: Vec<usize> = match (self.selected, forward) {
            (Some(at), true) => (at + 1..count).chain(0..=at).collect(),
            (Some(at), false) => (at..count).chain(0..at).collect(),
            (None, _) => (0..count).collect(),
        };
        if !forward {
            order.reverse();
        }
        if let Some(next) = order.into_iter().find(|index| self.can_choose(*index)) {
            self.selected = Some(next);
            cx.notify();
        }
    }

    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Entry::Item(item)) = self.entries.get(index) else {
            return;
        };
        if item.disabled {
            return;
        }
        let on_choose = item.on_choose.clone();
        self.chosen = true;
        cx.emit(DismissEvent);
        // After this update, so the handler is free to touch whatever owns the
        // menu, and to open something in its place.
        window.defer(cx, move |window, cx| on_choose(window, cx));
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "down" => self.step(true, cx),
            "up" => self.step(false, cx),
            "home" => {
                self.selected = None;
                self.step(true, cx);
            }
            "end" => {
                self.selected = None;
                self.step(false, cx);
            }
            "enter" | "space" => {
                if let Some(index) = self.selected {
                    self.choose(index, window, cx);
                }
            }
            "escape" | "tab" => cx.emit(DismissEvent),
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for Menu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let rows = self.entries.iter().enumerate().map(|(i, entry)| {
            let item = match entry {
                Entry::Separator => {
                    return div()
                        .h(px(1.))
                        .my_1()
                        .mx_2()
                        .bg(theme.border)
                        .into_any_element();
                }
                Entry::Item(item) => item,
            };
            let ink = if item.danger {
                theme.danger
            } else {
                theme.text
            };
            div()
                .id(("menu-item", i))
                .debug_selector(|| format!("menu-item-{i}"))
                .role(Role::MenuItem)
                .aria_label(item.label.clone())
                .flex()
                .items_center()
                .gap_2()
                .h(px(28.))
                .px_2()
                .rounded_md()
                .text_sm()
                .text_color(ink)
                .whitespace_nowrap()
                .when(self.selected == Some(i), |row| row.bg(theme.hover))
                .when(item.disabled, |row| row.opacity(0.45))
                .when(!item.disabled, |row| {
                    row.cursor_pointer()
                        .on_mouse_move(cx.listener(move |this, _, _, cx| {
                            if this.selected != Some(i) {
                                this.selected = Some(i);
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.choose(i, window, cx);
                        }))
                })
                .child(
                    div()
                        .w(px(16.))
                        .flex_none()
                        .children(item.icon.map(|glyph| {
                            icon(glyph, px(14.), if item.danger { ink } else { theme.muted })
                        })),
                )
                .child(div().flex_1().child(item.label.clone()))
                .children(
                    item.keys
                        .clone()
                        .map(|keys| div().pl_4().text_xs().text_color(theme.muted).child(keys)),
                )
                .into_any_element()
        });

        let panel = div()
            .id("menu")
            .debug_selector(|| "menu".into())
            .role(Role::Menu)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
            // A press on the menu is not a press on what lies under it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .occlude()
            .flex()
            .flex_col()
            .min_w(px(200.))
            .p_1()
            .rounded_lg()
            .border_1()
            .border_color(theme.divider)
            .bg(theme.bar)
            .shadow_lg()
            .children(rows);

        deferred(
            anchored()
                .anchor(Anchor::TopLeft)
                .when_some(self.position, |anchored, at| anchored.position(at))
                .snap_to_window_with_margin(px(8.))
                .child(panel),
        )
        .priority(1)
    }
}
