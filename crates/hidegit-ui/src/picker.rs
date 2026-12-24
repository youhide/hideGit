//! A panel that finds one thing among many: a search field over one or more
//! lists, and what else can be done underneath.
//!
//! The repository list and the branch selector are both this. The keyboard stays
//! in the search field: up and down move through the rows, Enter takes one, and
//! Escape clears the field and then closes. Tab goes through the panel's own
//! controls and does not leave it.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{
    App, Bounds, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    KeyBinding, MouseButton, Pixels, Point, Render, Role, ScrollStrategy, SharedString,
    Subscription, UniformListScrollHandle, WeakFocusHandle, Window, actions, anchored, canvas,
    deferred, div, point, prelude::*, px, relative, uniform_list,
};
use hidegit_app::keyboard::key::{Key, Named};
use hidegit_app::shortcuts;

use crate::components::{
    Accessible as _, Button, Cut, IconButton, Reads as _, Segmented, Tone, Tooltip, caption,
    marked, spoken,
};
use crate::icons::{Icon, icon};
use crate::keys::Press;
use crate::menu::Menu;
use crate::motion;
use crate::scroll;
use crate::text_field::{self, TextField, TextFieldEvent};
use crate::theme::ActiveTheme;

type OnChoose = Rc<dyn Fn(&mut Window, &mut App)>;
type FillMenu = Rc<dyn Fn(Menu) -> Menu>;

const KEY_CONTEXT: &str = "Picker";

actions!(
    picker,
    [
        /// Moves to the next control of the panel.
        Next,
        /// Moves to the previous control of the panel.
        Previous,
        /// Marks the next row, from a control that is not the field.
        Down,
        /// Marks the previous row, from a control that is not the field.
        Up,
        /// Clears the search, or closes the panel.
        Dismiss,
        /// Opens the menu of the row that is marked.
        OpenMenu
    ]
);

pub(crate) fn bind_keys(cx: &mut App) {
    let picker = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("tab", Next, picker),
        KeyBinding::new("shift-tab", Previous, picker),
        KeyBinding::new("down", Down, picker),
        KeyBinding::new("up", Up, picker),
        KeyBinding::new("escape", Dismiss, picker),
        KeyBinding::new("shift-f10", OpenMenu, picker),
        KeyBinding::new("menu", OpenMenu, picker),
    ]);
}

const ROW: f32 = 30.;
/// The button at the end of a row, with what else can be done.
const MORE: f32 = 20.;
/// The last is cut in half where there are more, which says so.
const MOST_ROWS: f32 = 11.5;

/// One thing that can be found.
#[must_use]
pub struct Row {
    label: SharedString,
    detail: Option<SharedString>,
    section: Option<SharedString>,
    icon: Icon,
    marks: Vec<Option<Mark>>,
    current: bool,
    disabled: bool,
    on_choose: OnChoose,
    menu: Option<FillMenu>,
}

/// Something about a row that is read down the list, always in the same place.
#[derive(Clone, Debug)]
pub struct Mark {
    pub icon: Icon,
    pub tone: Tone,
    /// What it says in words. A colour is not enough to tell two apart.
    pub label: SharedString,
}

impl std::fmt::Debug for Row {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Row").field(&self.label).finish()
    }
}

impl Row {
    pub fn new(
        icon: Icon,
        label: impl Into<SharedString>,
        on_choose: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            detail: None,
            section: None,
            icon,
            marks: Vec::new(),
            current: false,
            disabled: false,
            on_choose: Rc::new(on_choose),
            menu: None,
        }
    }

    /// Said at the end of the row, and searched along with the label.
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Marks at the end of the row. An empty place keeps the others aligned.
    pub fn marks(mut self, marks: impl IntoIterator<Item = Option<Mark>>) -> Self {
        self.marks = marks.into_iter().collect();
        self
    }

    /// The heading it goes under. Rows of one section have to be consecutive.
    pub fn section(mut self, section: impl Into<SharedString>) -> Self {
        self.section = Some(section.into());
        self
    }

    /// Marks the one in use.
    pub fn current(mut self, current: bool) -> Self {
        self.current = current;
        self
    }

    /// Shown and searched, and its menu still opens, but it cannot be chosen.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// What else can be done to it, behind the right button.
    pub fn menu(mut self, fill: impl Fn(Menu) -> Menu + 'static) -> Self {
        self.menu = Some(Rc::new(fill));
        self
    }

    fn matches(&self, words: &[String], within: Option<&SharedString>) -> bool {
        let within = within.map(|name| name.to_lowercase()).unwrap_or_default();
        let label = self.label.to_lowercase();
        let detail = self
            .detail
            .as_ref()
            .map(|detail| detail.to_lowercase())
            .unwrap_or_default();
        words.iter().all(|word| {
            [&label, &detail, &within]
                .iter()
                .any(|said| said.contains(word))
        })
    }
}

/// One of the lists a picker switches between.
#[must_use]
pub struct List {
    name: SharedString,
    /// What to say when there is nothing in it.
    empty: SharedString,
    /// Whether that is because it is still being read.
    waits: bool,
    rows: Vec<Row>,
    /// What to know before reading it.
    note: Option<SharedString>,
    /// Whose it is, where there are two to choose from, and the way to the other.
    whose: Option<(SharedString, Action)>,
    /// What can be done about this list, in place of the panel's own buttons.
    actions: Option<Vec<Action>>,
    /// The sections that fold to their heading, and whether each begins open.
    folds: BTreeMap<SharedString, bool>,
    /// What can be done to a whole section, on its heading.
    menus: BTreeMap<SharedString, FillMenu>,
}

impl std::fmt::Debug for List {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut list = f.debug_struct("List");
        list.field("name", &self.name).field("rows", &self.rows);
        list.finish_non_exhaustive()
    }
}

impl List {
    pub fn new(
        name: impl Into<SharedString>,
        empty: impl Into<SharedString>,
        rows: Vec<Row>,
    ) -> Self {
        Self {
            name: name.into(),
            empty: empty.into(),
            waits: false,
            rows,
            note: None,
            whose: None,
            actions: None,
            folds: BTreeMap::new(),
            menus: BTreeMap::new(),
        }
    }

    /// Sections that fold to their heading, and whether each begins open. A search looks
    /// into all of them, and finds one by its name too.
    pub fn folds(mut self, folds: BTreeMap<SharedString, bool>) -> Self {
        self.folds = folds;
        self
    }

    /// What can be done to the whole of a section that folds, behind the right button on
    /// its heading.
    pub fn fold_menu(
        mut self,
        section: impl Into<SharedString>,
        fill: impl Fn(Menu) -> Menu + 'static,
    ) -> Self {
        self.menus.insert(section.into(), Rc::new(fill));
        self
    }

    pub fn note(mut self, note: Option<impl Into<SharedString>>) -> Self {
        self.note = note.map(Into::into);
        self
    }

    pub fn waits(mut self, waits: bool) -> Self {
        self.waits = waits;
        self
    }

    pub fn whose(mut self, whose: Option<(String, Action)>) -> Self {
        self.whose = whose.map(|(said, other)| (said.into(), other));
        self
    }

    pub fn actions(mut self, actions: Vec<Action>) -> Self {
        self.actions = Some(actions);
        self
    }
}

/// A button under the lists.
#[must_use]
pub struct Action {
    label: SharedString,
    icon: Icon,
    small: bool,
    stays: bool,
    busy: bool,
    on_choose: OnChoose,
}

impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Action").field(&self.label).finish()
    }
}

impl Action {
    pub fn new(
        icon: Icon,
        label: impl Into<SharedString>,
        on_choose: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            icon,
            small: false,
            stays: false,
            busy: false,
            on_choose: Rc::new(on_choose),
        }
    }

    /// Only the icon, with the label where the pointer rests.
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    /// While what it asked for is under way. It keeps the focus, and does nothing.
    pub fn busy(mut self, busy: bool) -> Self {
        self.busy = busy;
        self
    }

    /// Leaves the panel open, for what changes the list in it.
    pub fn stays(mut self) -> Self {
        self.stays = true;
        self
    }
}

/// A line of the list as drawn.
#[derive(Clone, Debug)]
enum Line {
    Heading(SharedString),
    /// The heading of a section that folds.
    Fold(Fold),
    Row(usize),
}

#[derive(Clone, Debug)]
struct Fold {
    name: SharedString,
    is_open: bool,
    /// How many rows are in it.
    count: usize,
    /// What the first of them with a mark has, for while they are not seen.
    mark: Option<Mark>,
}

/// An open picker. Drop the entity to close it; it emits [`DismissEvent`] when
/// it wants to be.
pub struct Picker {
    filter: Entity<TextField>,
    lists: Vec<List>,
    /// Which list is shown.
    at: usize,
    lines: Vec<Line>,
    /// The sections that were folded or opened here.
    folded: BTreeMap<SharedString, bool>,
    /// The highlighted line: a row that can be chosen or has a menu, or a heading that
    /// folds.
    selected: Option<usize>,
    /// Whether it was the pointer that marked it, which takes the mark along.
    is_pointed: bool,
    /// Where that line is in the window.
    place: Rc<Cell<Bounds<Pixels>>>,
    actions: Vec<Action>,
    nothing_matches: SharedString,
    /// What the button at the end of a row is called.
    more: SharedString,
    width: Pixels,
    scroll: UniformListScrollHandle,
    menu: Option<(Entity<Menu>, Subscription)>,
    /// All of the panel, which Tab stays in.
    focus: FocusHandle,
    /// What had the keyboard before: the button it was opened with.
    before: Option<WeakFocusHandle>,
    _filter: Subscription,
    _focus: Subscription,
}

impl std::fmt::Debug for Picker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Picker")
            .field("lists", &self.lists)
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<DismissEvent> for Picker {}

/// Focus the picker as soon as it is created: it has no keyboard until then.
impl Focusable for Picker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.filter.focus_handle(cx)
    }
}

impl Picker {
    pub fn new(
        placeholder: impl Into<SharedString>,
        nothing_matches: impl Into<SharedString>,
        lists: Vec<List>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| TextField::new(placeholder, window, cx));
        let subscription =
            cx.subscribe_in(&filter, window, |this, _, event, window, cx| match event {
                TextFieldEvent::Edited => {
                    this.selected = None;
                    this.refresh(cx);
                    if !this.filter.read(cx).text().is_empty() {
                        this.mark_first(cx);
                    }
                }
                TextFieldEvent::Confirmed => {
                    if let Some(line) = this.selected {
                        this.choose(line, window, cx);
                    }
                }
                TextFieldEvent::Cancelled => this.back_out(window, cx),
                TextFieldEvent::Blurred => {}
            });
        let focus = cx.focus_handle();
        // A press beside its controls, or one of them that is gone.
        let caught = cx.on_focus(&focus, window, |this, window, cx| {
            this.filter.focus_handle(cx).focus(window, cx);
        });
        let mut this = Self {
            filter,
            lists,
            at: 0,
            lines: Vec::new(),
            folded: BTreeMap::new(),
            selected: None,
            is_pointed: false,
            place: Rc::default(),
            actions: Vec::new(),
            nothing_matches: nothing_matches.into(),
            more: SharedString::default(),
            width: px(360.),
            scroll: UniformListScrollHandle::new(),
            menu: None,
            focus,
            before: window.focused(cx).map(|focus| focus.downgrade()),
            _filter: subscription,
            _focus: caught,
        };
        this.refresh(cx);
        this
    }

    #[must_use]
    pub fn width(mut self, width: Pixels) -> Self {
        self.width = width;
        self
    }

    /// Names the button of a row that has a menu.
    #[must_use]
    pub fn more(mut self, label: impl Into<SharedString>) -> Self {
        self.more = label.into();
        self
    }

    #[must_use]
    pub fn action(mut self, action: Action) -> Self {
        self.actions.push(action);
        self
    }

    /// Replaces the lists, keeping what is typed. For when a fetch finds
    /// something while the picker is open.
    pub fn set_lists(&mut self, lists: Vec<List>, cx: &mut Context<Self>) {
        self.lists = lists;
        self.at = self.at.min(self.lists.len().saturating_sub(1));
        self.refresh(cx);
        if self.selected.is_some_and(|line| !self.can_mark(line)) {
            self.selected = None;
        }
    }

    /// Switches to another list.
    pub fn show_list(&mut self, at: usize, cx: &mut Context<Self>) {
        self.at = at.min(self.lists.len().saturating_sub(1));
        self.selected = None;
        self.refresh(cx);
    }

    fn rows(&self) -> &[Row] {
        self.lists.get(self.at).map_or(&[], |list| &list.rows)
    }

    /// Works out which lines the search leaves.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let words: Vec<String> = self
            .filter
            .read(cx)
            .text()
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let mut lines = Vec::new();
        let mut section = None;
        let mut is_open = true;
        for (i, row) in self.rows().iter().enumerate() {
            let fold = row.section.as_ref().and_then(|name| self.fold(name));
            // Only those that fold: the others are kinds of things, and not a name.
            let within = row.section.as_ref().filter(|_| fold.is_some());
            if !row.matches(&words, within) {
                continue;
            }
            if row.section != section {
                section.clone_from(&row.section);
                let fold = fold.filter(|_| words.is_empty());
                is_open = fold.as_ref().is_none_or(|fold| fold.is_open);
                lines.extend(match fold {
                    Some(fold) => Some(Line::Fold(fold)),
                    None => section.clone().map(Line::Heading),
                });
            }
            if is_open {
                lines.push(Line::Row(i));
            }
        }
        self.lines = lines;
        cx.notify();
    }

    /// The section called `name` as it is now, if it is one that folds.
    fn fold(&self, name: &SharedString) -> Option<Fold> {
        let begins = *self.lists.get(self.at)?.folds.get(name)?;
        let is_in = |row: &&Row| row.section.as_ref() == Some(name);
        let rows = || self.rows().iter().filter(is_in);
        // With nothing else in the list there is nothing to make room for.
        if rows().count() == self.rows().len() {
            return None;
        }
        Some(Fold {
            name: name.clone(),
            is_open: self.folded.get(name).copied().unwrap_or(begins),
            count: rows().count(),
            mark: rows().find_map(|row| row.marks.iter().flatten().next().cloned()),
        })
    }

    /// What was folded or opened since the panel was.
    pub(crate) fn folded(&self) -> &BTreeMap<SharedString, bool> {
        &self.folded
    }

    /// Brings the row in use into view.
    #[must_use]
    pub fn at_current(self) -> Self {
        let mut lines = 0..self.lines.len();
        let current = lines.find(|line| self.row_at(*line).is_some_and(|row| row.current));
        if let Some(line) = current {
            self.scroll.scroll_to_item(line, ScrollStrategy::Center);
        }
        self
    }

    fn row_at(&self, line: usize) -> Option<&Row> {
        match self.lines.get(line)? {
            Line::Row(row) => self.rows().get(*row),
            Line::Heading(_) | Line::Fold(_) => None,
        }
    }

    /// What can be done to a line, if anything.
    fn menu_at(&self, line: usize) -> Option<&FillMenu> {
        match self.lines.get(line)? {
            Line::Row(row) => self.rows().get(*row)?.menu.as_ref(),
            Line::Fold(fold) => self.lists.get(self.at)?.menus.get(&fold.name),
            Line::Heading(_) => None,
        }
    }

    /// Whether anything here has a menu, and with it a button at its end.
    fn has_menus(&self) -> bool {
        let has_one = self.rows().iter().any(|row| row.menu.is_some());
        has_one
            || self
                .lists
                .get(self.at)
                .is_some_and(|list| !list.menus.is_empty())
    }

    fn can_choose(&self, line: usize) -> bool {
        self.row_at(line).is_some_and(|row| !row.disabled)
    }

    /// Whether there is something to do with it, if only in its menu.
    fn can_mark(&self, line: usize) -> bool {
        if matches!(self.lines.get(line), Some(Line::Fold(_))) {
            return true;
        }
        let row = self.row_at(line);
        row.is_some_and(|row| !row.disabled || row.menu.is_some())
    }

    /// Marks what Enter takes after something was typed.
    fn mark_first(&mut self, cx: &mut Context<Self>) {
        let mut all = 0..self.lines.len();
        match all.find(|line| self.can_choose(*line)) {
            Some(first) => self.mark(first, cx),
            None => self.step(true, cx),
        }
    }

    /// The pointer is not over the rows any more: Enter would take one that nobody
    /// looks at. With something typed there is one to take again.
    fn left(&mut self, cx: &mut Context<Self>) {
        if !self.is_pointed || self.menu.is_some() {
            return;
        }
        self.is_pointed = false;
        self.selected = None;
        if !self.filter.read(cx).text().is_empty() {
            self.mark_first(cx);
        }
        cx.notify();
    }

    fn mark(&mut self, line: usize, cx: &mut Context<Self>) {
        self.selected = Some(line);
        self.is_pointed = false;
        self.scroll.scroll_to_item(line, ScrollStrategy::Center);
        cx.notify();
    }

    /// Moves the highlight to the next row there is something to do with, wrapping.
    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.lines.len();
        // The first is one to go to, and not the heading above it.
        if self.selected.is_none() && forward {
            let mut rows = (0..count).filter(|line| self.can_mark(*line));
            let first = rows.find(|line| self.row_at(*line).is_some());
            if let Some(first) = first {
                return self.mark(first, cx);
            }
        }
        let start = match (self.selected, forward) {
            (Some(at), true) => at + 1,
            (Some(at), false) => at + count - 1,
            (None, true) => 0,
            (None, false) => count.saturating_sub(1),
        };
        let next = (0..count)
            .map(|i| {
                if forward {
                    (start + i) % count
                } else {
                    (start + count - i) % count
                }
            })
            .find(|line| self.can_mark(*line));
        if let Some(next) = next {
            self.mark(next, cx);
        }
    }

    fn choose(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Line::Fold(fold)) = self.lines.get(line) {
            self.folded.insert(fold.name.clone(), !fold.is_open);
            return self.refresh(cx);
        }
        let Some(row) = self.row_at(line).filter(|row| !row.disabled) else {
            return;
        };
        self.leave(row.on_choose.clone(), window, cx);
    }

    /// Closes, and gives the keyboard back to what had it.
    pub(crate) fn close(&self, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.before.as_ref().and_then(WeakFocusHandle::upgrade);
        if let Some(before) = before {
            before.focus(window, cx);
        }
        cx.emit(DismissEvent);
    }

    /// One step back: what is typed goes first, and then the panel.
    fn back_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.filter.read(cx).text().is_empty() {
            return self.close(window, cx);
        }
        self.filter.update(cx, |filter, cx| filter.set_text("", cx));
        self.selected = None;
        self.refresh(cx);
        self.filter.focus_handle(cx).focus(window, cx);
    }

    /// To the next control of the panel, and never to one behind it.
    fn turn(&self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        // As many as could be in the way: the window's own controls.
        for _ in 0..256 {
            if forward {
                window.focus_next(cx);
            } else {
                window.focus_prev(cx);
            }
            if self.focus.contains_focused(window, cx) && !self.focus.is_focused(window) {
                return;
            }
        }
    }

    /// Back to the field and on to a row, from another control of the panel.
    fn step_from(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.focus_handle(cx).focus(window, cx);
        self.step(forward, cx);
    }

    /// A key that is a shortcut of the window. It would change what is behind the panel.
    fn hear(&self, press: &Press, window: &mut Window, cx: &mut Context<Self>) {
        let is_ours = match shortcuts::parse(&press.0) {
            Some((_, modifiers)) if modifiers.command() => false,
            // They press the button that has the keyboard.
            Some((Key::Named(Named::Enter | Named::Space), _)) => false,
            _ => !self.filter.read(cx).is_focused(window),
        };
        if !is_ours {
            cx.propagate();
        }
    }

    /// Closes, and then does `what`: it may open something in the same place.
    fn leave(&self, what: OnChoose, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
        window.defer(cx, move |window, cx| what(window, cx));
    }

    /// Opens the menu of the marked row under it, below the button for it.
    fn open_below(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(line) = self.selected {
            let row = self.place.get();
            let at = point(row.right() - px(MORE + 8.), row.bottom());
            self.open_menu(line, at, window, cx);
        }
    }

    /// What is in the list, a line each. A heading has `v` or `>` before it when it folds.
    #[cfg(test)]
    pub(crate) fn said(&self) -> Vec<String> {
        let say = |line: &Line| match line {
            Line::Heading(name) => format!("= {name}"),
            Line::Fold(fold) if fold.is_open => format!("v {}", fold.name),
            Line::Fold(fold) => format!("> {}", fold.name),
            Line::Row(row) => self.rows()[*row].label.to_string(),
        };
        self.lines.iter().map(say).collect()
    }

    #[cfg(test)]
    pub(crate) fn has_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    fn open_menu(
        &mut self,
        line: usize,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(fill) = self.menu_at(line).cloned() else {
            return;
        };
        let menu = cx.new(|cx| fill(Menu::new(cx).at(at)));
        menu.focus_handle(cx).focus(window, cx);
        let closed = cx.subscribe_in(&menu, window, |this, menu, _: &DismissEvent, window, cx| {
            this.menu = None;
            if menu.read(cx).was_chosen() {
                this.close(window, cx);
            } else {
                this.filter.focus_handle(cx).focus(window, cx);
            }
            cx.notify();
        });
        self.menu = Some((menu, closed));
        cx.notify();
    }

    /// The heading of a section that folds: its name, how many are in it, and while they
    /// are not seen, that one of them has something to say.
    fn draw_fold(&self, line: usize, fold: &Fold, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let arrow = match fold.is_open {
            true => Icon::ChevronDown,
            false => Icon::ChevronRight,
        };
        let mark = fold.mark.clone().filter(|_| !fold.is_open);
        let has_menu = self.menu_at(line).is_some();
        let is_marked = self.selected == Some(line);
        let has_mark = mark.is_some();
        let group = SharedString::from(format!("row-{line}"));
        div()
            .id(("picker-row", line))
            .debug_selector(|| format!("picker-row-{line}"))
            .group(group.clone())
            .role(Role::ListBoxOption)
            .aria_label(format!("{}, {}", fold.name, fold.count))
            .aria_expanded(fold.is_open)
            .w_full()
            .h(px(ROW))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded_md()
            .cursor_pointer()
            .when(is_marked, |this| self.measured(marked(this, theme)))
            .when(has_menu, |this| {
                this.on_mouse_down(MouseButton::Right, Self::opens_menu(line, cx))
            })
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.selected != Some(line) {
                    this.selected = Some(line);
                    this.is_pointed = true;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| this.choose(line, window, cx)))
            // As wide as the icon of a row, for the names to begin in one line.
            .child(
                div()
                    .flex_none()
                    .w(px(14.))
                    .flex()
                    .justify_center()
                    .child(icon(arrow, px(12.), theme.muted)),
            )
            .child(caption(fold.name.clone(), cx))
            .child(
                div()
                    .debug_selector(|| format!("picker-count-{line}"))
                    .text_xs()
                    .text_color(theme.muted)
                    .child(fold.count.to_string()),
            )
            // In the column of the marks of the rows, which their menus are after.
            .children(mark.map(|mark| {
                let is_apart = !has_menu && self.has_menus();
                div()
                    .debug_selector(|| format!("mark-{line}"))
                    .ml_auto()
                    .when(is_apart, |place| place.mr(px(MORE + 8.)))
                    .child(icon(mark.icon, px(14.), mark.tone.color(&theme)))
            }))
            .when(has_menu, |this| {
                let more = self.draw_more(line, group, cx);
                this.child(div().when(!has_mark, |place| place.ml_auto()).child(more))
            })
    }

    /// Where the marked line is, for its menu to open under it.
    fn measured<E: ParentElement>(&self, line: E) -> E {
        let place = self.place.clone();
        let measured = canvas(move |bounds, _, _| place.set(bounds), |_, (), _, _| {});
        line.child(measured.absolute().top_0().left_0().size_full())
    }

    /// The right button on a line that has a menu.
    fn opens_menu(
        line: usize,
        cx: &Context<Self>,
    ) -> impl Fn(&gpui::MouseDownEvent, &mut Window, &mut App) + 'static + use<> {
        let this = cx.entity();
        move |event, window, cx| {
            // The panel would take the keyboard from the menu.
            window.prevent_default();
            this.update(cx, |this, cx| {
                this.open_menu(line, event.position, window, cx);
            });
        }
    }

    /// The button at the end of a line that has a menu, seen while it is pointed at.
    fn draw_more(
        &self,
        line: usize,
        group: SharedString,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        div()
            .id(("picker-more", line))
            .debug_selector(|| format!("picker-more-{line}"))
            .role(Role::Button)
            .aria_label(self.more.clone())
            .when(self.menu.is_none() && !self.more.is_empty(), |more| {
                let label = self.more.clone();
                more.tooltip(move |_, cx| cx.new(|_| Tooltip::new(label.clone())).into())
            })
            .size(px(MORE))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded_sm()
            .when(self.selected != Some(line), |more| {
                // What is not painted takes no press, and a screen reader does press it.
                more.opacity(0.).group_hover(group, |more| more.opacity(1.))
            })
            .hover(|more| more.bg(theme.divider))
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    cx.stop_propagation();
                    // The pointer marked it on its way here.
                    if this.selected == Some(line) {
                        return this.open_below(window, cx);
                    }
                    this.open_menu(line, event.position(), window, cx);
                }),
            )
            .child(icon(Icon::More, px(14.), theme.muted))
    }

    fn draw_line(&self, line: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let row = match &self.lines[line] {
            Line::Heading(name) => {
                return div()
                    .h(px(ROW))
                    .px_2()
                    .pb_1()
                    .flex()
                    .items_end()
                    .child(caption(name.clone(), cx))
                    .into_any_element();
            }
            Line::Fold(fold) => return self.draw_fold(line, fold, cx).into_any_element(),
            Line::Row(row) => &self.rows()[*row],
        };
        let has_menu = row.menu.is_some();
        let is_marked = self.selected == Some(line);
        // What is at the end stays in one column when only some have one.
        let is_apart = !has_menu && self.has_menus();
        let group = SharedString::from(format!("row-{line}"));

        div()
            .id(("picker-row", line))
            .debug_selector(|| format!("picker-row-{line}"))
            .group(group.clone())
            .role(Role::ListBoxOption)
            .aria_label(heard(row))
            .off(row.disabled)
            .aria_selected(row.current)
            .w_full()
            .h(px(ROW))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded_md()
            .when(is_marked, |this| self.measured(marked(this, theme)))
            .when(self.can_mark(line), |this| {
                this.on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if this.selected != Some(line) {
                        this.selected = Some(line);
                        this.is_pointed = true;
                        cx.notify();
                    }
                }))
            })
            .when(!row.disabled, |this| {
                this.cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| this.choose(line, window, cx)))
            })
            .when(has_menu, |this| {
                this.on_mouse_down(MouseButton::Right, Self::opens_menu(line, cx))
            })
            .child(icon(
                if row.current { Icon::Check } else { row.icon },
                px(14.),
                if row.current {
                    theme.accent
                } else {
                    theme.muted
                },
            ))
            .child(
                Cut::new("label", row.label.clone())
                    .flex_1()
                    .min_w_0()
                    .when(row.disabled && !row.current, |label| {
                        label.text_color(theme.muted)
                    }),
            )
            // The name is what somebody looks for, so it gets more of the row.
            .children(row.detail.clone().map(|detail| {
                Cut::new("detail", detail)
                    .max_w(relative(0.42))
                    .text_xs()
                    .text_color(theme.muted)
            }))
            .children(row.marks.iter().map(|mark| {
                let place = div().flex_none().size(px(14.));
                let Some(mark) = mark else {
                    return place.into_any_element();
                };
                let (label, tone) = (mark.label.clone(), mark.tone);
                place
                    .id(label.clone())
                    .debug_selector(|| format!("mark-{line}-{label}"))
                    .role(Role::Image)
                    .aria_label(label.clone())
                    .tooltip(move |_, cx| cx.new(|_| Tooltip::new(label.clone())).into())
                    .child(icon(
                        mark.icon,
                        px(14.),
                        if tone == Tone::Neutral {
                            theme.muted
                        } else {
                            tone.color(&theme)
                        },
                    ))
                    .into_any_element()
            }))
            .when(is_apart, |this| this.child(div().flex_none().w(px(MORE))))
            .when(has_menu, |this| this.child(self.draw_more(line, group, cx)))
            .into_any_element()
    }
}

/// All that a row says, in one piece: its marks have no words that are drawn.
fn heard(row: &Row) -> String {
    let marks = row.marks.iter().flatten().map(|mark| mark.label.clone());
    let parts = [row.label.clone()].into_iter().chain(row.detail.clone());
    parts.chain(marks).collect::<Vec<_>>().join(", ")
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let this = cx.entity();
        let count = self.lines.len();
        #[allow(clippy::cast_precision_loss)]
        let height = px(ROW * (count as f32).min(MOST_ROWS));

        let marked = self.selected.and_then(|line| match self.lines.get(line)? {
            Line::Row(row) => Some(heard(&self.rows()[*row])),
            Line::Fold(fold) => Some(format!("{}, {}", fold.name, fold.count)),
            Line::Heading(_) => None,
        });
        let own = self.lists.get(self.at).and_then(|l| l.actions.as_ref());
        let actions = own.unwrap_or(&self.actions);
        let nothing = self.lists.get(self.at).map(|list| {
            if list.rows.is_empty() {
                list.empty.clone()
            } else {
                self.nothing_matches.clone()
            }
        });

        let waits = self
            .lists
            .get(self.at)
            .is_some_and(|list| list.waits && list.rows.is_empty());

        div()
            .id("picker")
            .debug_selector(|| "picker".into())
            .role(Role::Dialog)
            .track_focus(&self.focus)
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &Next, window, cx| this.turn(true, window, cx)))
            .on_action(cx.listener(|this, _: &Previous, window, cx| this.turn(false, window, cx)))
            .on_action(cx.listener(|this, _: &Down, window, cx| this.step_from(true, window, cx)))
            .on_action(cx.listener(|this, _: &Up, window, cx| this.step_from(false, window, cx)))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.back_out(window, cx)))
            .on_action(cx.listener(|this, _: &OpenMenu, window, cx| this.open_below(window, cx)))
            .on_action(cx.listener(|this, press: &Press, window, cx| this.hear(press, window, cx)))
            .when_some(self.lists.get(self.at), |panel, list| {
                panel.aria_label(list.name.clone())
            })
            .capture_action(cx.listener(|this, _: &text_field::Up, _, cx| {
                this.step(false, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &text_field::Down, _, cx| {
                this.step(true, cx);
                cx.stop_propagation();
            }))
            .occlude()
            .w(self.width)
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded_lg()
            .border_1()
            .border_color(theme.divider)
            .bg(theme.bar)
            .shadow_lg()
            .text_sm()
            .text_color(theme.text)
            .child(self.filter.clone())
            .children(marked.map(|row| crate::components::heard("picker-marked", row)))
            .when(self.lists.len() > 1, |panel| {
                panel.child(
                    Segmented::new(
                        "picker-lists",
                        self.lists.iter().map(|list| list.name.clone()),
                        self.at,
                        {
                            let this = this.clone();
                            move |at, window, cx| {
                                this.update(cx, |this, cx| {
                                    this.show_list(at, cx);
                                    this.filter.focus_handle(cx).focus(window, cx);
                                });
                            }
                        },
                    )
                    .full_width(),
                )
            })
            .children(
                self.lists
                    .get(self.at)
                    .and_then(|list| list.whose.as_ref())
                    .map(|(said, other)| {
                        let choose = other.on_choose.clone();
                        let button = Button::new("picker-whose-other", other.label.clone());
                        div()
                            .debug_selector(|| "picker-whose".into())
                            .px_2()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .text_xs()
                            .text_color(theme.muted)
                            .child(div().min_w_0().reads("picker-whose", said.clone()))
                            .child(
                                button
                                    .compact()
                                    .quiet()
                                    .on_click(move |_, window, cx| choose(window, cx)),
                            )
                    }),
            )
            .children(
                self.lists
                    .get(self.at)
                    .and_then(|list| list.note.clone())
                    .map(|note| {
                        div()
                            .debug_selector(|| "picker-note".into())
                            .px_2()
                            .text_xs()
                            .text_color(theme.warning)
                            .reads("picker-note", note)
                    }),
            )
            .when(count > 0, |panel| {
                let bar = scroll::bar("picker-bar", self.scroll.clone(), theme, window, cx);
                panel.child(
                    div()
                        .id("picker-list")
                        .on_hover(cx.listener(|this, over: &bool, _, cx| {
                            if !over {
                                this.left(cx);
                            }
                        }))
                        .relative()
                        .role(Role::ListBox)
                        .aria_size_of_set(count)
                        .child(
                            uniform_list(
                                "picker-rows",
                                count,
                                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                    range.map(|line| this.draw_line(line, cx)).collect()
                                }),
                            )
                            .track_scroll(&self.scroll)
                            .h(height),
                        )
                        .child(bar),
                )
            })
            .when(count == 0, |panel| {
                panel.child(
                    div()
                        .px_2()
                        .py_4()
                        .text_color(theme.muted)
                        .text_center()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_2()
                        .children(waits.then(|| motion::spinner(px(14.), theme.accent)))
                        .children(nothing.map(|none| spoken("picker-none", none).announced())),
                )
            })
            .when(!actions.is_empty(), |panel| {
                panel.child(
                    div()
                        .flex()
                        .gap_2()
                        .pt_2()
                        .border_t_1()
                        .border_color(theme.border)
                        .items_center()
                        .children(actions.iter().enumerate().map(|(i, action)| {
                            let this = this.clone();
                            let (what, stays) = (action.on_choose.clone(), action.stays);
                            let busy = action.busy;
                            let choose =
                                move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                                    let what = what.clone();
                                    if busy {
                                        return;
                                    }
                                    if stays {
                                        return what(window, cx);
                                    }
                                    this.update(cx, |this, cx| this.leave(what, window, cx));
                                };
                            let (id, label) = (("picker-action", i), action.label.clone());
                            if action.small {
                                let button = IconButton::new(id, action.icon, label).busy(busy);
                                return button.on_click(choose).into_any_element();
                            }
                            let button = Button::new(id, label).icon(action.icon).full_width();
                            // Switched off it would lose the focus, and the panel with it.
                            let button = button.busy(busy).disabled(false);
                            // By what each has to say, where equal shares would cut it.
                            div()
                                .flex_auto()
                                .min_w_0()
                                .child(button.on_click(choose))
                                .into_any_element()
                        })),
                )
            })
            .children(self.menu.as_ref().map(|(menu, _)| menu.clone()))
    }
}
/// `picker` below what was drawn at `bounds`, over everything else, a dialog included.
pub(crate) fn dropped(
    picker: &Entity<Picker>,
    bounds: Bounds<Pixels>,
    window: &Window,
) -> impl IntoElement + use<> {
    let dismissed = picker.clone();
    let all = window.viewport_size();
    let below = point(bounds.left(), bounds.bottom() + px(4.));
    // A press beside it closes it, and does nothing else.
    let ground = div().w(all.width).h(all.height).occlude().on_mouse_down(
        MouseButton::Left,
        move |_, window, cx| {
            dismissed.update(cx, |picker, cx| picker.close(window, cx));
        },
    );
    let panel = anchored().position(below);
    let panel = panel.snap_to_window_with_margin(px(8.));
    div()
        .absolute()
        .child(
            deferred(anchored().position(point(px(0.), px(0.))).child(ground))
                .with_priority(crate::layers::PRIORITY + 3),
        )
        .child(deferred(panel.child(picker.clone())).with_priority(crate::layers::PRIORITY + 4))
}
