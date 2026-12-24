//! The diff of one file: in one column or in two, with lines, hunks or the whole
//! file to stage, unstage or discard when it belongs to the working directory.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    AccessibleAction, AnimationExt as _, AnyElement, App, ClipboardItem, Context, DismissEvent,
    Div, Entity, FocusHandle, Focusable as _, FontWeight, Image, IntoElement, KeyDownEvent,
    ListAlignment, ListOffset, ListState, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels,
    Point, Render, Role, Stateful, Subscription, Task, Window, div, list, prelude::*, px,
};
use hidegit_app::changes::{halves, is_folder};
use hidegit_app::diff::{self, Place, Row};
use hidegit_app::format;
use hidegit_app::i18n::Catalogue;
use hidegit_app::keyboard::key::{Key, Named};
use hidegit_app::message::{Message, RepoMessage};
use hidegit_app::preview::Content;
use hidegit_app::shortcuts;
use hidegit_app::state::{
    App as State, DetailPane, DiffMode, OpenRepo, Section, Selection, StagingRow,
};
use hidegit_app::workspaces::tasks::{OpenFile, TaskMessage};
use hidegit_core::model::{
    ChangeStatus, DiffLine, FileDiff, FileDiffContent, Hunk, LineKind, ObjectId,
};

use crate::changes::{hinted, path, split};
use crate::code::{self, Line};
use crate::components::{
    Accessible as _, Button, Checkbox, Checked, Cut, IconButton, Reads as _, Segmented,
};
use crate::icons::{Icon, icon};
use crate::keys::Press;
use crate::menu::{Menu, MenuItem};
use crate::model::Model;
use crate::motion;
use crate::outside;
use crate::pictures::{framed, image, release};
use crate::scroll;
use crate::shell::wide;
use crate::theme::{ActiveTheme, CODE, CODE_LINE, MONOSPACE, Theme};

/// How much room the name of the file has at least beside what can be done with it.
const NAME: f32 = 170.;

/// Side by side needs this much, or each half has fewer than forty letters to a line and
/// words are broken in two.
const TWO_COLUMNS: f32 = 700.;
/// How much more it takes to get them back. A divider held at the limit would switch with
/// every pixel.
const AND_BACK: f32 = 24.;

/// The line numbers and the text of one side of a side-by-side diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Old,
    New,
}

/// Lines being picked by dragging over them.
#[derive(Clone, Copy, Debug)]
struct Drag {
    row: usize,
    side: Option<Side>,
    /// Whether the lines passed over are picked or let go, which the first one
    /// decides.
    picks: bool,
}

pub struct DiffView {
    model: Entity<Model>,
    /// Whether it is a file of a task, in a repository that may not be open. It is
    /// there to be read: staging a part of it is for the repository itself.
    is_task: bool,
    list: ListState,
    file: Option<FileDiff>,
    section: Option<Section>,
    /// The two versions of a picture, ready to draw.
    pictures: Option<[Option<Arc<Image>>; 2]>,
    /// What they were made from.
    versions: Option<Versions>,
    /// How somebody wants it, and how it is drawn: in one column where two do not fit.
    chosen: DiffMode,
    mode: DiffMode,
    is_narrow: bool,
    rows: Vec<Row>,
    lines: Vec<Vec<Line>>,
    /// The same as the old side has them, where that is not what `lines` are.
    old_lines: Vec<Vec<Line>>,
    /// The widest line number, in digits.
    digits: usize,
    /// The hunk J and K last went to.
    hunk: usize,
    theme: Theme,
    drag: Option<Drag>,
    /// The line that the keyboard is on, once it was moved.
    cursor: Option<Place>,
    /// The same as it is drawn: none while something else has the keyboard.
    here: Option<Place>,
    focus: FocusHandle,
    menu: Option<(Entity<Menu>, Subscription)>,
    colouring: Option<Task<()>>,
    _subscription: Subscription,
}

impl std::fmt::Debug for DiffView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiffView")
            .field("rows", &self.rows.len())
            .finish_non_exhaustive()
    }
}

impl DiffView {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        Self::of(model, false, cx)
    }

    pub(crate) fn of_task(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        Self::of(model, true, cx)
    }

    fn of(model: Entity<Model>, is_task: bool, cx: &mut Context<Self>) -> Self {
        cx.background_spawn(async { hidegit_app::highlight::warm_up() })
            .detach();
        let subscription = cx.observe(&model, |this, _, cx| this.refresh(cx));
        let mut this = Self {
            model,
            is_task,
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            file: None,
            section: None,
            pictures: None,
            versions: None,
            chosen: DiffMode::Unified,
            mode: DiffMode::Unified,
            is_narrow: false,
            rows: Vec::new(),
            lines: Vec::new(),
            old_lines: Vec::new(),
            digits: 1,
            hunk: 0,
            theme: cx.theme(),
            drag: None,
            cursor: None,
            here: None,
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            menu: None,
            colouring: None,
            _subscription: subscription,
        };
        this.refresh(cx);
        this
    }

    fn repo<'a>(&self, cx: &'a App) -> Option<&'a OpenRepo> {
        self.model.read(cx).state().app.active_repo()
    }

    /// The file of a task that is open, and what is read of it.
    fn task_file<'a>(&self, cx: &'a App) -> Option<&'a OpenFile> {
        let state = &self.model.read(cx).state().app;
        state.overview_shown()?.doing.open.as_ref()
    }

    fn send(&self, message: RepoMessage, window: &mut Window, cx: &mut App) {
        send(&self.model, message, window, cx);
    }

    fn hunks(&self) -> &[Hunk] {
        let file = self.file.as_ref();
        file.map_or(&[], |file| file.content.hunks())
    }

    /// Whether changes of whitespace were left out of what is drawn.
    fn is_abridged(&self) -> bool {
        let file = self.file.as_ref();
        file.is_some_and(|file| file.content.is_abridged())
    }

    fn line(&self, (hunk, line): Place) -> Option<&DiffLine> {
        self.hunks().get(hunk)?.lines.get(line)
    }

    /// The same as the left of two columns has it. It is another one where a change of
    /// whitespace is hidden.
    fn line_on(&self, place: Place, side: Option<Side>) -> Option<&DiffLine> {
        let line = self.line(place)?;
        match side {
            Some(Side::Old) => Some(self.file.as_ref()?.content.old_line(line)),
            _ => Some(line),
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let before = self.pictures.clone();
        self.take(cx);
        if before != self.pictures {
            let shown = self.pictures.iter().flatten().flatten();
            let shown: Vec<_> = shown.map(|picture| picture.id()).collect();
            let gone = before.into_iter().flatten().flatten();
            for picture in gone.filter(|picture| !shown.contains(&picture.id())) {
                release(&picture, cx);
            }
        }
    }

    fn take(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some(repo) = self.repo(cx) else {
            self.file = None;
            self.pictures = None;
            self.versions = None;
            self.rebuild(cx);
            return;
        };
        let chosen = repo.diff_mode;
        let (now, hunk, section, versions) = match self.is_task {
            true => {
                let open = self.task_file(cx).and_then(|open| open.diff.as_ref());
                let file = open.and_then(|read| read.as_ref().ok()?.as_ref());
                (file, 0, None, None)
            }
            false => {
                let section = section(&repo.detail);
                (diff::shown(repo), repo.hunk, section, Versions::of(repo))
            }
        };
        if versions != self.versions {
            self.pictures = versions.as_ref().and_then(Versions::pictures);
            self.versions = versions;
        }
        if now == self.file.as_ref() && section == self.section {
            let goes_to = (hunk != self.hunk).then_some(hunk);
            self.chosen = chosen;
            self.arrange();
            if let Some(hunk) = goes_to {
                self.hunk = hunk;
                self.cursor = self.changed().into_iter().find(|(at, _)| *at >= hunk);
                self.reveal_hunk();
            }
            return;
        }

        // The same file read again keeps its place. Staging a hunk must not
        // send the reader back to the top.
        let path = |file: Option<&FileDiff>| file.map(|file| file.path.clone());
        let same = path(now) == path(self.file.as_ref());
        self.cursor = self.cursor.filter(|_| same);
        let file = now.cloned();
        self.chosen = chosen;
        self.arrange();
        let top = same.then(|| self.list.logical_scroll_top());
        self.file = file;
        self.section = section;
        self.hunk = hunk;
        self.drag = None;
        self.rebuild(cx);
        if let Some(top) = top {
            self.list.scroll_to(top);
        }
    }

    /// Goes from one column to two or back, if it has to, with the same line at the top.
    fn arrange(&mut self) {
        let mode = match self.is_narrow {
            true => DiffMode::Unified,
            false => self.chosen,
        };
        if mode == self.mode {
            return;
        }
        let top = self.list.logical_scroll_top();
        let was = self.rows.get(top.item_ix).copied();
        self.mode = mode;
        self.rows = diff::rows(self.hunks(), mode);
        self.list
            .reset_with_uniform_height(self.rows.len(), px(CODE_LINE));
        // It is a place in the rows that are gone.
        self.drag = None;
        let now = was.and_then(|was| self.rows.iter().position(|now| meet(was, *now)));
        if let Some(item_ix) = now {
            // The line may be a shorter one now.
            let offset_in_item = top.offset_in_item.min(px(CODE_LINE - 1.));
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item,
            });
        }
    }

    /// Whether two columns fit, for a diff that is `room` wide.
    fn fit(&mut self, room: f32) {
        let needed = match self.is_narrow {
            true => TWO_COLUMNS + AND_BACK,
            false => TWO_COLUMNS,
        };
        self.is_narrow = room < needed;
        self.arrange();
    }

    /// The button that goes from one column to two and back.
    fn mode_button(&self, text: &Catalogue) -> IconButton {
        let (glyph, key) = match (self.is_narrow, self.mode) {
            (true, _) => (Icon::Columns, "diff.no-room"),
            (false, DiffMode::SideBySide) => (Icon::Rows, "diff.unified"),
            (false, DiffMode::Unified) => (Icon::Columns, "diff.side-by-side"),
        };
        let model = self.model.clone();
        IconButton::new("diff-mode", glyph, text.get(key).to_owned())
            .disabled(self.is_narrow)
            .on_click(move |_, window, cx| send(&model, RepoMessage::DiffModeToggled, window, cx))
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.rows = diff::rows(self.hunks(), self.mode);
        self.list
            .reset_with_uniform_height(self.rows.len(), px(CODE_LINE));
        let last = self
            .hunks()
            .iter()
            .map(|hunk| (hunk.old_start + hunk.old_lines).max(hunk.new_start + hunk.new_lines))
            .max();
        self.digits = last.unwrap_or(1).to_string().len();
        self.colour(cx);
    }

    fn colour(&mut self, cx: &mut Context<Self>) {
        self.theme = cx.theme();
        self.colouring = None;
        let theme = self.theme;
        let Some(file) = &self.file else {
            self.lines.clear();
            self.old_lines.clear();
            return;
        };
        let file = file.clone();
        let before = before(&file.content);
        let plain = before.clone();
        let colour = move || {
            let paint = |hunks: &[Hunk]| code::hunks(&file.path, hunks, &theme);
            (paint(file.content.hunks()), paint(&before))
        };
        let take = |this: &mut Self, both| (this.lines, this.old_lines) = both;
        match code::colouring(cx, colour, take) {
            Ok(both) => take(self, both),
            Err(later) => {
                let paint = |hunks: &[Hunk]| code::hunks(Path::new(""), hunks, &theme);
                (self.lines, self.old_lines) = (paint(self.hunks()), paint(&plain));
                self.colouring = Some(later);
            }
        }
    }

    fn reveal_hunk(&self) {
        let row = self
            .rows
            .iter()
            .position(|row| *row == Row::Hunk(self.hunk));
        if let Some(item_ix) = row {
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
    }

    // ---- picking lines ----

    /// Whether a line's box says that it goes into the commit.
    fn ticks_lines(&self, cx: &App) -> bool {
        self.repo(cx).is_some_and(OpenRepo::ticks_lines)
    }

    /// The box of a hunk, for all of its changed lines.
    fn hunk_tick(&self, at: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let repo = self.repo(cx).filter(|repo| repo.ticks_lines())?;
        if !self.can_pick() {
            return None;
        }
        let lines = self.hunks().get(at)?.lines.iter().enumerate();
        let changed = lines.filter(|(_, line)| line.kind != LineKind::Context);
        let places: Vec<_> = changed.map(|(line, _)| (at, line)).collect();
        let ticked = places.iter().filter(|place| repo.is_line_ticked(**place));
        let checked = match ticked.count() {
            0 => Checked::No,
            all if all == places.len() => Checked::Yes,
            _ => Checked::Partly,
        };
        let text = &self.model.read(cx).state().app.text;
        let hint = text.get(match checked {
            Checked::Yes => "diff.leave-hunk",
            Checked::No | Checked::Partly => "diff.take-hunk",
        });
        let hint = hint.to_owned();
        let this = cx.entity();
        let tick = Checkbox::new(
            ("tick-hunk", at),
            text.get("diff.take-hunk").to_owned(),
            checked,
            move |on, window, cx| {
                let ticked = RepoMessage::LinesPicked(places.clone(), on);
                this.update(cx, |this, cx| this.send(ticked, window, cx));
            },
        );
        Some(hinted(("tick-hunk-hint", at), hint, tick).into_any_element())
    }

    fn can_pick(&self) -> bool {
        matches!(self.section, Some(Section::Staged | Section::Unstaged))
            && self.file.as_ref().is_some_and(FileDiff::is_divisible)
    }

    /// The changed lines of a row, on the side the pointer is on.
    fn places(&self, row: usize, side: Option<Side>) -> Option<Place> {
        let place = match (*self.rows.get(row)?, side) {
            (Row::Line(place), _) => place,
            (Row::Pair(old, _), Some(Side::Old)) => old?,
            (Row::Pair(_, new), _) => new?,
            (Row::Hunk(_), _) => return None,
        };
        (self.line(place)?.kind != LineKind::Context).then_some(place)
    }

    fn start_picking(
        &mut self,
        row: usize,
        side: Option<Side>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(place) = self.places(row, side) else {
            return;
        };
        let picks = !self.repo(cx).is_some_and(|repo| repo.is_line_ticked(place));
        self.drag = Some(Drag { row, side, picks });
        self.cursor = Some(place);
        self.send(RepoMessage::LinesPicked(vec![place], picks), window, cx);
    }

    fn keep_picking(
        &mut self,
        row: usize,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.drag else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            return;
        }
        if row == drag.row {
            return;
        }
        self.drag = Some(Drag { row, ..drag });
        // A fast pointer skips rows.
        let places: Vec<_> = (row.min(drag.row)..=row.max(drag.row))
            .filter_map(|row| self.places(row, drag.side))
            .collect();
        if !places.is_empty() {
            self.send(RepoMessage::LinesPicked(places, drag.picks), window, cx);
        }
    }

    // ---- menus ----

    fn open_menu(&mut self, menu: Entity<Menu>, window: &mut Window, cx: &mut Context<Self>) {
        menu.focus_handle(cx).focus(window, cx);
        let closed = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.menu = None;
            cx.notify();
        });
        self.menu = Some((menu, closed));
        cx.notify();
    }

    fn open_line_menu(
        &mut self,
        place: Place,
        side: Option<Side>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(line), Some(repo)) = (self.line_on(place, side), self.repo(cx)) else {
            return;
        };
        let text = &self.model.read(cx).state().app.text;
        let mut items = vec![copies(text.get("diff.copy-line"), line.text.clone())];
        if let DetailPane::WorkingDirectory { lines, .. } = &repo.detail
            && lines.len() > 1
        {
            let picked: Vec<_> = lines
                .iter()
                .filter_map(|place| Some(self.line(*place)?.text.as_str()))
                .collect();
            items.push(copies(text.get("diff.copy-lines"), picked.join("\n")));
        }
        if let Some(hunk) = self.hunks().get(place.0) {
            let lines: Vec<_> = hunk.lines.iter().map(|line| line.text.as_str()).collect();
            items.push(copies(text.get("diff.copy-hunk"), lines.join("\n")));
        }
        let menu = cx.new(|cx| items.into_iter().fold(Menu::new(cx).at(at), Menu::item));
        self.open_menu(menu, window, cx);
    }

    fn open_file_menu(
        &mut self,
        path: PathBuf,
        blamed_at: Option<ObjectId>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = &self.model.read(cx).state().app.text;
        let model = self.model.clone();
        let blamed = path.clone();
        let blame = MenuItem::new(text.get("diff.blame").to_owned(), move |window, cx| {
            if let Some(at) = blamed_at {
                let path = blamed.clone();
                send(&model, RepoMessage::BlameRequested { path, at }, window, cx);
            }
        })
        .icon(Icon::Person);
        let copy = outside::copies(&self.model, &path, cx);
        let gone = matches!(
            self.file.as_ref().map(|file| &file.status),
            Some(ChangeStatus::Deleted)
        );
        let why = if gone {
            "menu.why.deleted"
        } else {
            "menu.why.new"
        };
        let hides = self.repo(cx).map(|repo| repo.without_whitespace.is_on());
        let whitespace = hides.map(|hides| {
            let model = self.model.clone();
            let key = match hides {
                true => "diff.show-whitespace",
                false => "diff.hide-whitespace",
            };
            MenuItem::new(text.get(key).to_owned(), move |window, cx| {
                send(&model, RepoMessage::WhitespaceToggled, window, cx);
            })
            .icon(Icon::Rows)
        });
        let blame = blame.off(blamed_at.is_none().then(|| text.get(why).to_owned()));
        let outside = outside::file_items(&self.model, &path, gone, cx);
        let menu = cx.new(|cx| {
            let menu = Menu::new(cx).at(at).item(blame);
            let menu = whitespace.into_iter().fold(menu, Menu::item).separator();
            let menu = copy.into_iter().fold(menu, Menu::item).separator();
            outside.into_iter().fold(menu, Menu::item)
        });
        self.open_menu(menu, window, cx);
    }

    // ---- with the keyboard ----

    /// What to give the keyboard to, if there are lines to take.
    pub(crate) fn takes_lines(&self) -> Option<FocusHandle> {
        let is_drawn = !self.rows.is_empty() && self.can_pick();
        is_drawn.then(|| self.focus.clone())
    }

    fn changed(&self) -> Vec<Place> {
        let hunks = self.hunks().iter().enumerate();
        let lines = hunks.flat_map(|(at, hunk)| {
            let lines = hunk.lines.iter().enumerate();
            let changed = lines.filter(|(_, line)| line.kind != LineKind::Context);
            changed.map(move |(line, _)| (at, line))
        });
        lines.collect()
    }

    /// The line it is on: where it was moved to, or else the first one in view.
    fn at(&self) -> Option<Place> {
        let is_changed = |place: &Place| {
            let line = self.line(*place);
            line.is_some_and(|line| line.kind != LineKind::Context)
        };
        if let Some(place) = self.cursor.filter(is_changed) {
            return Some(place);
        }
        let top = self.list.logical_scroll_top().item_ix.min(self.rows.len());
        let in_row = |row: &Row| match *row {
            Row::Line(place) => Some(place).filter(is_changed),
            Row::Pair(old, new) => old.filter(is_changed).or(new.filter(is_changed)),
            Row::Hunk(_) => None,
        };
        let below = self.rows[top..].iter().find_map(in_row);
        below.or_else(|| self.rows.iter().find_map(in_row))
    }

    /// To the next line that can be taken, or the one before. With `takes` it gets the
    /// same answer as the one that is left, as when the pointer is dragged.
    fn go(&mut self, down: bool, takes: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.at() else {
            return;
        };
        let all = self.changed();
        let at = all.binary_search(&from).unwrap_or_else(|at| at);
        // The first press goes to the line that is marked already.
        let next = match down {
            true => (at + 1).min(all.len() - 1),
            false => at.saturating_sub(1),
        };
        let to = all[next];
        if takes {
            let ticked = self.repo(cx).is_some_and(|repo| repo.is_line_ticked(from));
            self.send(RepoMessage::LinesPicked(vec![to], ticked), window, cx);
        }
        self.cursor = Some(to);
        self.reveal(to, down);
        cx.notify();
    }

    /// Brings the line into view with some of what is around it.
    fn reveal(&self, place: Place, down: bool) {
        const AROUND: usize = 3;
        let has = |row: &Row| match *row {
            Row::Line(at) => at == place,
            Row::Pair(old, new) => old == Some(place) || new == Some(place),
            Row::Hunk(_) => false,
        };
        let Some(row) = self.rows.iter().position(has) else {
            return;
        };
        let beyond = match down {
            true => (row + AROUND).min(self.rows.len() - 1),
            false => row.saturating_sub(AROUND),
        };
        self.list.scroll_to_reveal_item(beyond);
        self.list.scroll_to_reveal_item(row);
    }

    fn pressed(&mut self, press: &Press, window: &mut Window, cx: &mut Context<Self>) {
        let Some((Key::Named(key), modifiers)) = shortcuts::parse(&press.0) else {
            return cx.propagate();
        };
        if modifiers.command() {
            return cx.propagate();
        }
        match key {
            Named::ArrowDown | Named::ArrowUp if self.can_pick() => {
                self.go(key == Named::ArrowDown, false, window, cx);
            }
            Named::Space if self.can_pick() => {
                if let Some(place) = self.at() {
                    let ticked = self.repo(cx).is_some_and(|repo| repo.is_line_ticked(place));
                    self.cursor = Some(place);
                    self.send(RepoMessage::LinesPicked(vec![place], !ticked), window, cx);
                }
            }
            _ if scroll::by(&self.list, key) => {
                self.cursor = None;
                cx.notify();
            }
            _ => cx.propagate(),
        }
    }

    /// What no chord of the window is made of.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let held = &event.keystroke.modifiers;
        let is_plain = !held.modified();
        let is_shift = held.shift && !held.control && !held.alt && !held.platform;
        match event.keystroke.key.as_str() {
            key @ ("down" | "up") if is_shift && self.can_pick() => {
                self.go(key == "down", true, window, cx);
            }
            key @ ("home" | "end") if is_plain => {
                let key = if key == "home" {
                    Named::Home
                } else {
                    Named::End
                };
                scroll::by(&self.list, key);
                self.cursor = None;
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    // ---- drawing ----

    fn row(&self, at: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.rows.get(at) else {
            return div().into_any_element();
        };
        match *row {
            Row::Hunk(hunk) => self.heading(hunk, cx).into_any_element(),
            Row::Line(place) => self
                .whole(at, cx)
                .child(self.side(at, Some(place), None, cx))
                .into_any_element(),
            Row::Pair(old, new) => self
                .whole(at, cx)
                .child(self.side(at, old, Some(Side::Old), cx))
                .child(div().flex_none().w(px(1.)).bg(cx.theme().border))
                .child(self.side(at, new, Some(Side::New), cx))
                .into_any_element(),
        }
    }

    fn whole(&self, at: usize, cx: &Context<Self>) -> Stateful<Div> {
        div()
            .id(("diff-row", at))
            .debug_selector(|| format!("diff-row-{at}"))
            .w_full()
            .flex()
            .on_mouse_move(cx.listener(move |this, event, window, cx| {
                this.keep_picking(at, event, window, cx);
            }))
    }

    /// One line with its numbers: all of the row, or half of it.
    fn side(
        &self,
        at: usize,
        place: Option<Place>,
        side: Option<Side>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let half = div()
            .flex_1()
            .min_w_0()
            .min_h(px(CODE_LINE))
            .flex()
            .font_family(MONOSPACE);
        let line = place.and_then(|place| Some((place, self.line_on(place, side)?)));
        let Some((place, line)) = line else {
            return half.bg(theme.sidebar).into_any_element();
        };

        let (sign, ink, back) = match line.kind {
            LineKind::Added => ("+", theme.success, Some(theme.added)),
            LineKind::Removed => ("−", theme.danger, Some(theme.removed)),
            LineKind::Context => (" ", theme.muted, None),
        };
        let changed = line.kind != LineKind::Context;
        let picked = changed
            && self.can_pick()
            && self.repo(cx).is_some_and(|repo| repo.is_line_ticked(place));
        let width = px(self.digits as f32 * 7.3 + 10.);
        let is_here = changed && self.here == Some(place);
        let number = |number: Option<u32>| {
            div()
                .flex_none()
                .w(width)
                .pr_1p5()
                .text_right()
                .children(number.map(|number| number.to_string()))
        };
        let numbers = match side {
            None => vec![number(line.old_lineno), number(line.new_lineno)],
            Some(Side::Old) => vec![number(line.old_lineno)],
            Some(Side::New) => vec![number(line.new_lineno)],
        };
        let name = match side {
            Some(Side::Old) => "diff-gutter-old",
            _ => "diff-gutter",
        };
        let gutter = div()
            .id((name, at))
            .group(name)
            .debug_selector(|| format!("{name}-{at}"))
            .flex()
            .flex_none()
            .when(is_here, |gutter| {
                gutter.bg(theme.selection).aria_active_descendant()
            })
            .text_color(if picked { theme.text } else { theme.muted })
            .when(self.can_pick(), |gutter| {
                gutter.child(
                    div()
                        .flex_none()
                        .w(px(24.))
                        .h(px(CODE_LINE))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(changed, |cell| {
                            cell.child(tick(picked, is_here, name, theme))
                        }),
                )
            })
            .children(numbers)
            .when(self.can_pick() && changed, |gutter| {
                let text = &self.model.read(cx).state().app.text;
                let pick = text.get(match self.ticks_lines(cx) {
                    true => "diff.take-line",
                    false => "diff.pick-line",
                });
                gutter
                    .cursor_pointer()
                    .role(Role::CheckBox)
                    .aria_label(format!("{pick}: {}", line.text))
                    .aria_toggled(if picked {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.start_picking(at, side, window, cx);
                        }),
                    )
                    // From a screen reader, which has no pointer to press.
                    .on_a11y_action(AccessibleAction::Click, {
                        let this = cx.entity();
                        move |_, window, cx| {
                            this.update(cx, |this, cx| {
                                this.start_picking(at, side, window, cx);
                                this.drag = None;
                            });
                        }
                    })
            });

        let number = line.new_lineno.or(line.old_lineno).unwrap_or_default();
        let words = &self.model.read(cx).state().app.text;
        let heard = match line.kind {
            LineKind::Added => {
                format!("{number}, {}: {}", words.get("heard.line.added"), line.text)
            }
            LineKind::Removed => format!(
                "{number}, {}: {}",
                words.get("heard.line.removed"),
                line.text
            ),
            LineKind::Context => format!("{number}: {}", line.text),
        };
        let lines = match side {
            Some(Side::Old) if !self.old_lines.is_empty() => &self.old_lines,
            _ => &self.lines,
        };
        let code = lines.get(place.0).and_then(|lines| lines.get(place.1));
        let ending = line.no_newline.then(|| {
            let text = &self.model.read(cx).state().app.text;
            div()
                .text_color(theme.muted)
                .italic()
                .child(text.get("diff.no-newline").to_owned())
        });
        half.when_some(back, |half, back| half.bg(back))
            .child(gutter)
            .child(
                div()
                    .flex_none()
                    .w(px(18.))
                    .text_center()
                    .text_color(ink)
                    .child(sign),
            )
            .child(
                div()
                    .id(match side {
                        Some(Side::New) => ("diff-line-new", at),
                        _ => ("diff-line", at),
                    })
                    .role(Role::Label)
                    .aria_value(heard)
                    .flex_1()
                    .min_w_0()
                    .pr_3()
                    .children(code.map(Line::draw))
                    .children(ending),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    // The window would take the keyboard from the menu.
                    window.prevent_default();
                    this.open_line_menu(place, side, event.position, window, cx);
                }),
            )
            .into_any_element()
    }

    fn heading(&self, at: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let tick = self.hunk_tick(at, cx);
        let text = &self.model.read(cx).state().app.text;
        let Some(hunk) = self.hunks().get(at) else {
            return div().into_any_element();
        };
        let here = at == self.hunk && self.hunks().len() > 1;
        // With lines of it picked, "stage this hunk" is ambiguous.
        let partly = self.repo(cx).is_some_and(|repo| match &repo.detail {
            DetailPane::WorkingDirectory { lines, .. } => lines.iter().any(|(h, _)| *h == at),
            _ => false,
        });
        let button = |name: &'static str, key: &str, message: RepoMessage| {
            let model = self.model.clone();
            Button::new((name, at), text.get(key).to_owned())
                .compact()
                .on_click(move |_, window, cx| send(&model, message.clone(), window, cx))
        };
        let stage = RepoMessage::HunkStageRequested(at);
        let discard = RepoMessage::HunkDiscardRequested(at);
        let actions = match self.section {
            _ if partly || !self.can_pick() => vec![],
            Some(Section::Unstaged) if tick.is_some() => {
                vec![button("discard-hunk", "diff.discard-hunk", discard).quiet()]
            }
            Some(Section::Unstaged) => vec![
                button("discard-hunk", "diff.discard-hunk", discard).quiet(),
                button("stage-hunk", "diff.stage-hunk", stage),
            ],
            Some(Section::Staged) => vec![button("stage-hunk", "diff.unstage-hunk", stage)],
            _ => vec![],
        };

        div()
            .debug_selector(|| format!("hunk-{at}"))
            .relative()
            .w_full()
            .h(px(32.))
            .px_3()
            // Its box is above those of its lines.
            .when(tick.is_some(), |row| row.pl_1())
            .flex()
            .items_center()
            .gap_2()
            .bg(theme.card)
            .border_b_1()
            .when(at > 0, |row| row.border_t_1())
            .border_color(theme.border)
            .when(here, |row| {
                row.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .h_full()
                        .w(px(2.))
                        .bg(theme.accent),
                )
            })
            .children(tick)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(MONOSPACE)
                    .text_color(theme.muted)
                    .map(|header| {
                        let count = self.hunks().len();
                        let counts: [(&str, &dyn std::fmt::Display); 2] =
                            [("at", &(at + 1)), ("count", &count)];
                        let lines = hunk.header.trim_end();
                        let heard = format!("{}, {lines}", text.fill("heard.hunk", &counts));
                        let header = header.id(("hunk-header", at)).role(Role::Heading);
                        // J and K leave the keyboard where it is.
                        let header = header.aria_label(heard);
                        if here { header.announced() } else { header }
                    })
                    .child(hunk.header.trim_end().to_owned()),
            )
            .children(actions)
            .into_any_element()
    }

    /// The file's name, how much of it changed, and what can be done with it.
    fn header(
        &self,
        path: &Path,
        status: Option<&ChangeStatus>,
        repo: &OpenRepo,
        text: &Catalogue,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (added, removed) = self.file.as_ref().map(diff::counts).unwrap_or_default();
        let from = match status {
            Some(ChangeStatus::Renamed { from } | ChangeStatus::Copied { from }) => {
                Some(format!("{} → ", from.display()))
            }
            _ => None,
        };
        let (folder, name) = split(path);
        // One piece of text, or the two would be cut and wrapped each by itself.
        let before = from.unwrap_or_default() + &folder.unwrap_or_default();
        let whole_path = format!("{before}{name}");

        let halves = match repo.selection {
            Some(Selection::WorkingDirectory) => halves(path, &repo.status),
            _ => None,
        };
        let both = [text.get("diff.unstaged"), text.get("diff.staged")].map(str::to_owned);
        let is_below = {
            let choice = halves.map(|_| {
                let wide = |word| wide(word, FontWeight::SEMIBOLD, window) + 26.;
                18. + both.iter().map(|word| wide(word)).sum::<f32>()
            });
            let button = |word: &String| wide(word, FontWeight::NORMAL, window) + 34.;
            // With lines picked and without, or the lines would move while they are.
            let changed = if self.can_pick() { added + removed } else { 0 };
            let buttons = [0, changed].map(|picked| {
                let labels = action_labels(repo, picked, text);
                labels.iter().map(button).sum::<f32>()
            });
            let buttons = buttons[0].max(buttons[1]);
            // Its edges, and the two buttons without words.
            let needed = 24. + NAME + 72. + choice.unwrap_or_default() + buttons;
            buttons > 0. && room(&self.model.read(cx).state().app, repo, window) < needed
        };
        let switch = halves.map(|(unstaged, staged)| {
            let model = self.model.clone();
            Segmented::new(
                "half",
                both,
                usize::from(self.section == Some(Section::Staged)),
                move |half, window, cx| {
                    let row = if half == 0 { unstaged } else { staged };
                    send(&model, RepoMessage::StagingRowSelected(row), window, cx);
                },
            )
        });

        let mode = self.mode_button(text);
        // A file that is new here has no history to blame.
        let blamed_at = match (&repo.detail, status) {
            (_, Some(ChangeStatus::Added | ChangeStatus::Deleted) | None) => None,
            (DetailPane::Commit { detail, .. }, _) => Some(detail.commit.id),
            (_, Some(ChangeStatus::Renamed { .. } | ChangeStatus::Copied { .. })) => None,
            _ => repo.head.target(),
        };
        let this = cx.entity();
        let whole = path.to_path_buf();
        let more = IconButton::new("diff-more", Icon::More, text.get("diff.more").to_owned())
            .open(self.menu.is_some())
            .opens(move |at, window, cx| {
                this.update(cx, |this, cx| {
                    this.open_file_menu(whole.clone(), blamed_at, at, window, cx);
                });
            });

        let name = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .child(Cut::new("path", whole_path.clone()).drawn(self::path(
                        Some(before),
                        name,
                        theme,
                    )))
                    .debug_selector(|| "diff-path".into())
                    .id("diff-path")
                    .role(Role::Heading)
                    .aria_label(whole_path),
            )
            .when(added + removed > 0, |line| {
                line.child(changes(added, removed, text, theme))
            });
        let actions = self.file_actions(path, repo, text);
        let mode = (!self.rows.is_empty()).then_some(mode);
        let line = || div().flex().items_center().gap_2();
        let header = div()
            .debug_selector(|| "diff-header".into())
            .flex_none()
            .px_3()
            .border_b_1()
            .border_color(theme.border);
        if is_below {
            let actions = line().flex_wrap().justify_end().ml_auto().children(actions);
            let below = line().flex_wrap().pb_2().children(switch).child(actions);
            let first = line().h(px(40.)).child(name).children(mode).child(more);
            return header.child(first).child(below);
        }
        header.min_h(px(44.)).flex().items_center().child(
            line()
                .w_full()
                .child(name)
                .children(switch)
                .children(actions)
                .children(mode)
                .child(more),
        )
    }

    /// Whose file it is and what it is called, and the way back to the table.
    fn task_header(
        &self,
        open: &OpenFile,
        text: &Catalogue,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let state = &self.model.read(cx).state().app;
        let owner = state.overview_shown().map(|one| one.name_of(&open.member));
        let owner = owner.unwrap_or_default();
        let path = open.file.display().to_string();
        let (folder, name) = split(&open.file);
        let (added, removed) = self.file.as_ref().map(diff::counts).unwrap_or_default();
        let mode = self.mode_button(text);
        let model = self.model.clone();
        let close = IconButton::new(
            "task-file-close",
            Icon::Close,
            text.get("task.close").to_owned(),
        )
        .on_click(move |_, window, cx| {
            model.update(cx, |model, cx| {
                model.send(TaskMessage::FileClosed.into(), window, cx);
            });
        });
        let heard = format!("{owner}, {path}");
        let path = Cut::new("path", path).drawn(self::path(folder, name, theme));
        div()
            .debug_selector(|| "diff-header".into())
            .flex_none()
            .min_h(px(44.))
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .gap_2()
                            .child(div().flex_none().text_color(theme.muted).child(owner))
                            .child(path.min_w_0())
                            .id("diff-path")
                            .role(Role::Heading)
                            .aria_label(heard),
                    )
                    .when(added + removed > 0, |line| {
                        line.child(changes(added, removed, text, theme))
                    }),
            )
            .when(!self.rows.is_empty(), |header| header.child(mode))
            .child(close)
    }

    /// Says that something is not there, and why no line has a box.
    fn whitespace_note(&self, text: &Catalogue, theme: Theme) -> impl IntoElement + use<> {
        let model = self.model.clone();
        let show = text.get("diff.show-whitespace").to_owned();
        let show = Button::new("show-whitespace", show).compact().quiet();
        div()
            .debug_selector(|| "whitespace-note".into())
            .flex_none()
            .h(px(32.))
            .px_3()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .bg(theme.card)
            .border_b_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted)
            .child(div().min_w_0().truncate().reads(
                "whitespace-hidden",
                text.get("diff.whitespace-hidden").to_owned(),
            ))
            .child(show.on_click(move |_, window, cx| {
                send(&model, RepoMessage::WhitespaceToggled, window, cx);
            }))
    }

    fn lines_of_it(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let bar = scroll::bar("diff-bar", self.list.clone(), theme, window, cx);
        let label = self
            .model
            .read(cx)
            .state()
            .app
            .text
            .get("diff.lines")
            .to_owned();
        let can_pick = self.can_pick();
        div()
            .id("diff-lines")
            .debug_selector(|| "diff-lines".into())
            .role(Role::Group)
            .aria_label(label)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::pressed))
            .on_key_down(cx.listener(Self::key_down))
            // Where there is nothing to take, the arrows stay with the list beside it.
            .on_mouse_down(MouseButton::Left, move |_, window, _| {
                if !can_pick {
                    window.prevent_default();
                }
            })
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(move |style| style.border_color(theme.accent))
            .flex_1()
            .min_h_0()
            .relative()
            .text_size(px(CODE))
            .line_height(px(CODE_LINE))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.drag = None),
            )
            .child(
                list(
                    self.list.clone(),
                    cx.processor(|this, at, _, cx| this.row(at, cx)),
                )
                .size_full(),
            )
            .child(bar)
    }

    /// Stage, unstage and discard, for the lines picked or else for the file. Only discard
    /// while the commit takes what is ticked.
    fn file_actions(&self, path: &Path, repo: &OpenRepo, text: &Catalogue) -> Vec<Button> {
        let DetailPane::WorkingDirectory {
            lines,
            selected: Some(row),
            ..
        } = &repo.detail
        else {
            return Vec::new();
        };
        let paths = vec![path.to_path_buf()];
        // The boxes do the rest while the commit is what is ticked.
        let is_ticked = !repo.commits_index();
        let count = match is_ticked {
            _ if self.is_abridged() => 0,
            true => repo.lines_left_out().len(),
            false => lines.len(),
        };
        let does = match (row.section, count) {
            (_, 0) if is_ticked => vec![],
            _ if is_ticked => vec![("discard-lines", RepoMessage::SelectedLinesDiscardRequested)],
            (Section::Staged, 0) => vec![("stage-file", RepoMessage::UnstageRequested(paths))],
            (_, 0) => vec![("stage-file", RepoMessage::StageRequested(paths))],
            (Section::Staged, _) => vec![("stage-lines", RepoMessage::SelectedLinesStageRequested)],
            _ => vec![
                ("discard-lines", RepoMessage::SelectedLinesDiscardRequested),
                ("stage-lines", RepoMessage::SelectedLinesStageRequested),
            ],
        };
        let labels = action_labels(repo, count, text);
        let buttons = labels.into_iter().zip(does).map(|(label, (id, message))| {
            let model = self.model.clone();
            let button = Button::new(id, label)
                .on_click(move |_, window, cx| send(&model, message.clone(), window, cx));
            match id {
                "discard-lines" => button.quiet(),
                _ => button,
            }
        });
        buttons.collect()
    }
}

/// The hunks with the lines that the old side has. None where they are the same ones.
fn before(content: &FileDiffContent) -> Vec<Hunk> {
    if !matches!(content, FileDiffContent::Abridged { .. }) {
        return Vec::new();
    }
    let mut hunks = content.hunks().to_vec();
    for line in hunks.iter_mut().flat_map(|hunk| &mut hunk.lines) {
        *line = content.old_line(line).clone();
    }
    hunks
}

/// Whether two rows, one of each way to draw a diff, have a line in common.
fn meet(one: Row, other: Row) -> bool {
    match (one, other) {
        (Row::Hunk(one), Row::Hunk(other)) => one == other,
        (Row::Line(line), Row::Pair(old, new)) | (Row::Pair(old, new), Row::Line(line)) => {
            old == Some(line) || new == Some(line)
        }
        _ => false,
    }
}

/// How wide what is read of a file is. Worked out and not measured, so that it is right at
/// once when the window or a divider changes it.
pub(crate) fn room(state: &State, repo: &OpenRepo, window: &Window) -> f32 {
    let layout = &state.layout;
    let window = f32::from(crate::chrome::inside(window).width);
    let is_beside_files = matches!(repo.detail, DetailPane::Commit { .. });
    let files = if is_beside_files && state.overview_shown().is_none() {
        layout.files_in(window) + 1.
    } else {
        0.
    };
    window - layout.sidebar_in(window) - 1. - files
}

/// What the buttons for the file that is open say with `picked` lines of it picked, or
/// left out of the commit.
fn action_labels(repo: &OpenRepo, picked: usize, text: &Catalogue) -> Vec<String> {
    let counted = |one, other| {
        let key = if picked == 1 { one } else { other };
        text.fill(key, &[("count", &picked)])
    };
    match (section(&repo.detail), picked) {
        (None | Some(Section::Conflicted), _) => vec![],
        (_, 0) if !repo.commits_index() => vec![],
        _ if !repo.commits_index() => {
            vec![counted("diff.discard-left.one", "diff.discard-left.other")]
        }
        (Some(Section::Staged), 0) => vec![text.get("diff.unstage-file").to_owned()],
        (_, 0) => vec![text.get("diff.stage-file").to_owned()],
        (Some(Section::Staged), _) => {
            vec![counted(
                "diff.unstage-lines.one",
                "diff.unstage-lines.other",
            )]
        }
        _ => vec![
            counted("diff.discard-lines.one", "diff.discard-lines.other"),
            counted("diff.stage-lines.one", "diff.stage-lines.other"),
        ],
    }
}

impl Render for DiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        if theme != self.theme {
            self.colour(cx);
        }
        // With the pointer nobody needs to be told where it is.
        let has_keyboard = self.focus.is_focused(window) && window.last_input_was_keyboard();
        self.here = self.at().filter(|_| has_keyboard && self.can_pick());
        let state = &self.model.read(cx).state().app;
        if let Some(room) = state.active_repo().map(|repo| room(state, repo, window)) {
            self.fit(room);
        }
        let is_narrow = self.is_narrow;
        if self.model.read(cx).state().app.diff_is_narrow != is_narrow {
            let model = self.model.clone();
            cx.defer(move |cx| model.update(cx, |model, cx| model.diff_fits(is_narrow, cx)));
        }
        let app = &self.model.read(cx).state().app;
        let text = &app.text;
        let base = div()
            .debug_selector(|| "diff".into())
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.window)
            .text_sm()
            .text_color(theme.text);
        let Some(repo) = app.active_repo() else {
            return base;
        };

        if self.is_task {
            let Some(open) = self.task_file(cx) else {
                return base;
            };
            let instead = match (&open.diff, &self.file) {
                (None, _) => {
                    let reading = text.get("workspace.reading").to_owned();
                    Err(being_read(reading, theme).into_any_element())
                }
                (Some(Err(error)), _) => Ok(Some(app.explain(error).0)),
                (Some(Ok(_)), Some(file)) => Ok(diff::instead(file, text)),
                (Some(Ok(_)), None) => {
                    let key = match open.row.section {
                        Section::Conflicted => "diff.conflict",
                        Section::Untracked if is_folder(&open.file) => "diff.untracked.folder",
                        _ => "diff.untracked",
                    };
                    Ok(Some(text.get(key).to_owned()))
                }
            };
            let header = self.task_header(open, text, cx).into_any_element();
            return base.child(header).child(match instead {
                Err(reading) => reading,
                Ok(Some(instead)) => said(instead, theme).into_any_element(),
                Ok(None) => self.lines_of_it(window, cx).into_any_element(),
            });
        }

        // What the file is called, and what to say when it has no diff.
        let (path, status, instead) = match (&self.file, open_row(&repo.detail)) {
            (Some(file), _) => (
                file.path.clone(),
                Some(&file.status),
                diff::instead(file, text),
            ),
            (None, Some(row)) => match row.section {
                Section::Untracked => match repo.status.untracked.get(row.index) {
                    Some(path) => (
                        path.clone(),
                        None,
                        Some(
                            text.get(if repo.status.is_nested(path) {
                                "diff.untracked.repository"
                            } else if is_folder(path) {
                                "diff.untracked.folder"
                            } else {
                                "diff.untracked"
                            })
                            .to_owned(),
                        ),
                    ),
                    None => return base,
                },
                Section::Conflicted => match repo.status.conflicted.get(row.index) {
                    Some(conflict) => (
                        conflict.path.clone(),
                        None,
                        Some(text.get("diff.conflict").to_owned()),
                    ),
                    None => return base,
                },
                Section::Staged | Section::Unstaged => return base,
            },
            (None, None) => return base.child(said(text.get("diff.none").to_owned(), theme)),
        };

        let header = self
            .header(&path, status, repo, text, window, cx)
            .into_any_element();
        let hidden = self
            .is_abridged()
            .then(|| self.whitespace_note(text, theme));
        base.child(header)
            .children(hidden)
            .child(match (&self.pictures, instead) {
                (Some(both), _) => compared(both, text, theme).into_any_element(),
                (None, Some(instead)) => said(instead, theme).into_any_element(),
                (None, None) => self.lines_of_it(window, cx).into_any_element(),
            })
            .children(self.menu.as_ref().map(|(menu, _)| menu.clone()))
    }
}

/// The files of the picture that is open: before, and after. A picture is a copy of one,
/// so it is made once and not whenever anything happens.
#[derive(Debug)]
struct Versions {
    path: PathBuf,
    both: [Option<Arc<Vec<u8>>>; 2],
}

impl Versions {
    fn of(repo: &OpenRepo) -> Option<Self> {
        let preview = repo.preview.as_ref()?;
        let Some(Content::Picture { old, new }) = &preview.content else {
            return None;
        };
        Some(Self {
            path: preview.of.path.clone(),
            both: [old.clone(), new.clone()],
        })
    }

    fn pictures(&self) -> Option<[Option<Arc<Image>>; 2]> {
        let ready = |bytes: &Option<Arc<Vec<u8>>>| image(&self.path, bytes.as_ref()?);
        let both = self.both.each_ref().map(ready);
        both.iter().any(Option::is_some).then_some(both)
    }
}

impl PartialEq for Versions {
    /// By where they are and not by what is in them, which may be many megabytes.
    fn eq(&self, other: &Self) -> bool {
        let same = |at: usize| match (&self.both[at], &other.both[at]) {
            (Some(one), Some(other)) => Arc::ptr_eq(one, other),
            (one, other) => one.is_none() && other.is_none(),
        };
        self.path == other.path && same(0) && same(1)
    }
}

/// The versions of a picture beside each other, each fitted to its half. One that
/// was added or deleted has the pane to itself.
fn compared(both: &[Option<Arc<Image>>; 2], text: &Catalogue, theme: Theme) -> impl IntoElement {
    let keys = match both {
        [None, _] => ["diff.picture.before", "diff.picture.added"],
        [_, None] => ["diff.picture.deleted", "diff.picture.after"],
        _ => ["diff.picture.before", "diff.picture.after"],
    };
    let tones = [theme.danger, theme.success];
    let versions = both.iter().zip(keys).zip(tones).enumerate();
    div()
        .debug_selector(|| "pictures".into())
        .flex_1()
        .min_h_0()
        .flex()
        .gap_3()
        .p_3()
        .children(versions.filter_map(|(at, ((picture, key), tone))| {
            let picture = picture.clone()?;
            let size = format::bytes(picture.bytes().len() as u64);
            let version = div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .text_xs()
                        .child(
                            div()
                                .text_color(tone)
                                .reads(("picture", at), text.get(key).to_owned()),
                        )
                        .child(
                            div()
                                .text_color(theme.muted)
                                .reads(("picture-size", at), size),
                        ),
                )
                .child(framed(picture, at, text, theme));
            Some(version)
        }))
}

/// `+12 −3`.
pub fn changes(
    added: usize,
    removed: usize,
    text: &Catalogue,
    theme: Theme,
) -> impl IntoElement + use<> {
    let counts: [(&str, &dyn std::fmt::Display); 2] = [("added", &added), ("removed", &removed)];
    div()
        .id("line-counts")
        .role(Role::Label)
        .aria_value(text.fill("heard.counts", &counts))
        .flex_none()
        .flex()
        .gap_1p5()
        .text_xs()
        .child(div().text_color(theme.success).child(format!("+{added}")))
        .child(div().text_color(theme.danger).child(format!("−{removed}")))
}

/// One sentence in the middle of an otherwise empty pane.
pub fn said(what: String, theme: Theme) -> impl IntoElement {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .p_6()
        .text_center()
        .text_color(theme.muted)
        .child(div().max_w(px(420.)).reads("said", what))
}

/// The same for what is still being read.
pub fn being_read(what: String, theme: Theme) -> impl IntoElement {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .gap_2()
        .p_6()
        .text_color(theme.muted)
        .child(motion::spinner(px(14.), theme.accent))
        .child(div().reads("said", what))
        .with_animation("being-read", motion::not_at_once(), |said, shown| {
            said.opacity(shown)
        })
}

/// The box in the margin of a changed line. All of the margin in `group` can be pressed.
fn tick(picked: bool, is_here: bool, group: &'static str, theme: Theme) -> impl IntoElement {
    let edge = match picked || is_here {
        true => theme.accent,
        false => theme.muted,
    };
    div()
        .size(px(14.))
        .rounded_sm()
        .border_1()
        .border_color(edge)
        .when(!picked, |tick| {
            tick.group_hover(group, move |tick| tick.border_color(theme.accent))
        })
        .flex()
        .items_center()
        .justify_center()
        .when(picked, |tick| {
            tick.bg(theme.accent)
                .child(icon(Icon::Check, px(10.), theme.on_accent))
        })
}

fn copies(label: &str, what: String) -> MenuItem {
    MenuItem::new(label.to_owned(), move |_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(what.clone()));
    })
    .icon(Icon::Copy)
}

fn send(model: &Entity<Model>, message: RepoMessage, window: &mut Window, cx: &mut App) {
    model.update(cx, |model, cx| {
        if let Some(index) = model.state().app.active {
            model.send(Message::Repo(index, message), window, cx);
        }
    });
}

fn open_row(detail: &DetailPane) -> Option<StagingRow> {
    match detail {
        DetailPane::WorkingDirectory { selected, .. } => *selected,
        _ => None,
    }
}

fn section(detail: &DetailPane) -> Option<Section> {
    open_row(detail).map(|row| row.section)
}

#[cfg(test)]
mod tests;
