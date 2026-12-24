//! The changes view of the left column: every changed file with a checkbox that
//! is Git's index, and the commit composer always underneath.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    AnyElement, App, Context, DismissEvent, Div, ElementId, Entity, Focusable as _, HighlightStyle,
    Hsla, IntoElement, MouseButton, MouseDownEvent, Pixels, Point, Render, Role, ScrollStrategy,
    SharedString, Stateful, StyledText, Subscription, UniformListScrollHandle, Window, div,
    prelude::*, px, uniform_list,
};
use hidegit_app::areas::{self, Line, area_of, by_area};
use hidegit_app::changes::{ChangedFile, Commit, Staged, What, is_folder, staged_of};
use hidegit_app::i18n::Catalogue;
use hidegit_app::message::{Message, RepoMessage};
use hidegit_app::state::{CHANGES_FILTER_ID, COMPOSER_FIELD_IDS, DetailPane, OpenRepo};
use hidegit_app::working::Kind;
use hidegit_core::IgnoreRule;
use hidegit_core::model::{ChangeStatus, Discarded};

use crate::areas::{Areas, Of, heading};
use crate::bar::sends;
use crate::branches;
use crate::components::{
    Accessible as _, Button, Checkbox, Checked, Cut, IconButton, Reads as _, Tooltip, worded,
};
use crate::icons::Icon;
use crate::menu::{Menu, MenuItem};
use crate::model::Model;
use crate::outside;
use crate::scroll;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::{ActiveTheme, Theme};

const ROW: f32 = 28.;
/// Three whole lines of 23 with what is around them, or it would cut one in half.
const DESCRIPTION: f32 = 80.;

/// The words of the filter, the one area, and the number of the areas.
type Narrowed = (String, Option<PathBuf>, u64);

pub struct Changes {
    model: Entity<Model>,
    filter: Entity<TextField>,
    subject: Entity<TextField>,
    body: Entity<TextField>,
    /// The files the filter leaves.
    files: Vec<ChangedFile>,
    /// Them as they are drawn, below headings where there are areas.
    lines: Vec<Line>,
    /// What `files` and `lines` were made of.
    listed: Option<(Arc<[ChangedFile]>, Narrowed)>,
    areas: Entity<Areas>,
    /// How many there are without it.
    count: usize,
    scroll: UniformListScrollHandle,
    menu: Option<(Entity<Menu>, Subscription)>,
    /// The file that menu is about.
    menu_of: Option<PathBuf>,
    /// It is the one of the stash button.
    is_stashing: bool,
    _subscriptions: [Subscription; 4],
}

impl std::fmt::Debug for Changes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Changes")
            .field("files", &self.files)
            .finish_non_exhaustive()
    }
}

impl Changes {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = model.read(cx).state().app.text.clone();
        let say = |key: &str| text.get(key).to_owned();
        let filter = cx.new(|cx| TextField::new(say("changes.filter"), window, cx));
        let subject = cx.new(|cx| TextField::new(say("commit.summary"), window, cx));
        let body = cx.new(|cx| TextField::new(say("commit.description"), window, cx).multiline());

        let subscriptions = [
            cx.observe(&model, |this, _, cx| this.refresh(cx)),
            cx.subscribe_in(
                &filter,
                window,
                |this, field, event, window, cx| match event {
                    TextFieldEvent::Edited => this.refresh(cx),
                    TextFieldEvent::Cancelled if field.read(cx).text().is_empty() => {
                        window.blur(cx);
                    }
                    TextFieldEvent::Cancelled => {
                        field.update(cx, |field, cx| field.set_text("", cx));
                        this.refresh(cx);
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(&subject, window, |this, field, event, window, cx| {
                let written = field.read(cx).text().to_owned();
                this.on_field(*event, RepoMessage::SubjectChanged(written), window, cx);
            }),
            cx.subscribe_in(&body, window, |this, field, event, window, cx| {
                let written = field.read(cx).text().to_owned();
                this.on_field(*event, RepoMessage::BodyChanged(written), window, cx);
            }),
        ];
        let areas = cx.new(|_| Areas::new(model.clone(), Of::Changes));
        let mut this = Self {
            model,
            filter,
            subject,
            body,
            files: Vec::new(),
            lines: Vec::new(),
            listed: None,
            areas,
            count: 0,
            scroll: UniformListScrollHandle::new(),
            menu: None,
            menu_of: None,
            is_stashing: false,
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this
    }

    fn repo<'a>(&self, cx: &'a App) -> Option<&'a OpenRepo> {
        self.model.read(cx).state().app.active_repo()
    }

    /// Reads the repository again: its files, and the message being written,
    /// which amending fills in.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let words = self.filter.read(cx).text().to_lowercase();
        let Some(repo) = self.repo(cx) else {
            self.files.clear();
            self.lines.clear();
            self.listed = None;
            self.count = 0;
            return;
        };
        let (subject, body) = (repo.draft.subject.clone(), repo.draft.body.clone());
        let files = repo.changed_files();
        let area = repo.narrowed();
        let now = (words, area.map(Path::to_path_buf), repo.areas.number());
        // Told of everything that happens, and most of it is not about the files.
        let is_same = self
            .listed
            .as_ref()
            .is_some_and(|(listed, how)| Arc::ptr_eq(listed, &files) && *how == now);
        if !is_same {
            self.count = files.len();
            let words: Vec<_> = now.0.split_whitespace().collect();
            let is_shown = |file: &&ChangedFile| {
                let is_in = area.is_none_or(|area| area_of(&repo.areas, &file.path) == Some(area));
                is_in
                    && (words.is_empty() || {
                        let path = file.path.to_string_lossy().to_lowercase();
                        words.iter().all(|word| path.contains(word))
                    })
            };
            let shown = files.iter().filter(is_shown).cloned().collect();
            // The button names the one that is left.
            let headed = if area.is_some() { &[][..] } else { &repo.areas };
            (self.files, self.lines) = by_area(shown, headed);
            self.listed = Some((files, now));
        }
        self.subject
            .update(cx, |field, cx| field.set_text(&subject, cx));
        self.body.update(cx, |field, cx| field.set_text(&body, cx));
        cx.notify();
    }

    fn send(&self, message: RepoMessage, window: &mut Window, cx: &mut App) {
        self.model.update(cx, |model, cx| {
            if let Some(index) = model.state().app.active {
                model.send(Message::Repo(index, message), window, cx);
            }
        });
    }

    fn on_field(
        &mut self,
        event: TextFieldEvent,
        written: RepoMessage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextFieldEvent::Edited => self.send(written, window, cx),
            TextFieldEvent::Confirmed => self.commit(window, cx),
            TextFieldEvent::Cancelled => window.blur(cx),
            TextFieldEvent::Blurred => {
                self.send(RepoMessage::EditingChanged(false), window, cx);
            }
        }
    }

    /// Does what the button says, from the button or from the keyboard.
    fn commit(&self, window: &mut Window, cx: &mut Context<Self>) {
        let message = self
            .repo(cx)
            .and_then(|repo| Commit::of(repo).message(&repo.draft));
        if let Some(message) = message {
            self.send(message, window, cx);
        }
    }

    /// Ticks or unticks `files`, which are all those shown or those of one area.
    fn toggle(
        &self,
        files: &[ChangedFile],
        stage: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths: Vec<_> = files
            .iter()
            .filter(|file| !file.is_conflicted())
            .filter(|file| {
                if stage {
                    file.staged != Staged::Everything
                } else {
                    file.staged != Staged::Nothing
                }
            })
            .map(|file| file.path.clone())
            .collect();
        if paths.is_empty() {
            return;
        }
        self.send(RepoMessage::Ticked(paths, stage), window, cx);
    }

    /// Opens the file `by` rows from the one that is open, or the first one.
    pub fn step(&self, by: i32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(last) = self.files.len().checked_sub(1) else {
            return;
        };
        let open = self.files.iter().position(|file| self.is_open(file, cx));
        let to = open.map_or(0, |at| at.saturating_add_signed(by as isize).min(last));
        if open != Some(to) {
            let line = self.lines.iter().position(|line| *line == Line::File(to));
            self.scroll
                .scroll_to_item(line.unwrap_or(to), ScrollStrategy::Nearest);
            self.send(
                RepoMessage::StagingRowSelected(self.files[to].row),
                window,
                cx,
            );
        }
    }

    fn is_open(&self, file: &ChangedFile, cx: &App) -> bool {
        self.repo(cx).is_some_and(|repo| match &repo.detail {
            DetailPane::WorkingDirectory {
                selected: Some(row),
                ..
            } => file.holds(*row, &repo.status),
            _ => false,
        })
    }

    fn open_menu(
        &mut self,
        file: &ChangedFile,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = &self.model.read(cx).state().app.text;
        let item = |key: &str, message: RepoMessage| {
            let model = self.model.clone();
            MenuItem::new(text.get(key).to_owned(), move |window, cx| {
                model.update(cx, |model, cx| {
                    if let Some(index) = model.state().app.active {
                        model.send(Message::Repo(index, message.clone()), window, cx);
                    }
                });
            })
        };
        let paths = vec![file.path.clone()];
        let why = |key: &str, is_off: bool| {
            let key = match file.is_conflicted() {
                true => "menu.why.conflict",
                false => is_off.then_some(key)?,
            };
            Some(text.get(key).to_owned())
        };
        // What its checkbox does.
        let takes = file.staged != Staged::Everything;
        let (key, glyph) = match takes {
            true => ("changes.take", Icon::Plus),
            false => ("changes.leave", Icon::Minus),
        };
        let tick = item(key, RepoMessage::Ticked(paths.clone(), takes)).icon(glyph);
        let tick = tick.off(why("menu.why.conflict", false));
        // What is in the index survives a discard, so a file that is there whole has
        // nothing to lose here.
        let whole = self.repo(cx).is_some_and(|repo| {
            let is_it = |path: &PathBuf| *path == file.path;
            let status = &repo.status;
            !status.unstaged.iter().any(|change| is_it(&change.path))
                && !status.untracked.iter().any(is_it)
        });
        let is_new = self
            .repo(cx)
            .is_some_and(|repo| repo.status.fates().of(&file.path) == Discarded::Deleted);
        let discard = match is_new {
            true => "changes.delete",
            false => "changes.discard",
        };
        let discard = item(discard, RepoMessage::DiscardRequested(paths))
            .icon(Icon::Trash)
            .danger()
            .off(why("menu.why.staged", whole));
        let discard = (!file.nested).then_some(discard);

        let ignores = self.ignores(file, cx);
        let copies = outside::copies(&self.model, &file.path, cx);
        let gone = matches!(&file.what, What::Changed(ChangeStatus::Deleted));
        let outside = outside::file_items(&self.model, &file.path, gone, cx);
        let menu = cx.new(|cx| {
            let menu = Menu::new(cx).at(at).item(tick).separator();
            let menu = ignores.into_iter().fold(menu, Menu::item).separator();
            let menu = copies.into_iter().fold(menu, Menu::item).separator();
            let menu = outside.into_iter().fold(menu, Menu::item);
            match discard {
                Some(discard) => menu.separator().item(discard),
                None => menu,
            }
        });
        self.show_menu(menu, window, cx);
        self.menu_of = Some(file.path.clone());
    }

    /// The entries that add a line to `.gitignore`: for this file, and for all that are
    /// like it. What Git has already it does not ignore.
    fn ignores(&self, file: &ChangedFile, cx: &App) -> Vec<MenuItem> {
        let text = &self.model.read(cx).state().app.text;
        let item = |label: String, rule: Option<IgnoreRule>| {
            let model = self.model.clone();
            let run = move |window: &mut Window, cx: &mut App| {
                let Some(rule) = rule.clone() else { return };
                model.update(cx, |model, cx| {
                    if let Some(index) = model.state().app.active {
                        let message = Message::Repo(index, RepoMessage::Ignored(rule));
                        model.send(message, window, cx);
                    }
                });
            };
            MenuItem::new(label, run).icon(Icon::Ignore)
        };
        let is_folder = is_folder(&file.path);
        let only = IgnoreRule::only(&file.path);
        let key = match is_folder {
            true => "changes.ignore.folder",
            false => "changes.ignore",
        };
        if file.what != What::Untracked || only.is_none() {
            let why = (file.what != What::Untracked).then(|| text.get("menu.why.tracked"));
            let off = item(text.get(key).to_owned(), None).disabled(true);
            return vec![off.off(why.map(str::to_owned))];
        }
        let mut items = vec![item(text.get(key).to_owned(), only)];
        let name = file.path.file_name().unwrap_or_default().to_string_lossy();
        let alike = match file.path.extension() {
            _ if is_folder => None,
            Some(ending) => {
                let ending = format!(".{}", ending.to_string_lossy());
                let label = text.fill("changes.ignore.ending", &[("ending", &ending)]);
                Some((label, IgnoreRule::ending(&file.path)))
            }
            // `.DS_Store` and such, which are the same in every folder.
            None if name.starts_with('.') => {
                let label = text.fill("changes.ignore.named", &[("name", &name)]);
                Some((label, IgnoreRule::named(&file.path)))
            }
            None => None,
        };
        items.extend(alike.map(|(label, rule)| item(label, rule)));
        items
    }

    /// Opens the ways to stash what is listed, below the button at `at`.
    fn open_stashes(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.stashes(cx);
        let menu = cx.new(|cx| items.into_iter().fold(Menu::new(cx).at(at), Menu::item));
        self.show_menu(menu, window, cx);
        self.is_stashing = true;
    }

    /// What can be done to all that is listed, beside the pointer at `at`.
    fn open_menu_of_all(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo(cx).filter(|_| !self.files.is_empty()) else {
            return;
        };
        let text = &self.model.read(cx).state().app.text;
        let why = match repo.status.conflicted.is_empty() {
            true => "menu.why.in-progress",
            false => "menu.why.conflict",
        };
        let why = (!repo.can_discard_all()).then(|| text.get(why).to_owned());
        let discard = MenuItem::new(self.discards_all(text), self.discard_all(cx))
            .icon(Icon::Trash)
            .danger()
            .off(why);
        let stashes = self.stashes(cx);
        let menu = cx.new(|cx| {
            let has_others = !stashes.is_empty();
            let menu = stashes.into_iter().fold(Menu::new(cx).at(at), Menu::item);
            let menu = if has_others { menu.separator() } else { menu };
            menu.item(discard)
        });
        self.show_menu(menu, window, cx);
    }

    /// What throwing all of it away is called. A filter hides files, and what it hides
    /// stays.
    fn discards_all(&self, text: &Catalogue) -> String {
        let shown = self.files.len();
        match shown < self.count {
            true => text.fill("changes.discard-all.some", &[("shown", &shown)]),
            false => text.get("changes.discard-all").to_owned(),
        }
    }

    fn discard_all(&self, cx: &App) -> impl Fn(&mut Window, &mut App) + 'static + use<> {
        let files = self.files.iter().map(|file| file.path.clone()).collect();
        let index = self.model.read(cx).state().app.active.unwrap_or_default();
        let asks = RepoMessage::DiscardAllRequested(Some(files));
        sends(&self.model, Message::Repo(index, asks))
    }

    /// The ways to stash what is listed.
    fn stashes(&self, cx: &App) -> Vec<MenuItem> {
        let state = &self.model.read(cx).state().app;
        let Some(repo) = state.active_repo() else {
            return Vec::new();
        };
        branches::stashes_to_make(repo)
            .into_iter()
            .map(|(all, key)| {
                let prompt = branches::new_stash(all, &state.text);
                let asks = Message::PromptRequested(Box::new(prompt));
                MenuItem::new(state.text.get(key).to_owned(), sends(&self.model, asks))
                    .icon(Icon::Stash)
            })
            .collect()
    }

    fn show_menu(&mut self, menu: Entity<Menu>, window: &mut Window, cx: &mut Context<Self>) {
        menu.focus_handle(cx).focus(window, cx);
        let closed = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.menu = None;
            this.menu_of = None;
            this.is_stashing = false;
            cx.notify();
        });
        self.menu = Some((menu, closed));
        self.menu_of = None;
        self.is_stashing = false;
        cx.notify();
    }

    fn line(&self, line: usize, cx: &mut Context<Self>) -> AnyElement {
        match &self.lines[line] {
            Line::File(at) => self.row(*at, cx),
            Line::Area(area) => self.area(line, area.as_deref(), cx),
        }
    }

    /// The files below the heading at `line`.
    fn files_of(&self, line: usize) -> &[ChangedFile] {
        let after = self.lines.get(line + 1..).unwrap_or_default();
        let mut own = after.iter().map_while(|line| match line {
            Line::File(at) => Some(*at),
            Line::Area(_) => None,
        });
        let Some(first) = own.next() else {
            return &[];
        };
        &self.files[first..=own.last().unwrap_or(first)]
    }

    fn area(&self, line: usize, area: Option<&Path>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let text = &self.model.read(cx).state().app.text;
        let files = self.files_of(line);
        let name = area.map_or_else(|| text.get("areas.none").to_owned(), areas::shown);
        let count = files.len();
        let tick = text.fill("areas.stage", &[("area", &name)]);
        let staged = Checkbox::new(
            ("area-staged", line),
            tick,
            checked(staged_of(files)),
            cx.processor(move |this, stage: bool, window, cx| {
                this.toggle(this.files_of(line), stage, window, cx);
            }),
        );
        heading(
            ("change-area", line),
            Some(staged.into_any_element()),
            name,
            count,
            theme,
        )
        .into_any_element()
    }

    fn row(&self, at: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let file = &self.files[at];
        let open = self.is_open(file, cx);
        let (letter, color) = mark(&file.what, theme);
        // The heading above it, or the button, says the rest.
        let area = self.repo(cx);
        let area = area.and_then(|repo| area_of(&repo.areas, &file.path));
        let inside = area.and_then(|area| file.path.strip_prefix(area).ok());
        let (folder, name) = split(inside.unwrap_or(&file.path));
        let shown = file.path.display().to_string();
        let row = file.row;
        let text = &self.model.read(cx).state().app.text;
        // What is cut off, and what the letter at the end means.
        let whole = format!("{shown}, {}", what_happened(&file.what, text));
        let mut heard = whole.clone();
        if !file.is_conflicted() {
            heard += ", ";
            heard += text.get(match file.staged {
                Staged::Nothing => "heard.left",
                Staged::Partly => "heard.taken-in-part",
                Staged::Everything => "heard.taken",
            });
        }

        let ticks = text.get(match file.staged {
            Staged::Everything => "changes.leave",
            Staged::Nothing | Staged::Partly => "changes.take",
        });
        let ticks = ticks.to_owned();

        div()
            .id(("change", at))
            .debug_selector(|| format!("change-{at}"))
            .role(Role::ListBoxOption)
            .aria_label(heard)
            .aria_selected(open)
            .aria_position_in_set(at)
            .when(open, |row| row.aria_active_descendant())
            .h(px(ROW))
            .w_full()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .map(|this| {
                if open {
                    this.bg(theme.selection)
                } else if self.menu_of.as_ref() == Some(&file.path) {
                    this.bg(theme.hover)
                } else {
                    this.hover(move |style| style.bg(theme.hover))
                }
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.send(RepoMessage::StagingRowSelected(row), window, cx);
            }))
            // It would be drawn over the menu.
            .when(self.menu.is_none(), |row| {
                row.tooltip(move |_, cx| cx.new(|_| Tooltip::new(whole.clone())).into())
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    // The column would take the keyboard from the menu.
                    window.prevent_default();
                    if let Some(file) = this.files.get(at).cloned() {
                        this.open_menu(&file, event.position, window, cx);
                    }
                }),
            )
            .child(if file.is_conflicted() {
                // Nothing to tick until it is resolved.
                div().size(px(16.)).flex_none().into_any_element()
            } else {
                let tick = Checkbox::new(
                    ("change-staged", at),
                    shown,
                    checked(file.staged),
                    cx.processor(move |this, _: bool, window, cx| {
                        if let Some(message) = this.files.get(at).and_then(ChangedFile::toggled) {
                            this.send(message, window, cx);
                        }
                    }),
                );
                hinted(("change-hint", at), ticks, tick).into_any_element()
            })
            .child(path(folder, name, theme).flex_1())
            .child(div().flex_none().text_xs().text_color(color).child(letter))
            .into_any_element()
    }

    /// How many files there are, and how many of them the filter shows.
    ///
    /// Shorter with `has_areas`, for the button that is beside it then.
    fn counted(&self, has_areas: bool, text: &Catalogue) -> String {
        let (shown, count) = (self.files.len(), self.count);
        if has_areas {
            let many = text.plural(count, "workspace.files.one", "workspace.files.other");
            return match shown < count {
                true => format!("{shown} / {count}"),
                false => many.replace("{count}", &count.to_string()),
            };
        }
        if shown < count {
            return text.fill(
                "changes.count.some",
                &[("shown", &shown), ("count", &count)],
            );
        }
        text.plural(count, "changes.count.one", "changes.count.other")
            .replace("{count}", &count.to_string())
    }

    fn heading(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let state = &self.model.read(cx).state().app;
        let text = &state.text;
        let stashes = state
            .active_repo()
            .is_some_and(|repo| !branches::stashes_to_make(repo).is_empty());
        let stash = stashes.then(|| {
            let label = text.get("changes.stash").to_owned();
            let button = IconButton::new("changes-stash", Icon::Stash, label);
            let this = cx.entity();
            button.open(self.is_stashing).opens(move |at, window, cx| {
                this.update(cx, |this, cx| this.open_stashes(at, window, cx));
            })
        });
        let repo = state.active_repo();
        let can_discard = !self.files.is_empty() && repo.is_some_and(OpenRepo::can_discard_all);
        let discard = can_discard.then(|| {
            let discard = self.discard_all(cx);
            IconButton::new("changes-discard-all", Icon::Trash, self.discards_all(text))
                .danger()
                .on_click(move |_, window, cx| discard(window, cx))
        });
        let has_areas = repo.is_some_and(|repo| !repo.areas.is_empty());
        let label = self.counted(has_areas, text);
        // With none shown there is nothing to tick.
        let all = (!self.files.is_empty()).then(|| {
            let staged = staged_of(&self.files);
            let name = text.get("changes.all").to_owned();
            let hint = match staged {
                Staged::Everything => text.get("changes.all.leave").to_owned(),
                Staged::Nothing | Staged::Partly => name.clone(),
            };
            let tick = Checkbox::new(
                "changes-all",
                name,
                checked(staged),
                cx.processor(|this, stage: bool, window, cx| {
                    this.toggle(&this.files, stage, window, cx);
                }),
            );
            hinted("changes-all-hint", hint, tick)
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .px_2()
            .pb_2()
            .border_b_1()
            .border_color(theme.border)
            .child(self.filter.clone())
            .child(
                div()
                    .debug_selector(|| "changes-heading".into())
                    .px_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted)
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            this.open_menu_of_all(event.position, window, cx);
                        }),
                    )
                    .children(all)
                    .child(one_line("changes-count", label).flex_1())
                    .children(has_areas.then(|| self.areas.clone()))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .gap_1()
                            .children(stash)
                            .children(discard),
                    ),
            )
    }

    fn composer(&self, repo: &OpenRepo, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let text = &self.model.read(cx).state().app.text;
        let commit = Commit::of(repo);
        let ready = commit.message(&repo.draft).is_some();
        let switch = |id: &'static str, key: &str, on: bool, message: fn(bool) -> RepoMessage| {
            let label = SharedString::from(text.get(key).to_owned());
            let model = self.model.clone();
            let turn = move |window: &mut Window, cx: &mut App| {
                model.update(cx, |model, cx| {
                    if let Some(index) = model.state().app.active {
                        model.send(Message::Repo(index, message(!on)), window, cx);
                    }
                });
            };
            let checked = if on { Checked::Yes } else { Checked::No };
            let ticks = turn.clone();
            let tick = Checkbox::new(id, label.clone(), checked, move |_, window, cx| {
                ticks(window, cx);
            });
            worded((id, 0_usize), tick, label, turn)
                .debug_selector(|| format!("{id}-worded"))
                .text_xs()
                .text_color(theme.muted)
        };
        let this = cx.entity();
        // Why the button is off, when it is not for want of a message.
        let blocked = if repo.state.is_in_progress() {
            Some("commit.blocked.in-progress")
        } else if !repo.status.conflicted.is_empty() {
            Some("commit.blocked.conflicts")
        } else {
            None
        };

        let is_committing = repo.working().is_some_and(|work| work.kind == Kind::Commit);
        let said = match is_committing {
            true => text.get("operation.commit").to_owned(),
            false => commit.label(text),
        };

        // Often meant, and often not. It is for the person to know.
        let touched = repo.touched();
        let touched = (touched.len() > 1).then(|| {
            const NAMED: usize = 3;
            let named = touched.iter().take(NAMED).map(|area| areas::shown(area));
            let named = named.collect::<Vec<_>>().join(", ");
            let count = touched.len();
            let more = count.saturating_sub(NAMED);
            let what: [(&str, &dyn std::fmt::Display); 3] =
                [("count", &count), ("areas", &named), ("more", &more)];
            match more {
                0 => text.fill("commit.areas", &what),
                _ => text.fill("commit.areas.more", &what),
            }
        });

        div()
            .debug_selector(|| "composer".into())
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .border_t_1()
            .border_color(theme.border)
            .child(self.subject.clone())
            .child(div().h(px(DESCRIPTION)).child(self.body.clone()))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x_4()
                    .gap_y_2()
                    .px_1()
                    .child(switch(
                        "commit-amend",
                        "commit.amend.switch",
                        repo.draft.amend,
                        RepoMessage::AmendToggled,
                    ))
                    .child(switch(
                        "commit-sign-off",
                        "commit.sign-off",
                        repo.draft.sign_off,
                        RepoMessage::SignOffToggled,
                    )),
            )
            .children(touched.map(|said| {
                div()
                    .px_1()
                    .text_xs()
                    .text_color(theme.muted)
                    .reads("commit-areas", said)
            }))
            .children(blocked.map(|key| {
                div()
                    .px_1()
                    .text_xs()
                    .text_color(theme.muted)
                    .reads("commit-blocked", text.get(key).to_owned())
            }))
            .child(
                Button::new("commit", said)
                    .primary()
                    .full_width()
                    .disabled(!ready)
                    .busy(is_committing)
                    .on_click(move |_, window, cx| {
                        this.update(cx, |this, cx| this.commit(window, cx));
                    }),
            )
            .children(repo.undoable().map(|last| {
                let subject = last.draft.subject.trim();
                let model = self.model.clone();
                div()
                    .debug_selector(|| "last-commit".into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .pl_1()
                    .text_xs()
                    .text_color(theme.muted)
                    .child(
                        one_line(
                            "last-commit",
                            text.fill("commit.last", &[("subject", &subject)]),
                        )
                        .flex_1()
                        .announced(),
                    )
                    .child(
                        Button::new("undo-commit", text.get("commit.undo").to_owned())
                            .icon(Icon::Undo)
                            .compact()
                            .on_click(move |_, window, cx| {
                                model.update(cx, |model, cx| {
                                    if let Some(index) = model.state().app.active {
                                        let undo = RepoMessage::UndoCommitRequested;
                                        model.send(Message::Repo(index, undo), window, cx);
                                    }
                                });
                            }),
                    )
            }))
    }
}

fn checked(staged: Staged) -> Checked {
    match staged {
        Staged::Nothing => Checked::No,
        Staged::Partly => Checked::Partly,
        Staged::Everything => Checked::Yes,
    }
}

/// A folder and a name in one line. It is cut at its start, where long ones are alike, and
/// the name is what is read. One text, so that what is left of it begins where the others
/// do.
pub(crate) fn path(folder: Option<String>, name: String, theme: Theme) -> Div {
    let folder = folder.unwrap_or_default();
    let muted = HighlightStyle::color(theme.muted);
    let is_folder = (!folder.is_empty()).then_some((0..folder.len(), muted));
    let words = StyledText::new(folder + &name).with_highlights(is_folder);
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis_start()
        .child(words)
}

/// Text that is read out and is one line, with all of it in a tooltip where it is cut.
pub(crate) fn one_line(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    let line = div().id(id).min_w_0().role(Role::Label);
    line.aria_value(text.clone()).child(Cut::new("cut", text))
}

/// A checkbox that says what pressing it does, where no words beside it do.
pub(crate) fn hinted(id: impl Into<ElementId>, hint: String, tick: Checkbox) -> impl IntoElement {
    let hint = SharedString::from(hint);
    div()
        .id(id)
        .flex_none()
        .tooltip(move |_, cx| cx.new(|_| Tooltip::new(hint.clone())).into())
        .child(tick)
}

/// Git's own letter for what happened to a file, and its colour. The letter says
/// it without the colour.
pub(crate) fn mark(what: &What, theme: Theme) -> (SharedString, Hsla) {
    match what {
        What::Conflicted => ("!".into(), theme.danger),
        What::Untracked => ("?".into(), theme.success),
        What::Changed(status) => (
            status.code().to_string().into(),
            match status {
                ChangeStatus::Added | ChangeStatus::Copied { .. } => theme.success,
                ChangeStatus::Deleted => theme.danger,
                ChangeStatus::Modified
                | ChangeStatus::Renamed { .. }
                | ChangeStatus::TypeChange => theme.warning,
            },
        ),
    }
}

/// The same in words, for who hears it.
pub(crate) fn what_happened(what: &What, text: &Catalogue) -> String {
    let key = match what {
        What::Conflicted => "heard.conflicted",
        What::Untracked => "heard.untracked",
        What::Changed(ChangeStatus::Added) => "heard.added",
        What::Changed(ChangeStatus::Deleted) => "heard.deleted",
        What::Changed(ChangeStatus::Modified) => "heard.modified",
        What::Changed(ChangeStatus::TypeChange) => "heard.type-changed",
        What::Changed(ChangeStatus::Renamed { from }) => {
            return text.fill("heard.renamed", &[("from", &from.display())]);
        }
        What::Changed(ChangeStatus::Copied { from }) => {
            return text.fill("heard.copied", &[("from", &from.display())]);
        }
    };
    text.get(key).to_owned()
}

/// A path as its folder, with the slash, and its name.
pub(crate) fn split(path: &Path) -> (Option<String>, String) {
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let name = if is_folder(path) { name + "/" } else { name };
    let folder = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(|parent| format!("{}/", parent.display()));
    (folder, name)
}

impl Render for Changes {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for (name, field) in [
            (CHANGES_FILTER_ID, &self.filter),
            (COMPOSER_FIELD_IDS[0], &self.subject),
            (COMPOSER_FIELD_IDS[1], &self.body),
        ] {
            let handle = field.focus_handle(cx);
            self.model
                .update(cx, |model, cx| model.field(name, &handle, window, cx));
        }
        let theme = cx.theme();
        let Some(repo) = self.repo(cx) else {
            return div().into_any_element();
        };
        let composer = self.composer(repo, cx).into_any_element();
        let clean = repo.status.is_clean();
        let nothing = self.model.read(cx).state().app.text.get(if clean {
            "changes.none"
        } else {
            "empty.no-file-matches"
        });
        let nothing = nothing.to_owned();
        let count = self.files.len();
        let lines = self.lines.len();
        let listed = self
            .model
            .read(cx)
            .state()
            .app
            .text
            .get("view.changes")
            .to_owned();

        div()
            .debug_selector(|| "changes".into())
            .size_full()
            .flex()
            .flex_col()
            .text_sm()
            .text_color(theme.text)
            .when(!clean, |column| column.child(self.heading(cx)))
            .child(if count == 0 {
                div()
                    .flex_1()
                    .min_h_0()
                    .p_4()
                    .text_center()
                    .text_color(theme.muted)
                    .reads("changes-none", nothing)
                    .into_any_element()
            } else {
                let rows = uniform_list(
                    "changes-list",
                    lines,
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        range.map(|line| this.line(line, cx)).collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full();
                div()
                    .id("changed-files")
                    .role(Role::ListBox)
                    .aria_label(listed)
                    .aria_size_of_set(count)
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(rows)
                    .child(scroll::bar(
                        "changes-bar",
                        self.scroll.clone(),
                        theme,
                        window,
                        cx,
                    ))
                    .into_any_element()
            })
            .child(composer)
            .children(self.menu.as_ref().map(|(menu, _)| menu.clone()))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests;
