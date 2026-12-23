//! A menu: under a button, or where the right button was pressed.
//!
//! It takes the keyboard while it is open, stays inside the window, and gives
//! way on Escape, on a press outside it, or once something is chosen.

use std::rc::Rc;

use gpui::{
    Anchor, App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    KeyBinding, MouseButton, Pixels, Point, Render, Role, SharedString, Subscription, Window,
    actions, anchored, deferred, div, prelude::*, px,
};

use crate::components::{Accessible as _, Reads as _, caption, marked};
use crate::icons::{Icon, icon};
use crate::motion;
use crate::theme::ActiveTheme;

const KEY_CONTEXT: &str = "Menu";

/// A long name goes on in a second line from here.
const WIDEST: f32 = 440.;

/// How much is left of an entry that is off.
const OFF: f32 = 0.45;

actions!(
    menu,
    [
        /// Highlights the next entry.
        Next,
        /// Highlights the previous entry.
        Previous,
        /// Highlights the first entry.
        First,
        /// Highlights the last entry.
        Last,
        /// Goes into the highlighted menu.
        Enter,
        /// Goes back to the menu this one is in.
        Back,
        /// Does what the highlighted entry says.
        Choose,
        /// Closes the menu.
        Dismiss
    ]
);

/// Bindings rather than a key listener: the window binds the same keys, and a
/// binding wins over a listener however deep the listener is.
pub(crate) fn bind_keys(cx: &mut App) {
    let menu = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("down", Next, menu),
        KeyBinding::new("up", Previous, menu),
        KeyBinding::new("right", Enter, menu),
        KeyBinding::new("left", Back, menu),
        KeyBinding::new("home", First, menu),
        KeyBinding::new("end", Last, menu),
        KeyBinding::new("enter", Choose, menu),
        KeyBinding::new("space", Choose, menu),
        KeyBinding::new("escape", Dismiss, menu),
        KeyBinding::new("tab", Dismiss, menu),
    ]);
}

type OnChoose = Rc<dyn Fn(&mut Window, &mut App)>;

/// One line of a [`Menu`] that does something.
#[derive(Clone)]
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
        let mut said = f.debug_tuple("MenuItem");
        said.field(&self.label);
        if self.disabled {
            said.field(&self.keys);
        }
        said.finish()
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

    /// Off if there is a reason for it, which is then beside it.
    pub fn off(mut self, why: Option<impl Into<SharedString>>) -> Self {
        if let Some(why) = why {
            self.disabled = true;
            self.keys = Some(why.into());
        }
        self
    }
}

#[derive(Debug)]
enum Entry {
    Item(MenuItem),
    /// A menu of its own, with nothing for a rule between two groups.
    Submenu(SharedString, Rc<[Option<MenuItem>]>),
    Heading(SharedString),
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
    /// The menu open beside one of the entries, and which entry that is.
    child: Option<(usize, Entity<Menu>, Subscription)>,
    /// Whether it is inside another one.
    nested: bool,
    /// Whether the pointer is over it.
    hovered: bool,
    /// Whether it closed because of a press outside it.
    outside: bool,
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
            child: None,
            nested: false,
            hovered: false,
            outside: false,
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

    /// Names what the entries after it are about.
    #[must_use]
    pub fn heading(mut self, label: impl Into<SharedString>) -> Self {
        self.entries.push(Entry::Heading(label.into()));
        self
    }

    /// Adds a menu that opens beside its name. Nothing among the items is a rule
    /// between two groups.
    #[must_use]
    pub fn submenu(mut self, label: impl Into<SharedString>, items: Vec<Option<MenuItem>>) -> Self {
        let entry = Entry::Submenu(label.into(), items.into());
        self.entries.push(entry);
        self
    }

    #[must_use]
    pub fn separator(mut self) -> Self {
        self.entries.push(Entry::Separator);
        self
    }

    /// Where the entry of this name is.
    #[cfg(test)]
    pub(crate) fn place_of(&self, label: &str) -> Option<usize> {
        let mut entries = self.entries.iter();
        entries.position(|entry| matches!(entry, Entry::Item(item) if item.label == label))
    }

    /// Why every entry is off, if it is the same for all of them. It is said once then.
    fn off_for(&self) -> Option<SharedString> {
        let mut whys = self.entries.iter().filter_map(|entry| match entry {
            Entry::Item(item) => Some(item.keys.clone().filter(|_| item.disabled)),
            Entry::Submenu(..) => Some(None),
            Entry::Heading(_) | Entry::Separator => None,
        });
        let first = whys.next()??;
        let mut others = whys.peekable();
        let is_one = others.peek().is_some() && others.all(|why| why.as_ref() == Some(&first));
        is_one.then_some(first)
    }

    fn can_choose(&self, index: usize) -> bool {
        match &self.entries[index] {
            Entry::Item(item) => !item.disabled,
            Entry::Submenu(..) => true,
            Entry::Heading(_) | Entry::Separator => false,
        }
    }

    /// Opens the menu at `index` beside it, or closes the one that is open.
    fn beside(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.child.as_ref().is_some_and(|(at, ..)| *at == index) {
            return;
        }
        self.child = None;
        cx.notify();
        let Some(Entry::Submenu(_, items)) = self.entries.get(index) else {
            return;
        };
        let items = items.clone();
        let child = cx.new(|cx| {
            let mut child = Self::new(cx);
            child.nested = true;
            items.iter().fold(child, |child, item| match item {
                Some(item) => child.item(item.clone()),
                None => child.separator(),
            })
        });
        let closed = cx.subscribe_in(
            &child,
            window,
            |this, child, _: &DismissEvent, window, cx| {
                let child = child.read(cx);
                if child.chosen || (child.outside && !this.hovered) {
                    this.chosen = child.chosen;
                    this.outside = child.outside;
                    cx.emit(DismissEvent);
                } else if !child.outside {
                    this.child = None;
                    // Now, and not once it is seen to be gone: the next key may be
                    // here before that.
                    window.focus(&this.focus, cx);
                    cx.notify();
                }
            },
        );
        self.child = Some((index, child, closed));
    }

    /// Takes the keyboard into the menu beside the highlighted entry.
    fn enter(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.beside(index, window, cx);
        if let Some((_, child, _)) = &self.child {
            child.update(cx, |child, cx| {
                window.focus(&child.focus, cx);
                child.selected = None;
                child.step(true, cx);
            });
        }
    }

    fn highlight(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        // The arrows go on from where the pointer is.
        window.focus(&self.focus, cx);
        if self.selected != Some(index) {
            self.selected = Some(index);
            cx.notify();
        }
        self.beside(index, window, cx);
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
            self.child = None;
            cx.notify();
        }
    }

    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Entry::Submenu(..)) = self.entries.get(index) {
            return self.enter(index, window, cx);
        }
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
}

/// What is beside an entry is a part of one. Alone it is a sentence.
fn sentence(why: &str) -> SharedString {
    let mut letters = why.chars();
    let first = letters.next().map(char::to_uppercase);
    let end = if why.ends_with('.') { "" } else { "." };
    let first: String = first.into_iter().flatten().collect();
    format!("{first}{}{end}", letters.as_str()).into()
}

impl Render for Menu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        // Where none has an icon there is no room to keep for one.
        let has_icons = self.entries.iter().any(|entry| match entry {
            Entry::Item(item) => item.icon.is_some(),
            _ => false,
        });
        let off_for = self.off_for();
        let is_said_once = off_for.is_some();
        let headings = self.entries.iter();
        let headings = headings.take_while(|entry| matches!(entry, Entry::Heading(_)));
        let headings = headings.count();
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
                Entry::Heading(label) => {
                    return caption(label.clone(), cx).px_2().py_1().into_any_element();
                }
                Entry::Item(item) => item,
                Entry::Submenu(label, _) => &MenuItem::new(label.clone(), |_, _| {}),
            };
            let holds = matches!(entry, Entry::Submenu(..));
            let child = self.child.as_ref().filter(|(at, ..)| *at == i);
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
                .when_some(item.keys.clone().filter(|_| item.disabled), |row, why| {
                    row.aria_description(why)
                })
                .off(item.disabled)
                // A submenu that is open has the keyboard, and what is marked in it.
                .when(self.selected == Some(i) && child.is_none(), |row| {
                    row.aria_active_descendant()
                })
                .flex()
                .items_center()
                .gap_2()
                .min_h(px(28.))
                .py_0p5()
                .px_2()
                .rounded_md()
                .text_sm()
                .text_color(ink)
                .when(self.selected == Some(i), |row| marked(row, theme))
                .when(!item.disabled, |row| {
                    row.cursor_pointer()
                        .on_mouse_move(cx.listener(move |this, _, window, cx| {
                            this.highlight(i, window, cx);
                        }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.choose(i, window, cx);
                        }))
                })
                .when(has_icons, |row| {
                    let glyph = item.icon.map(|glyph| {
                        icon(glyph, px(14.), if item.danger { ink } else { theme.muted })
                    });
                    let place = div().w(px(16.)).flex_none().children(glyph);
                    row.child(place.when(item.disabled, |icon| icon.opacity(OFF)))
                })
                // Two lines rather than a name that is cut: what tells two entries apart
                // can be at its end.
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .when(item.disabled, |label| label.opacity(OFF))
                        .child(item.label.clone()),
                )
                // Not faded with the rest: why it is off is what somebody needs then.
                .children(item.keys.clone().filter(|_| !is_said_once).map(|keys| {
                    let ink = match item.disabled {
                        true => theme.text,
                        false => theme.muted,
                    };
                    let keys = div().flex_none().pl_4().text_xs().child(keys);
                    keys.whitespace_nowrap().text_color(ink)
                }))
                .when(holds, |row| {
                    row.relative()
                        .child(icon(Icon::ChevronRight, px(12.), theme.muted))
                        .children(child.map(|(_, child, _)| {
                            // Its first entry is level with this one.
                            let beside = div().absolute().top(px(-5.)).left(gpui::relative(1.));
                            beside.child(child.clone())
                        }))
                })
                .into_any_element()
        });
        let mut rows: Vec<_> = rows.collect();
        if let Some(why) = off_for {
            let why = div()
                .reads("menu-off-for", sentence(&why))
                .debug_selector(|| "menu-off-for".into())
                .px_2()
                .pt_0p5()
                .pb_1p5()
                .text_sm()
                .text_color(theme.text);
            rows.insert(headings, why.into_any_element());
        }

        let panel = div()
            .id("menu")
            .debug_selector(|| "menu".into())
            .role(Role::Menu)
            .track_focus(&self.focus)
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &First, _, cx| {
                this.selected = None;
                this.step(true, cx);
            }))
            .on_action(cx.listener(|this, _: &Last, _, cx| {
                this.selected = None;
                this.step(false, cx);
            }))
            .on_action(cx.listener(|this, _: &Choose, window, cx| {
                if let Some(index) = this.selected {
                    this.choose(index, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Enter, window, cx| {
                if let Some(index) = this.selected
                    && matches!(this.entries[index], Entry::Submenu(..))
                {
                    this.enter(index, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Back, _, cx| {
                if this.nested {
                    cx.emit(DismissEvent);
                }
            }))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(DismissEvent)))
            .on_hover(cx.listener(|this, over: &bool, _, _| this.hovered = *over))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                // The one beside it is asked, and knows whether it was pressed.
                if this.child.is_none() {
                    this.outside = true;
                    cx.emit(DismissEvent);
                }
            }))
            // A press on the menu is not a press on what lies under it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .occlude()
            .flex()
            .flex_col()
            .min_w(px(200.))
            .max_w(px(WIDEST))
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
                .child(motion::arrives("menu-shown", -4., panel)),
        )
        .priority(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_is_off_for_a_reason_and_keeps_its_keys_without_one() {
        let item = || MenuItem::new("Push", |_, _| {}).keys("Ctrl+U");
        let on = item().off(None::<String>);
        assert!(!on.disabled);
        assert_eq!(on.keys.as_deref(), Some("Ctrl+U"));

        let off = item().off(Some("no remote"));
        assert!(off.disabled);
        assert_eq!(off.keys.as_deref(), Some("no remote"));
    }

    #[gpui::test]
    fn one_reason_for_every_entry_is_said_once(cx: &mut gpui::TestAppContext) {
        let off = |label: &'static str, why| MenuItem::new(label, |_, _| {}).off(Some(why));
        let menu = |cx: &mut gpui::TestAppContext, items: Vec<MenuItem>| {
            let menu = cx.new(|cx| items.into_iter().fold(Menu::new(cx), Menu::item));
            menu.read_with(cx, |menu, _| menu.off_for())
        };
        let same = vec![off("Pull", "no remote"), off("Push", "no remote")];
        assert_eq!(menu(cx, same).as_deref(), Some("no remote"));
        let two = vec![off("Pull", "no remote"), off("Push", "deleted")];
        assert_eq!(menu(cx, two), None);
        let one_on = vec![off("Pull", "no remote"), MenuItem::new("Push", |_, _| {})];
        assert_eq!(menu(cx, one_on), None);
        assert_eq!(menu(cx, vec![off("Pull", "no remote")]), None);

        assert_eq!(sentence("no remote"), "No remote.");
        assert_eq!(sentence("Finish it first."), "Finish it first.");
    }
}
